//! `lift-carry` (#9202): whether the operator's lift of a PR at `--from`
//! carries to a conflict round's head `--to`.
//!
//! The rules live in [`larch_core::implement_epic::lift_carry`]. This verb
//! reads the PR's target from the forge, makes a bare clone of the target
//! project in a throwaway directory, fetches the PR's head ref (GitHub's
//! `refs/pull/<n>/head`, GitLab's `refs/merge-requests/<n>/head`, so a fork
//! PR is read from its target) and the target branch, and runs `git
//! range-diff` and `git merge-tree` there with no system or user
//! configuration. Whenever both heads can be read it writes
//! `<run>/steps/<step>/carry-<i>.txt`: the verdict line, then the
//! range-diff.

use super::{
    Outcome, Run, Verb,
    binding::with_forge,
    clone, locks,
    merge_target::change_and_url,
    rows,
    same::{LocalGit, id, is_ancestor},
    steps::settle_files,
};
use clap::Args;
use larch_adapters::{
    FetchMode, FetchRequest, GitCliError, GitCliResult, GitPath, GitRef, GitRefspec, GitRemote,
    GitUrl, GixRepository, InitRequest, MergeTreeRequest, RangeDiffRequest, RemoteMutationRequest,
};
use larch_core::{
    RepositoryRead as _, Revision,
    implement_epic::{
        forge::RunForge,
        identity::{ObjectSource, Target, head_ref},
        is_token,
        lift_carry::{CarryGit, Decision, after_check, decide},
        operator_answers::Carry,
        reviewed::HandMerge,
        same::{self, Verdict},
        table::project_of,
        timeline::is_full_sha,
    },
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// `lift-carry`'s arguments.
#[derive(Args)]
pub struct LiftCarryArgs {
    #[arg(long)]
    pub(super) run: PathBuf,
    /// The step whose PR it is; its directory gets the carry record.
    #[arg(long)]
    step: String,
    #[arg(long)]
    pr: String,
    /// The head the lift was given at.
    #[arg(long)]
    from: String,
    /// The conflict round's head.
    #[arg(long)]
    to: String,
}

/// Most commits of one PR the own-commit walk reads.
const OWN_LIMIT: usize = 10_000;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A bare clone of the target project, with the PR's head at
/// `refs/larch/head` and an open PR's target branch at `refs/larch/target`.
pub(super) struct Bare {
    _scratch: tempfile::TempDir,
    dir: PathBuf,
    git: rows::Git,
    /// Git with the user's configuration, for the fetches alone.
    remote: clone::Git,
}

impl Bare {
    pub(super) fn fetch(target: &ObjectSource) -> Result<Self, String> {
        let scratch = tempfile::Builder::new()
            .prefix("implement-epic-carry-")
            .tempdir()
            .map_err(text)?;
        let git = rows::Git::new()?;
        let init = InitRequest {
            directory: Some(GitPath::new("carry.git").map_err(text)?),
            initial_branch: None,
            bare: true,
        };
        git.runtime
            .block_on(git.cli(scratch.path())?.init(init, &git.cancellation))
            .map_err(|error| clone::failed("make a bare clone", &error))?;
        let dir = scratch.path().join("carry.git");
        // Git runs a hook of the user's `core.hooksPath` in any repository
        // that sets none of its own.
        git.set_config(&dir, "core.hooksPath", "/dev/null")
            .map_err(|error| format!("the bare clone's {error}"))?;
        let add = RemoteMutationRequest::Add {
            name: GitRemote::new("origin").map_err(text)?,
            url: GitUrl::new(target.url.as_str()).map_err(text)?,
        };
        git.runtime
            .block_on(git.cli(&dir)?.remote_mutation(add, &git.cancellation))
            .map_err(|error| clone::failed("add the target's remote", &error))?;
        // The fetch reads the forge as `clone` does, with the user's
        // configuration for its transport and credentials alone, so it
        // reaches a private project.
        let bare = Self {
            _scratch: scratch,
            remote: clone::Git::in_bare(&dir),
            dir,
            git,
        };
        bare.fetch_ref(&target.head_ref, "refs/larch/head")?;
        if let Target::Branch(branch) = &target.target {
            bare.fetch_ref(&format!("refs/heads/{branch}"), "refs/larch/target")?;
        }
        Ok(bare)
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    /// The commit the target stands at, as a full id.
    pub(super) fn target(&self, source: &ObjectSource) -> Result<String, String> {
        let name = match &source.target {
            Target::Branch(_) => "refs/larch/target",
            Target::Commit(commit) => commit,
        };
        self.read(name)
            .ok_or_else(|| format!("the target {name} can't be read"))
    }

    fn fetch_ref(&self, source: &str, into: &str) -> Result<(), String> {
        let request = FetchRequest {
            remote: GitRemote::new("origin").map_err(text)?,
            refspec: Some(GitRefspec::new(format!("+{source}:{into}")).map_err(text)?),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.git
            .runtime
            .block_on(self.remote.cli()?.fetch(request, &self.remote.cancellation))
            .map(drop)
            .map_err(|error| clone::failed(&format!("fetch {source}"), &error))
    }

    fn repository(&self) -> Result<GixRepository, String> {
        GixRepository::open_ignoring_environment(&self.dir).map_err(text)
    }

    /// A commit the clone holds, as a full id; else one more fetch of it
    /// by its id, which a forge may serve for a head no ref names now.
    pub(super) fn read(&self, commit: &str) -> Option<String> {
        let resolve = || {
            self.repository()
                .ok()?
                .resolve_revision(&Revision::new(format!("{commit}^{{commit}}")))
                .ok()
                .map(|id| id.to_hex())
        };
        resolve().or_else(|| {
            self.fetch_ref(commit, &format!("refs/larch/{commit}"))
                .ok()?;
            resolve()
        })
    }
}

/// Exit code and stdout of a call whose nonzero exit can be an answer.
fn answer(result: Result<GitCliResult, GitCliError>, what: &str) -> Result<(i32, String), String> {
    match result {
        Ok(result) | Err(GitCliError::Failed(result)) => {
            let output = result.output();
            let code = output.status().code().unwrap_or(-1);
            if code != 0 && code != 1 {
                return Err(format!(
                    "{what} failed (exit {code}): {}",
                    String::from_utf8_lossy(output.stderr()).trim()
                ));
            }
            Ok((code, String::from_utf8_lossy(output.stdout()).into_owned()))
        }
        Err(error) => Err(format!("{what} failed: {error}")),
    }
}

/// The tree a [`MergeTreeRequest`] wrote, and the paths it left in conflict.
///
/// # Errors
/// A call that failed or wrote no tree.
pub(super) fn merged_tree(
    result: Result<GitCliResult, GitCliError>,
) -> Result<(String, Vec<String>), String> {
    let (_, stdout) = answer(result, "git merge-tree")?;
    let mut parts = stdout.split('\0').filter(|part| !part.is_empty());
    let tree = parts
        .next()
        .map(str::trim)
        .filter(|tree| is_full_sha(tree))
        .ok_or_else(|| "git merge-tree wrote no tree".to_owned())?
        .to_owned();
    Ok((tree, parts.map(str::to_owned).collect()))
}

/// [`CarryGit`] over the bare clone.
struct BareGit<'a> {
    bare: &'a Bare,
    repository: GixRepository,
}

impl BareGit<'_> {
    fn id(&self, name: &str) -> Result<larch_core::ObjectId, String> {
        id(&self.repository, name)
    }

    fn commit(&self, name: &str) -> Result<larch_core::Commit, String> {
        self.repository
            .walk_commits(&self.id(name)?, 1)
            .map_err(text)?
            .into_iter()
            .next()
            .ok_or_else(|| format!("{name} is no commit"))
    }

    fn reference(name: &str) -> Result<GitRef, String> {
        GitRef::new(name).map_err(text)
    }
}

impl CarryGit for BareGit<'_> {
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String> {
        self.repository
            .merge_base(&self.id(left)?, &self.id(right)?)
            .map(|id| id.to_hex())
            .map_err(|error| format!("no merge base of {left} and {right}: {error}"))
    }

    fn parents(&self, commit: &str) -> Result<Vec<String>, String> {
        Ok(self
            .commit(commit)?
            .parents
            .iter()
            .map(larch_core::ObjectId::to_hex)
            .collect())
    }

    fn tree(&self, commit: &str) -> Result<String, String> {
        Ok(self.commit(commit)?.tree.to_hex())
    }

    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        is_ancestor(&self.repository, ancestor, descendant)
    }

    fn own_commits(&self, base: &str, head: &str) -> Result<Vec<String>, String> {
        let commits = self
            .repository
            .walk_commits_range(&self.id(base)?, &self.id(head)?, OWN_LIMIT)
            .map_err(text)?;
        if commits.len() >= OWN_LIMIT {
            return Err(format!("{base}..{head} has {OWN_LIMIT} commits or more"));
        }
        Ok(commits
            .iter()
            .filter(|commit| commit.parents.len() < 2)
            .map(|commit| commit.id.to_hex())
            .collect())
    }

    fn range_diff(
        &self,
        old_base: &str,
        old_head: &str,
        new_base: &str,
        new_head: &str,
    ) -> Result<String, String> {
        let request = RangeDiffRequest {
            old_base: Self::reference(old_base)?,
            old_head: Self::reference(old_head)?,
            new_base: Self::reference(new_base)?,
            new_head: Self::reference(new_head)?,
        };
        let git = &self.bare.git;
        let result = git
            .runtime
            .block_on(
                git.cli(&self.bare.dir)?
                    .range_diff(request, &git.cancellation),
            )
            .map_err(|error| format!("git range-diff failed: {error}"))?;
        Ok(String::from_utf8_lossy(result.output().stdout()).into_owned())
    }

    fn merge_tree(&self, first: &str, second: &str) -> Result<(String, Vec<String>), String> {
        let request = MergeTreeRequest {
            first: Self::reference(first)?,
            second: Self::reference(second)?,
        };
        let git = &self.bare.git;
        merged_tree(
            git.runtime.block_on(
                git.cli(&self.bare.dir)?
                    .merge_tree(request, &git.cancellation),
            ),
        )
    }

    fn changed_paths(&self, old_tree: &str, new_tree: &str) -> Result<Vec<String>, String> {
        let changes = self
            .repository
            .tree_changes(&self.id(old_tree)?, &self.id(new_tree)?)
            .map_err(text)?;
        let mut paths = Vec::new();
        for change in changes.entries() {
            paths.push(String::from_utf8_lossy(change.path.as_bytes()).into_owned());
            if let Some(source) = &change.source_path {
                paths.push(String::from_utf8_lossy(source.as_bytes()).into_owned());
            }
        }
        Ok(paths)
    }
}

