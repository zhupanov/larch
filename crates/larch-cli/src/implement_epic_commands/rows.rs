//! `implement-epic rows` (#9194): merge the conflicts that are only rows of a
//! Markdown table, in a clone where a merge is under way.
//!
//! The rules live in [`larch_core::implement_epic::rows`]. This verb reads the
//! index through the typed repository port, runs `git merge-file` and the word
//! diff through larch's git runner with no system or user configuration,
//! writes and stages each path that passes, and says what is left.

use super::{Outcome, Run, Verb};
use clap::Args;
use larch_adapters::{
    AddRequest, ConfigMutationRequest, GitCli, GitCliError, GitCliPolicy, GitConfigKey, GitPath,
    GixRepository, MergeFileRequest, NoopProcessObserver, TokioProcessRunner, WordDiffRequest,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    RepositoryRead as _, Revision, StatusOptions, UnmergedEntry,
    implement_epic::{
        rows::{self, PathOutcome, RowsGit},
        utc_now, waiting,
    },
};
use std::{
    cell::RefCell,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
};

/// `rows`' arguments.
#[derive(Args)]
pub struct RowsArgs {
    /// The clone where the merge is under way.
    #[arg(long)]
    pub clone: PathBuf,
    /// The session's run directory, to log the result to a step.
    #[arg(long, requires = "step")]
    pub run: Option<PathBuf>,
    /// The step whose log gets the result.
    #[arg(long, requires = "run")]
    pub step: Option<String>,
    /// The paths to try, relative to the clone.
    #[arg(required = true)]
    pub paths: Vec<String>,
}

const OUTPUT_LIMIT: usize = 64 * 1024 * 1024;

/// Larch's git runner, config-isolated, in one working directory; `checks
/// same` (#9190) runs on it too.
pub(super) struct Git {
    pub(super) runtime: LarchRuntime,
    runner: TokioProcessRunner,
    pub(super) cancellation: Cancellation,
    /// The empty `HOME` every call runs with.
    home: tempfile::TempDir,
}

impl Git {
    pub(super) fn new() -> Result<Self, String> {
        Ok(Self {
            runtime: LarchRuntime::new().map_err(|error| error.to_string())?,
            runner: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            cancellation: Cancellation::new(),
            home: tempfile::Builder::new()
                .prefix("implement-epic-git-home-")
                .tempdir()
                .map_err(|error| error.to_string())?,
        })
    }

    /// Set `key` in the local configuration of the repository at `dir`.
    pub(super) fn set_config(&self, dir: &Path, key: &str, value: &str) -> Result<(), String> {
        let request = ConfigMutationRequest::Set {
            key: GitConfigKey::new(key).map_err(|error| error.to_string())?,
            value: value.into(),
        };
        self.runtime
            .block_on(self.cli(dir)?.config_mutation(request, &self.cancellation))
            .map(drop)
            .map_err(|error| format!("{key} could not be set: {error}"))
    }

    pub(super) fn cli(&self, dir: &Path) -> Result<GitCli<'_, TokioProcessRunner>, String> {
        Ok(GitCli::new(&self.runner, policy(dir, self.home.path())?))
    }
}

/// The runner's policy in `dir`: no system or user configuration, with the
/// empty directory `home` as `HOME`.
pub(super) fn policy(dir: &Path, home: &Path) -> Result<GitCliPolicy, String> {
    Ok(GitCliPolicy::new(dir)
        .map_err(|error| error.to_string())?
        .with_output_limit(NonZeroUsize::new(OUTPUT_LIMIT).unwrap_or(NonZeroUsize::MIN))
        .with_isolated_config(home))
}

/// Exit code, stdout, and stderr of a call whose nonzero exit is an answer.
fn answer(
    result: Result<larch_adapters::GitCliResult, GitCliError>,
) -> Result<(i32, Vec<u8>, String), String> {
    match result {
        Ok(result) | Err(GitCliError::Failed(result)) => {
            let output = result.output();
            Ok((
                output.status().code().unwrap_or(-1),
                output.stdout().to_vec(),
                String::from_utf8_lossy(output.stderr()).into_owned(),
            ))
        }
        Err(error) => Err(error.to_string()),
    }
}

fn path(name: &str) -> Result<GitPath, String> {
    GitPath::new(name).map_err(|error| error.to_string())
}

