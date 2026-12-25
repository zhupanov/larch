//! `review-cli`: keeping calls apart (#9783).
//!
//! One call at a time runs in a conversation and in a reviewer's clone.
//! Each is held by a system lock on a file of the machine's lock directory,
//! let go when the call's process ends, however it ends. A call that has to
//! wait does so before it stages anything, and one that waited its time out
//! ends `busy`, no attempt spent. Every call stages in directories of its
//! own, which no other call removes.

use super::{
    BUSY_EXIT, FAILED_EXIT, Outcome, Request, Staged, Target, UNCONFIRMED_EXIT, Verb, file_names,
    read_file,
};
use crate::implement_epic_commands::{Run, cleaning, locks};
use larch_core::{
    hex_lower,
    implement_epic::{
        panel_pins::Cli,
        panel_sessions,
        settings::ProbeLimits,
        staging::{invocation_name, legacy_stage_cli, output_name},
    },
};
use sha2::{Digest as _, Sha256};
use std::{
    fs::{self, TryLockError},
    io::Write as _,
    os::unix::fs::DirBuilderExt as _,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// The budget the instructions give a call's job.
const JOB_BUDGET: Duration = Duration::from_mins(125);

/// What a job keeps for its forge reads and posts.
const FORGE_TIME: Duration = Duration::from_mins(5);

/// Between two looks at what another call holds.
const POLL: Duration = Duration::from_millis(200);

/// Why a call goes on to no CLI.
pub(super) enum Unheld {
    /// The answer, this file, is there already.
    Kept(String),
    /// Another call held it for the whole wait: the `busy` line.
    Busy(String),
    Failed(String),
    /// The session or the answer there is not confirmed as the PR's: the call
    /// earns its retry.
    Unconfirmed(String),
    /// The answer, this file, is there and not on the PR as far as known.
    Unposted(String),
}

impl Unheld {
    /// How the call ends, past its lines so far.
    pub(super) fn end(self, mut lines: Vec<String>) -> Verb {
        let (line, code) = match self {
            Self::Kept(file) => (format!("kept {file}"), 0),
            Self::Busy(line) => (line, BUSY_EXIT),
            Self::Unposted(file) => return Ok(super::unconfirmed_outcome(lines, &file)),
            Self::Unconfirmed(why) if lines.iter().any(|line| line.starts_with("pending ")) => {
                (format!("pending {why}"), UNCONFIRMED_EXIT)
            }
            Self::Unconfirmed(why) => (format!("failed {why}"), FAILED_EXIT),
            Self::Failed(why) => return Err(why),
        };
        lines.push(line);
        Ok(Outcome::with_code(lines, code))
    }
}

/// The waits of one call: where the locks are, who asks, and until when.
pub(super) struct Apart {
    locks: PathBuf,
    who: String,
    until: Instant,
    /// The step's clone directories in the epic's runs on this machine.
    clones: Vec<PathBuf>,
}

/// A held conversation or clone, let go when dropped.
pub(super) struct Held {
    _lock: fs::File,
}

impl Apart {
    /// The call may wait for as long as its job then still has time for its
    /// own CLI, Cursor's chat and call both.
    pub(super) fn new(run: &Run, request: &Request, limits: &ProbeLimits) -> Result<Self, String> {
        let locks = locks::lock_dir(&Run::settings()?, &run.dir);
        fs::create_dir_all(&locks).map_err(|error| format!("{}: {error}", locks.display()))?;
        let longest = limits.probe.duration.saturating_add(limits.grace.duration);
        let wait = JOB_BUDGET.saturating_sub(FORGE_TIME + longest.saturating_mul(2));
        Ok(Self {
            locks,
            who: format!(
                "process {}, {} {} {} {} attempt {}",
                std::process::id(),
                request.step,
                request.role.as_str(),
                request.round_text,
                request.cli.as_str(),
                request.attempt
            ),
            until: Instant::now() + wait,
            clones: cleaning::scratch_roots(run)
                .into_iter()
                .map(|root| root.join("steps").join(&request.step).join("clones"))
                .collect(),
        })
    }

    /// Hold `cli`'s conversation `id`.
    pub(super) async fn conversation(&self, cli: Cli, id: &str) -> Result<Held, Unheld> {
        let what = format!("{} conversation {id}", cli.as_str());
        self.hold("conversation", id, &what).await
    }

    /// Hold the reviewer's clone `dir`, whose checkout the call moves.
    pub(super) async fn clone(&self, dir: &Path) -> Result<Held, Unheld> {
        let what = format!("clone {}", dir.display());
        self.hold("clone", &dir.to_string_lossy(), &what).await
    }

    async fn hold(&self, kind: &str, key: &str, what: &str) -> Result<Held, Unheld> {
        let name = format!("review-{kind}-{}", hex_lower(&Sha256::digest(key)));
        let path = self.locks.join(name);
        let failed = |error: std::io::Error| Unheld::Failed(format!("{}: {error}", path.display()));
        let mut file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(failed)?;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            }
            self.wait(|| {
                let holder = fs::read_to_string(&path).unwrap_or_default();
                format!("{what} is held by {}", holder.trim())
            })
            .await?;
        }
        // Who holds it is for another call's `busy` line alone.
        let _ = file.set_len(0);
        let _ = file.write_all(self.who.as_bytes());
        Ok(Held { _lock: file })
    }

    /// Wait out a call of an older larch, which holds no lock, in `clone`
    /// or in `cli`'s conversation of the step, in any run of the epic.
    pub(super) async fn legacy(&self, clone: &Path, cli: Cli) -> Result<(), Unheld> {
        while let Some(stage) = self.legacy_call(clone, cli) {
            self.wait(|| format!("a call of an older larch runs in {}", stage.display()))
                .await?;
        }
        Ok(())
    }

    /// The staging directory of an older larch's call that may still run:
    /// its CLI's `answer.md` is not there, and its job's budget, which no
    /// setting of this call says, is not over.
    fn legacy_call(&self, clone: &Path, cli: Cli) -> Option<PathBuf> {
        let others = self.clones.iter().flat_map(|clones| {
            file_names(clones)
                .into_iter()
                .map(|name| (clones.join(name), Some(cli)))
        });
        std::iter::once((clone.to_path_buf(), None))
            .chain(others)
            .find_map(|(dir, only)| {
                let scratch = dir.join(".git").join("scratch");
                file_names(&scratch).into_iter().find_map(|name| {
                    let by = legacy_stage_cli(&name)?;
                    let stage = scratch.join(&name);
                    let output = scratch.join(output_name(&name));
                    // It makes its output directory after its stage.
                    let young = fs::metadata(&output)
                        .or_else(|_| fs::metadata(&stage))
                        .and_then(|meta| meta.modified())
                        .is_ok_and(|at| {
                            SystemTime::now()
                                .duration_since(at)
                                .map_or(true, |age| age <= JOB_BUDGET)
                        });
                    let runs = only.is_none_or(|only| only == by)
                        && young
                        && !output.join("answer.md").exists();
                    runs.then_some(stage)
                })
            })
    }

    async fn wait(&self, why: impl FnOnce() -> String) -> Result<(), Unheld> {
        if Instant::now() >= self.until {
            return Err(Unheld::Busy(format!(
                "busy {}: no attempt was spent, run the same call again",
                why()
            )));
        }
        tokio::time::sleep(POLL).await;
        Ok(())
    }
}