/// The paths where each merge differs from what git makes of its parents,
/// those git leaves in conflict among them (#9910).
///
/// # Errors
/// A fetch, a commit or a comparison that failed.
pub(super) fn resolved_paths(
    source: &ObjectSource,
    merges: &[HandMerge],
) -> Result<Vec<String>, String> {
    let bare = Bare::fetch(source)?;
    let git = BareGit {
        bare: &bare,
        repository: bare.repository()?,
    };
    let mut paths = BTreeSet::new();
    for merge in merges {
        let (made, conflicted) = git.merge_tree(&merge.parent, &merge.target)?;
        paths.extend(conflicted);
        paths.extend(git.changed_paths(&made, &git.tree(&merge.id)?)?);
    }
    Ok(paths.into_iter().collect())
}

/// Rule 4: `checks same` gives `same` from `from` to `to`, else the one
/// check after agreement completed at `to` with no blocking finding open.
fn checked(bare: &Bare, step_dir: &Path, target: &str, from: &str, to: &str) -> Option<String> {
    let judged = LocalGit::open(&bare.dir).and_then(|git| same::judge(&git, target, from, to));
    if judged == Ok(Verdict::Same) {
        return None;
    }
    let files = settle_files(step_dir).and_then(|mut files| {
        // `settle` reads no `exhausted-<m>.md`; rule 4 must.
        for name in super::file_names(step_dir) {
            if name.starts_with("exhausted-")
                && Path::new(&name).extension().is_some_and(|ext| ext == "md")
            {
                let text = super::read_file(&step_dir.join(&name))?;
                files.insert(name, text);
            }
        }
        Ok(files)
    });
    match files {
        Ok(files) => after_check(&files, to),
        Err(why) => Some(format!("the step's round files can't be read: {why}")),
    }
}