/// The fixed files a call compares, in a private temporary directory.
fn files(names_and_texts: &[(&str, &[u8])]) -> Result<tempfile::TempDir, String> {
    let dir = tempfile::Builder::new()
        .prefix("implement-epic-rows-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    for (name, text) in names_and_texts {
        fs::write(dir.path().join(name), text).map_err(|error| error.to_string())?;
    }
    Ok(dir)
}

impl RowsGit for Git {
    fn merge_file(
        &self,
        ours: &[u8],
        base: &[u8],
        theirs: &[u8],
        diff3: bool,
    ) -> Result<(i32, Vec<u8>, String), String> {
        let dir = files(&[("ours", ours), ("base", base), ("theirs", theirs)])?;
        let request = MergeFileRequest {
            diff3,
            ours: path("ours")?,
            base: path("base")?,
            theirs: path("theirs")?,
        };
        let cli = self.cli(dir.path())?;
        answer(
            self.runtime
                .block_on(cli.merge_file(request, &self.cancellation)),
        )
    }

    fn diff(&self, old: &[u8], new: &[u8]) -> Result<String, String> {
        let dir = files(&[("old", old), ("new", new)])?;
        let request = WordDiffRequest {
            old: path("old")?,
            new: path("new")?,
        };
        let cli = self.cli(dir.path())?;
        let (code, stdout, stderr) = answer(
            self.runtime
                .block_on(cli.word_diff(request, &self.cancellation)),
        )?;
        if code != 0 && code != 1 {
            return Err(format!(
                "the word diff failed (exit {code}): {}",
                stderr.trim()
            ));
        }
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    }
}

/// [`Git`] keeping the first call that failed: `rows` leaves such a path like
/// one its rules leave, but a replay must tell them apart.
struct Watched<'a> {
    git: &'a Git,
    failed: RefCell<Option<String>>,
}

impl Watched<'_> {
    fn keep(&self, why: &str) {
        self.failed
            .borrow_mut()
            .get_or_insert_with(|| why.to_owned());
    }
}

impl RowsGit for Watched<'_> {
    fn merge_file(
        &self,
        ours: &[u8],
        base: &[u8],
        theirs: &[u8],
        diff3: bool,
    ) -> Result<(i32, Vec<u8>, String), String> {
        let answer = self.git.merge_file(ours, base, theirs, diff3);
        match &answer {
            Ok((code, _, stderr)) if !(0..128).contains(code) => {
                self.keep(&format!(
                    "git merge-file failed (exit {code}): {}",
                    stderr.trim()
                ));
            }
            Ok(_) => {}
            Err(why) => self.keep(why),
        }
        answer
    }

    fn diff(&self, old: &[u8], new: &[u8]) -> Result<String, String> {
        self.git.diff(old, new).inspect_err(|why| self.keep(why))
    }
}

fn unmerged(clone: &Path) -> Result<Vec<UnmergedEntry>, String> {
    let options = StatusOptions {
        pathspecs: Vec::new(),
        include_untracked: false,
        include_ignored: false,
    };
    GixRepository::discover_ignoring_environment(clone)
        .and_then(|repository| repository.local_status(&options))
        .map(|status| status.unmerged)
        .map_err(|error| {
            format!(
                "the unmerged paths of {} could not be read: {error}",
                clone.display()
            )
        })
}

fn stages(
    repository: &GixRepository,
    entry: &UnmergedEntry,
) -> Result<[Option<Vec<u8>>; 3], String> {
    let mut stages: [Option<Vec<u8>>; 3] = [None, None, None];
    for stage in &entry.stages {
        let Some(slot) = stages.get_mut(usize::from(stage.stage).wrapping_sub(1)) else {
            continue;
        };
        let object = repository
            .object(&stage.id)
            .map_err(|error| format!("stage {} could not be read: {error}", stage.stage))?
            .ok_or_else(|| format!("stage {} is missing from the object store", stage.stage))?;
        *slot = Some(object.data);
    }
    Ok(stages)
}

/// Write a merged path and stage it.
fn write_and_stage(git: &Git, clone: &Path, name: &str, text: &[u8]) -> Result<(), String> {
    fs::write(clone.join(name), text).map_err(|error| format!("could not be written: {error}"))?;
    let request = AddRequest {
        all: false,
        force: false,
        pathspec_from_file: None,
        pathspec_file_nul: false,
        paths: vec![path(&format!(":(literal){name}"))?],
    };
    let cli = git.cli(clone)?;
    git.runtime
        .block_on(cli.add(request, &git.cancellation))
        .map_err(|error| format!("git add failed: {error}"))?;
    Ok(())
}