/// Make one invocation's staging and output directories in `parent`, private
/// to the user, and write the staged files: the two directories.
pub(super) fn write_stage(
    parent: &Path,
    name: &str,
    files: &[(String, String)],
) -> Result<(PathBuf, PathBuf), String> {
    let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    fs::create_dir_all(parent).map_err(|error| failed(parent, error))?;
    let make = |dir: &Path| match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        made => made.map(|()| true).map_err(|error| failed(dir, error)),
    };
    for call in 1..=u32::MAX {
        let name = invocation_name(name, call);
        let (stage, output) = (parent.join(&name), parent.join(output_name(&name)));
        // The output directory outlives its stage, so it claims the name.
        if !make(&output)? || !make(&stage)? {
            continue;
        }
        for (name, text) in files {
            let path = stage.join(name);
            fs::write(&path, text).map_err(|error| failed(&path, error))?;
        }
        return Ok((stage, output));
    }
    Err(format!("{}: no free name for {name}", parent.display()))
}

/// The digest of what a call is asked: the staged files `counts` names.
pub(super) fn assignment(files: &[(String, String)], counts: impl Fn(&str) -> bool) -> String {
    let mut digest = Sha256::new();
    for (name, text) in files.iter().filter(|(name, _)| counts(name)) {
        for part in [name, text] {
            digest.update(part.len().to_le_bytes());
            digest.update(part);
        }
    }
    hex_lower(&digest.finalize())
}

/// The path of the call's record of a refused answer.
fn refused_path(target: &Target, request: &Request) -> PathBuf {
    let name = panel_sessions::refused_file(&target.file, request.cli.as_str());
    target.dir.join(name)
}

/// Tell attempt 2 in the session of attempt 1 why its answer was refused.
pub(super) fn tell_fault(
    staged: &mut Staged,
    target: &Target,
    request: &Request,
    session: Option<&str>,
) {
    if request.attempt == 2
        && let Some(more) = own_fault(staged, target, request, session)
    {
        staged.prompt.push_str(&more);
    }
}

/// What the record of a refused answer adds to the prompt, where it is of
/// the call's own `session` and assignment.
fn own_fault(
    staged: &Staged,
    target: &Target,
    request: &Request,
    session: Option<&str>,
) -> Option<String> {
    let record = read_file(&refused_path(target, request)).ok()?;
    panel_sessions::retry_prompt(&record, session?, &staged.assignment)
}

/// Remove the record of a refused answer, only the call's own: another
/// session's or assignment's is for its own retry.
pub(super) fn forget_fault(
    staged: &Staged,
    target: &Target,
    request: &Request,
    session: Option<&str>,
) {
    if own_fault(staged, target, request, session).is_some() {
        let _ = fs::remove_file(refused_path(target, request));
    }
}

/// Keep why the answer `session` gave was refused, for its retry: whether
/// it was kept. Without the record the retry only loses its explanation.
pub(super) fn keep_fault(
    staged: &Staged,
    target: &Target,
    request: &Request,
    session: &str,
    correction: &str,
) -> bool {
    let text = panel_sessions::refused_text(session, &staged.assignment, correction);
    fs::write(refused_path(target, request), text).is_ok()
}