/// Write the carry record into the first free `carry-<i>.txt` of
/// `step_dir`, created exclusively.
fn write_record(step_dir: &Path, text: &str) -> Result<PathBuf, String> {
    for number in 1.. {
        let path = step_dir.join(format!("carry-{number}.txt"));
        if let Err(error) = locks::link_whole(&path, text)? {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(format!("{}: {error}", path.display()));
        }
        return Ok(path);
    }
    Err(format!("no free carry record in {}", step_dir.display()))
}

/// `lift-carry`: print the carry line, writing the record when both heads
/// can be read.
///
/// # Errors
/// Refuses a step name, PR or head of another form, and a forge or clone
/// failure before either head could be read.
pub fn lift_carry(args: &LiftCarryArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if !is_token(&args.step) {
        return Err(format!("`{}` is not a step name", args.step));
    }
    for (name, head) in [("--from", &args.from), ("--to", &args.to)] {
        if !is_full_sha(head) {
            return Err(format!("{name} `{head}` is no full commit id"));
        }
    }
    let target = with_forge(&run.epic(), async |forge, _| {
        target_of(forge, &args.pr).await
    })?;
    let (line, _) = carry_to(&run, &args.step, &args.pr, &target, &args.from, &args.to)?;
    Ok(Outcome::ok(vec![line.to_string()]))
}