/// The `rows` verb.
pub fn rows(args: &RowsArgs) -> Verb {
    let logged = match (&args.run, &args.step) {
        (Some(dir), Some(step)) => {
            let run = Run::open(dir)?;
            run.table()?
                .get(step)
                .ok_or_else(|| format!("no step `{step}`"))?;
            Some((run, step.clone()))
        }
        _ => None,
    };
    let merge = merge_rows(
        &args.clone,
        &args.paths,
        logged.as_ref().map(|(run, step)| (run, step.as_str())),
    )?;
    Ok(Outcome::with_code(merge.lines, merge.code))
}

/// What [`merge_rows`] did.
pub(super) struct RowsMerge {
    pub(super) lines: Vec<String>,
    /// 0 when nothing is left unmerged, else 3.
    pub(super) code: u8,
    /// The first path left because it could not be tried, not by a rule: a
    /// stage that can't be read, a failed Git call or a failed write.
    pub(super) failed: Option<String>,
}

/// Merge the table rows of `paths` in `clone`, where a merge is under way,
/// the repository there read whatever the caller's `GIT_*` variables name.
/// With `logged`, the result is a `rows:` note in that step's log.
/// `merge-target` and `checks same`'s replay (#9195) run it too.
///
/// # Errors
/// Refuses a clone that is no work tree or has no merge under way.
pub(super) fn merge_rows(
    clone: &Path,
    paths: &[String],
    logged: Option<(&Run, &str)>,
) -> Result<RowsMerge, String> {
    let repository = GixRepository::discover_ignoring_environment(clone)
        .map_err(|_| format!("{} is not a git work tree", clone.display()))?;
    if repository.location().work_dir.is_none() {
        return Err(format!("{} is not a git work tree", clone.display()));
    }
    if repository
        .resolve_revision(&Revision::new(b"MERGE_HEAD".to_vec()))
        .is_err()
    {
        return Err(format!(
            "{} has no merge under way: merge the target branch into the PR's branch first",
            clone.display()
        ));
    }
    let entries = unmerged(clone)?;
    let git = Git::new()?;
    let mut lines = Vec::new();
    let mut merged = Vec::new();
    let mut failed = None;
    for name in paths {
        let Some(entry) = entries
            .iter()
            .find(|entry| entry.path.as_bytes() == name.as_bytes())
        else {
            lines.push(format!("clean {name}"));
            continue;
        };
        let watched = Watched {
            git: &git,
            failed: RefCell::new(None),
        };
        let outcome = stages(&repository, entry).map_or_else(
            |why| {
                watched.keep(&why);
                PathOutcome::Left(why)
            },
            |stages| rows::merge_path(&stages, &watched),
        );
        match outcome {
            PathOutcome::Merged(result) => match write_and_stage(&git, clone, name, &result.text) {
                Ok(()) => {
                    lines.push(result.line(name));
                    merged.push(name.clone());
                }
                Err(why) => {
                    watched.keep(&why);
                    lines.push(format!("left {name}: {why}"));
                }
            },
            PathOutcome::Left(why) => lines.push(format!("left {name}: {why}")),
        }
        if let Some(why) = watched.failed.into_inner() {
            failed.get_or_insert_with(|| format!("{name}: {why}"));
        }
    }
    let left = unmerged_paths(clone)?;
    let code = if left.is_empty() {
        lines.push("clean".to_owned());
        0
    } else {
        lines.push(format!("conflicts {}", left.join(" ")));
        3
    };
    if let Some((run, step)) = logged {
        let line = waiting::log_line(&utc_now(), "note", &rows::note(&left, &merged));
        if let Err(error) = run.log(step, &line) {
            eprintln!("rows: the step log was not written: {error}");
        }
    }
    Ok(RowsMerge {
        lines,
        code,
        failed,
    })
}

/// The paths whose name ends in `.md`, the ones `rows` is tried on.
pub(super) fn markdown(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|path| Path::new(path).extension().is_some_and(|ext| ext == "md"))
        .cloned()
        .collect()
}

/// The paths still unmerged in `clone`, in index order.
///
/// # Errors
/// Says why the index could not be read.
pub(super) fn unmerged_paths(clone: &Path) -> Result<Vec<String>, String> {
    Ok(unmerged(clone)?
        .iter()
        .map(|entry| String::from_utf8_lossy(entry.path.as_bytes()).into_owned())
        .collect())
}