/// The PR's target, as the forge says.
pub(super) async fn target_of(forge: &dyn RunForge, pr: &str) -> Result<ObjectSource, String> {
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` is no PR"))?;
    let (change, url) = change_and_url(forge, pr, project).await?;
    Ok(ObjectSource {
        url,
        target: Target::Branch(change.base),
        head_ref: head_ref(forge.kind(), pr)?,
    })
}

/// `lift-carry` as a landing runs it (#9204): the carry line, and the
/// record it wrote, `None` when a head can't be read.
///
/// # Errors
/// A forge or clone failure before either head could be read.
pub(super) async fn carry(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    pr: &str,
    from: &str,
    to: &str,
) -> Result<(Carry, Option<PathBuf>), String> {
    let target = target_of(forge, pr).await?;
    // The Git work runs runtimes of its own, so it runs on a thread apart
    // from the landing's.
    std::thread::scope(|scope| {
        scope
            .spawn(|| carry_to(run, step, pr, &target, from, to))
            .join()
            .map_err(|_| "lift-carry's Git work panicked".to_owned())?
    })
}

/// Decide whether a lift at `from` carries to `to`, writing the record when
/// both heads can be read.
fn carry_to(
    run: &Run,
    step: &str,
    pr: &str,
    target: &ObjectSource,
    from: &str,
    to: &str,
) -> Result<(Carry, Option<PathBuf>), String> {
    let step_dir = run.step_dir(step)?;
    let bare = Bare::fetch(target)?;
    let mut line = Carry {
        pr: pr.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
        not_carried: None,
    };
    let (Some(from), Some(to)) = (bare.read(from), bare.read(to)) else {
        line.not_carried = Some("a head can't be read from the target project".to_owned());
        return Ok((line, None));
    };
    let repository = bare.repository()?;
    let git = BareGit {
        bare: &bare,
        repository,
    };
    let target_commit = git.id("refs/larch/target")?.to_hex();
    let decision = decide(&git, &target_commit, &from, &to, || {
        checked(&bare, &step_dir, &target_commit, &from, &to)
    })
    .unwrap_or_else(|why| Decision {
        range_diff: String::new(),
        not_carried: Some(why),
    });
    line.not_carried = decision.not_carried;
    let record = format!("{line}\n{}", decision.range_diff);
    let path = write_record(&step_dir, &record)?;
    Ok((line, Some(path)))
}
