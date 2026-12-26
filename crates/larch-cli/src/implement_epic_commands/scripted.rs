//! Script-only steps: reformat (section 3, Reformat steps) and chore (section 3, Chore steps), and the
//! private clones they and the landing's merge-in fallback use.

use super::{
    Outcome, ReformatRecordArgs, Run, StepOnlyArgs, Verb,
    binding::{Pace, with_forge},
    landing::ci_wait_for,
    recording::CheckedResult,
    restricting::{self, changed},
    steps::{add_question, step_local, step_op, step_status},
};
use crate::child_process::bounded_request_in;
use larch_adapters::{
    AddRequest, CheckoutRequest, CloneRequest, CommitMessage, CommitRequest, ConfigMutationRequest,
    ExactDiffRequest, FetchMode, FetchRequest, GitCli, GitCliPolicy, GitConfigKey, GitPath,
    GitPushTarget, GitRef, GitRefspec, GitRemote, GitUrl, GixRepository, MergeRequest,
    NoopProcessObserver, PushRequest, RemoteMutationRequest, TokioProcessRunner,
    runtime::Cancellation,
};
use larch_core::{
    ExternalProcessRunner as _, ExternalProgram, FormatterProgram, RepositoryRead as _, Revision,
    implement_epic::{
        authority,
        chore::{self, Action, Attempt, BranchFact, Fact},
        ci::CiVerdict,
        forge::{
            AccessTier, Account, ChangeRequest, ChangeState, Comment, Failure, IssueText, RunForge,
        },
        last_line,
        ops::{ChildStatus, Op},
        reformat::{self, Command, Recheck, Verdict},
        table::{StepKind, StepState, project_of, reference_parts},
    },
};
use std::{
    collections::BTreeMap, future::Future, path::PathBuf, pin::Pin, sync::Arc, time::Duration,
};

/// A boxed local-work future.
pub type LocalFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// What formatting a branch did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Formatted {
    pub changed: bool,
    pub files: usize,
    pub lines: usize,
    /// The commit pushed, empty when nothing changed.
    pub head: String,
}

/// What merging the target into a PR's branch did in its clone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergedTarget {
    /// The merge was pushed: the branch's new head.
    Pushed(String),
    /// The merge conflicted on these paths; nothing was pushed.
    Conflict(Vec<String>),
    /// The clone's branch is at this head, not the PR's.
    Moved(String),
}

/// How a PR's head compares with what the formatters make of its merge base.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Compared {
    /// The paths that differ, a rename's old and new one both.
    pub paths: Vec<String>,
    /// [`reformat::rest`] of the formatters' tree without them.
    pub rest: String,
}

/// Work in private clones.
pub trait Workspace: Send + Sync {
    /// Clone `branch` from `source_url`, check that it is at `head`, merge
    /// `target` fetched from `target_url` in, and push the branch without
    /// force.
    fn merge_target<'a>(
        &'a self,
        source_url: &'a str,
        branch: &'a str,
        head: &'a str,
        target_url: &'a str,
        target: &'a str,
    ) -> LocalFuture<'a, MergedTarget>;
    /// Merge `base` into `branch` and push it when the merge is clean.
    fn merge_in<'a>(
        &'a self,
        clone_url: &'a str,
        branch: &'a str,
        base: &'a str,
    ) -> LocalFuture<'a, bool>;
    /// Branch from `base`, run the formatters, commit the changes, and push.
    fn format_branch<'a>(
        &'a self,
        clone_url: &'a str,
        base: &'a str,
        branch: &'a str,
        commands: &'a [Command],
    ) -> LocalFuture<'a, Formatted>;
    /// Run the formatters on `merge_base` and compare the result with `head`'s
    /// tree.
    fn recheck<'a>(
        &'a self,
        clone_url: &'a str,
        merge_base: &'a str,
        head: &'a str,
        commands: &'a [Command],
    ) -> LocalFuture<'a, Compared>;
}

/// The real workspace: `git` and the formatters in a temporary clone.
pub struct GitWorkspace;

const FORMATTER_TIMEOUT: Duration = Duration::from_secs(600);

struct Clone {
    dir: PathBuf,
    runner: TokioProcessRunner,
    cancellation: Cancellation,
}

impl Drop for Clone {
    fn drop(&mut self) {
        if let Some(parent) = self.dir.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }
}

fn git_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn reference(text: &str) -> Result<GitRef, String> {
    GitRef::new(text).map_err(git_error)
}

impl Clone {
    async fn new(clone_url: &str) -> Result<Self, String> {
        let root = std::env::temp_dir().join(format!(
            "implement-epic-clone-{}-{}",
            std::process::id(),
            jiff::Timestamp::now().as_nanosecond()
        ));
        std::fs::create_dir_all(&root).map_err(git_error)?;
        let clone = Self {
            dir: root.join("repo"),
            runner: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            cancellation: Cancellation::new(),
        };
        let cli = GitCli::new(&clone.runner, GitCliPolicy::new(&root).map_err(git_error)?);
        let request = CloneRequest {
            url: GitUrl::new(clone_url).map_err(git_error)?,
            directory: Some(GitPath::new("repo").map_err(git_error)?),
            mirror: false,
            shared: false,
            reference: None,
        };
        cli.clone_repository(request, &clone.cancellation)
            .await
            .map_err(git_error)?;
        // A test machine may have no git identity (CI runners don't): the
        // clone's commits name a test committer.
        #[cfg(test)]
        for (key, value) in [
            ("user.name", "larch test"),
            ("user.email", "test@larch.invalid"),
        ] {
            clone.set_config(key, value).await?;
        }
        Ok(clone)
    }

    fn cli(&self) -> Result<GitCli<'_, TokioProcessRunner>, String> {
        Ok(GitCli::new(
            &self.runner,
            GitCliPolicy::new(&self.dir).map_err(git_error)?,
        ))
    }

    async fn checkout(&self, name: &str, create_from: Option<&str>) -> Result<(), String> {
        let request = match create_from {
            Some(start) => CheckoutRequest::Branch {
                create: true,
                force: false,
                no_track: true,
                name: reference(name)?,
                start_point: Some(reference(start)?),
            },
            None => CheckoutRequest::Detach {
                target: reference(name)?,
            },
        };
        self.cli()?
            .checkout(request, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(())
    }

    async fn run_formatters(&self, commands: &[Command]) -> Result<(), String> {
        for command in commands {
            let program = command
                .words
                .first()
                .and_then(|word| FormatterProgram::named(word))
                .ok_or_else(|| format!("`{}` is not an allowed formatter", command.line()))?;
            let request = bounded_request_in(
                ExternalProgram::Formatter(program),
                command.words.iter().skip(1).map(Into::into),
                &self.dir,
                FORMATTER_TIMEOUT,
                Duration::from_secs(2),
                64 * 1024,
            )?;
            let output = self
                .runner
                .run(request, &self.cancellation)
                .await
                .map_err(|error| error.message().to_owned())?;
            let code = output.status().code().unwrap_or(-1);
            if !command.succeeded(code) {
                return Err(format!("`{}` exited {code}", command.line()));
            }
        }
        Ok(())
    }

    /// Stage the tracked changes only (section 3, Reformat steps: "commit the tracked changes").
    async fn stage(&self) -> Result<(), String> {
        let changed = self.changed_tracked().await?;
        if changed.is_empty() {
            return Ok(());
        }
        let request = AddRequest {
            all: false,
            force: false,
            pathspec_from_file: None,
            pathspec_file_nul: false,
            paths: changed
                .iter()
                .map(|path| GitPath::new(path.as_str()).map_err(git_error))
                .collect::<Result<_, _>>()?,
        };
        self.cli()?
            .add(request, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(())
    }

    /// Tracked files the working tree changed.
    async fn changed_tracked(&self) -> Result<Vec<String>, String> {
        let request = ExactDiffRequest {
            cached: false,
            binary: false,
            no_ext_diff: true,
            numstat_z_rename_50: false,
            unified_context: None,
            name_only: true,
            name_status: false,
            quiet: false,
            exit_code: false,
            base: None,
            head: None,
            paths: Vec::new(),
        };
        let result = self
            .cli()?
            .exact_diff(request, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(String::from_utf8_lossy(result.output().stdout())
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    async fn staged_numstat(&self) -> Result<String, String> {
        let request = ExactDiffRequest {
            cached: true,
            binary: false,
            no_ext_diff: true,
            numstat_z_rename_50: true,
            unified_context: None,
            name_only: false,
            name_status: false,
            quiet: false,
            exit_code: false,
            base: None,
            head: None,
            paths: Vec::new(),
        };
        let result = self
            .cli()?
            .exact_diff(request, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(String::from_utf8_lossy(result.output().stdout()).into_owned())
    }

    async fn commit(&self, message: &str) -> Result<(), String> {
        let commit = CommitRequest {
            message: Some(CommitMessage::Literal(message.into())),
            amend: false,
            no_edit: false,
            allow_empty: false,
            only: false,
            pathspec_from_file: None,
            pathspec_file_nul: false,
            paths: Vec::new(),
        };
        self.cli()?
            .commit(commit, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(())
    }

    /// The commit `HEAD` names.
    fn head(&self) -> Result<String, String> {
        GixRepository::open(&self.dir)
            .and_then(|repository| repository.resolve_revision(&Revision::new("HEAD")))
            .map(|id| id.to_hex())
            .map_err(git_error)
    }

    async fn set_config(&self, key: &str, value: &str) -> Result<(), String> {
        let request = ConfigMutationRequest::Set {
            key: GitConfigKey::new(key).map_err(git_error)?,
            value: value.into(),
        };
        self.cli()?
            .config_mutation(request, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(())
    }

    /// Fetch `refs/heads/<branch>` from `url` into `FETCH_HEAD`.
    async fn fetch_branch(&self, url: &str, branch: &str) -> Result<(), String> {
        let remote = GitRemote::new("target").map_err(git_error)?;
        let add = RemoteMutationRequest::Add {
            name: remote.clone(),
            url: GitUrl::new(url).map_err(git_error)?,
        };
        self.cli()?
            .remote_mutation(add, &self.cancellation)
            .await
            .map_err(git_error)?;
        let fetch = FetchRequest {
            remote,
            refspec: Some(GitRefspec::new(format!("refs/heads/{branch}")).map_err(git_error)?),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.cli()?
            .fetch(fetch, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(())
    }

    async fn push(&self, branch: &str) -> Result<(), String> {
        let push = PushRequest {
            remote: GitPushTarget::Configured(GitRemote::new("origin").map_err(git_error)?),
            refspecs: vec![
                GitRefspec::new(format!("HEAD:refs/heads/{branch}")).map_err(git_error)?,
            ],
            force_with_lease: None,
            set_upstream: false,
            prune: false,
        };
        self.cli()?
            .push(push, &self.cancellation)
            .await
            .map_err(git_error)?;
        Ok(())
    }
}

/// Count files and changed lines in `git diff --numstat -z` output.
#[must_use]
pub fn numstat_counts(text: &str) -> (usize, usize) {
    let mut files = 0;
    let mut lines = 0;
    for record in text.split('\0').filter(|record| record.contains('\t')) {
        let mut parts = record.split('\t');
        let added = parts
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        let removed = parts
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(0);
        files += 1;
        lines += added + removed;
    }
    (files, lines)
}

/// Merge `target` into `branch` in a private clone; see
/// [`Workspace::merge_target`]. `identity` names the committer where no git
/// identity is configured (tests).
pub async fn merge_target(
    source_url: &str,
    branch: &str,
    head: &str,
    target_url: &str,
    target: &str,
    identity: Option<(&str, &str)>,
) -> Result<MergedTarget, String> {
    let clone = Clone::new(source_url).await?;
    clone
        .checkout(branch, Some(&format!("origin/{branch}")))
        .await?;
    let at = clone.head()?;
    if at != head {
        return Ok(MergedTarget::Moved(at));
    }
    clone.set_config("commit.gpgsign", "false").await?;
    if let Some((name, email)) = identity {
        clone.set_config("user.name", name).await?;
        clone.set_config("user.email", email).await?;
    }
    clone.fetch_branch(target_url, target).await?;
    let merge = MergeRequest::NoFastForward {
        theirs: reference("FETCH_HEAD")?,
        message: format!("Merge branch '{target}' into {branch}").into(),
    };
    if let Err(error) = clone.cli()?.merge(merge, &clone.cancellation).await {
        let mut conflicted = clone.changed_tracked().await?;
        conflicted.dedup();
        if conflicted.is_empty() {
            return Err(git_error(error));
        }
        return Ok(MergedTarget::Conflict(conflicted));
    }
    clone.push(branch).await?;
    Ok(MergedTarget::Pushed(clone.head()?))
}

/// The merge-in wait: a read every 10 s, up to 300 s.
const MERGE_IN_POLL_SECONDS: u64 = 10;
const MERGE_IN_LIMIT_SECONDS: u64 = 300;

/// Why merging the target into a PR's branch failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeInFailure {
    /// A check refused it; nothing was pushed.
    Refused(String),
    /// The merge conflicted on these paths; nothing was pushed.
    Conflict { pr: String, paths: Vec<String> },
    /// The PR never showed the pushed head: ask again.
    Timeout(String),
    /// A forge or git call failed.
    Failed(String),
}

impl std::fmt::Display for MergeInFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) | Self::Timeout(why) | Self::Failed(why) => formatter.write_str(why),
            Self::Conflict { pr, paths } => {
                write!(
                    formatter,
                    "{pr}: merging its target in conflicts in {}",
                    paths.join(" ")
                )
            }
        }
    }
}

/// Merge a PR's target branch into its branch, on either forge, and wait for
/// the PR to show the new head. The PR must be at one of `heads` (the
/// reviewed head, or the head this landing left); its branch is cloned from
/// its source project (the fork, for a fork PR), never its project's default
/// branch, and pushed without force. A merge keeps every commit and is
/// fork-safe and stack-safe, where a rebase replays them as new ones.
///
/// # Errors
/// Why it was not merged in.
pub async fn merge_target_in(
    forge: &dyn RunForge,
    workspace: &dyn Workspace,
    pace: &Pace,
    pr: &str,
    heads: &[String],
) -> Result<String, MergeInFailure> {
    let failed = |error: Failure| MergeInFailure::Failed(error.to_string());
    let change = forge.read_change(pr).await.map_err(failed)?;
    if !heads.contains(&change.head) {
        return Err(MergeInFailure::Refused(format!(
            "{pr}: its head {} is neither the reviewed head nor the one this landing left: not merged in",
            change.head
        )));
    }
    let source = forge.source_clone(pr).await.map_err(failed)?;
    if change.branch == source.default_branch {
        return Err(MergeInFailure::Refused(format!(
            "{pr}: its branch {} is its project's default branch, and nothing is pushed to a default branch: not merged in",
            change.branch
        )));
    }
    let project = project_of(pr).unwrap_or_default();
    let target_url = forge.settings(project).await.map_err(failed)?.clone_url;
    let merged = workspace
        .merge_target(
            &source.clone_url,
            &change.branch,
            &change.head,
            &target_url,
            &change.base,
        )
        .await
        .map_err(MergeInFailure::Failed)?;
    let head = match merged {
        MergedTarget::Pushed(head) => head,
        MergedTarget::Conflict(paths) => {
            return Err(MergeInFailure::Conflict {
                pr: pr.to_owned(),
                paths,
            });
        }
        MergedTarget::Moved(at) => {
            return Err(MergeInFailure::Refused(format!(
                "{pr}: its branch {} is at {at}, not at {}: not merged in",
                change.branch, change.head
            )));
        }
    };
    if await_head(forge, pace, pr, &head).await.map_err(failed)? != head {
        return Err(MergeInFailure::Timeout(format!(
            "{pr} does not show its merged-in head {head} yet: ask again"
        )));
    }
    Ok(head)
}

/// Wait, within the merge-in's limit, for the PR to show `head`, and return
/// the head it showed last.
///
/// # Errors
/// A failed read of the PR.
pub async fn await_head(
    forge: &dyn RunForge,
    pace: &Pace,
    pr: &str,
    head: &str,
) -> Result<String, Failure> {
    let start = pace.now();
    loop {
        let shown = forge.read_change(pr).await?.head;
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        let left = MERGE_IN_LIMIT_SECONDS.saturating_sub(waited);
        if shown == head || left == 0 {
            return Ok(shown);
        }
        pace.sleep(MERGE_IN_POLL_SECONDS.min(left)).await;
    }
}

impl Workspace for GitWorkspace {
    fn merge_target<'a>(
        &'a self,
        source_url: &'a str,
        branch: &'a str,
        head: &'a str,
        target_url: &'a str,
        target: &'a str,
    ) -> LocalFuture<'a, MergedTarget> {
        Box::pin(merge_target(
            source_url, branch, head, target_url, target, None,
        ))
    }

    fn merge_in<'a>(
        &'a self,
        clone_url: &'a str,
        branch: &'a str,
        base: &'a str,
    ) -> LocalFuture<'a, bool> {
        Box::pin(async move {
            let clone = Clone::new(clone_url).await?;
            clone
                .checkout(branch, Some(&format!("origin/{branch}")))
                .await?;
            let merge = MergeRequest::Commit {
                theirs: reference(&format!("origin/{base}"))?,
                no_edit: true,
                strategy_ours: false,
            };
            if clone
                .cli()?
                .merge(merge, &clone.cancellation)
                .await
                .is_err()
            {
                return Ok(false);
            }
            clone.push(branch).await?;
            Ok(true)
        })
    }

    fn format_branch<'a>(
        &'a self,
        clone_url: &'a str,
        base: &'a str,
        branch: &'a str,
        commands: &'a [Command],
    ) -> LocalFuture<'a, Formatted> {
        Box::pin(async move {
            let clone = Clone::new(clone_url).await?;
            clone
                .checkout(branch, Some(&format!("origin/{base}")))
                .await?;
            clone.run_formatters(commands).await?;
            clone.stage().await?;
            let (files, lines) = numstat_counts(&clone.staged_numstat().await?);
            if files == 0 {
                return Ok(Formatted::default());
            }
            clone.commit("Run the formatters").await?;
            clone.push(branch).await?;
            Ok(Formatted {
                changed: true,
                files,
                lines,
                head: clone.head()?,
            })
        })
    }

    fn recheck<'a>(
        &'a self,
        clone_url: &'a str,
        merge_base: &'a str,
        head: &'a str,
        commands: &'a [Command],
    ) -> LocalFuture<'a, Compared> {
        Box::pin(async move {
            let clone = Clone::new(clone_url).await?;
            clone.checkout(merge_base, None).await?;
            clone.run_formatters(commands).await?;
            clone.stage().await?;
            // The formatters' tree, as a commit of this clone alone.
            if !clone.staged_numstat().await?.is_empty() {
                clone.set_config("commit.gpgsign", "false").await?;
                clone.set_config("core.hooksPath", "/dev/null").await?;
                clone.commit("Run the formatters").await?;
            }
            let made = changed(&clone.dir, merge_base, &clone.head()?)?;
            let given = changed(&clone.dir, merge_base, head)?;
            let paths = reformat::differing(&made, &given)
                .into_iter()
                .map(|path| String::from_utf8(path.to_vec()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "a path that differs is no UTF-8".to_owned())?;
            let rest = reformat::rest(&made, &paths);
            Ok(Compared { paths, rest })
        })
    }
}

/// The closing keyword line of a change that completes `issue`.
fn closing_line(issue: &str) -> String {
    format!("Closes {issue}")
}

/// The write-access check before a scripted step acts: each account's access
/// to each project, read once.
struct Preflight<'a> {
    forge: &'a dyn RunForge,
    seen: BTreeMap<(String, String), Result<AccessTier, Failure>>,
}

impl<'a> Preflight<'a> {
    fn new(forge: &'a dyn RunForge) -> Self {
        Self {
            forge,
            seen: BTreeMap::new(),
        }
    }

    /// Why `account` may not ask for work in `project`; `None` when it can
    /// write there.
    async fn lacks(&mut self, role: &str, account: &Account, project: &str) -> Option<String> {
        // Both forges read a project's path without regard to case.
        let key = (account.id.clone(), project.to_ascii_lowercase());
        if !self.seen.contains_key(&key) {
            let read = self.forge.access_level(project, account).await;
            self.seen.insert(key.clone(), read);
        }
        authority::shortfall(role, account, project, &self.seen[&key])
    }

    /// Whether the read of `account`'s access to `project` failed.
    fn unread(&self, account: &Account, project: &str) -> bool {
        self.seen
            .get(&(account.id.clone(), project.to_ascii_lowercase()))
            .is_some_and(Result::is_err)
    }

    /// Hold `step` with a question when an account behind `text` can't write
    /// to one of `projects`: the `held` line.
    async fn hold(
        &mut self,
        run: &Run,
        step: &str,
        issue: &str,
        text: &IssueText,
        projects: &[String],
    ) -> Result<Option<String>, String> {
        let (accounts, mut lacking) = authority::writers(text);
        for (role, account) in accounts {
            for project in projects {
                lacking.extend(self.lacks(role, account, project).await);
            }
        }
        if lacking.is_empty() {
            return Ok(None);
        }
        held(run, step, issue, projects, &lacking).map(Some)
    }
}

/// Ask the question that holds a step whose block may not run.
fn held(
    run: &Run,
    step: &str,
    issue: &str,
    projects: &[String],
    lacking: &[String],
) -> Result<String, String> {
    let why = authority::question(issue, projects, lacking);
    let reference = add_question(run, &[step.to_owned()], &why)?;
    Ok(format!("held {reference} untrusted block"))
}

/// A step's issue, its project, and its text as the forge gives it now, or
/// the `held` line when who wrote it could not be read.
async fn step_text(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
) -> Result<Result<(String, String, IssueText), String>, String> {
    let issue = run
        .table()?
        .get(name)
        .and_then(|step| step.issue.clone())
        .ok_or_else(|| format!("step `{name}` has no issue"))?;
    let project = project_of(&issue)
        .ok_or("the issue has no project")?
        .to_owned();
    match forge.issue_text(&issue).await {
        Ok(text) => Ok(Ok((issue, project, text))),
        Err(why) => {
            let lacking = [format!(
                "its author and last editor could not be read ({why})"
            )];
            held(run, name, &issue, &[project], &lacking).map(Err)
        }
    }
}

/// Mark a scripted reformat job as running so `next` does not print it again
/// while it runs; a reformat step holds no agent slot. Returns false when a
/// job of the step already runs.
///
/// # Errors
/// Names the file that could not be written.
pub fn claim_script(run: &Run, name: &str) -> Result<Option<ScriptClaim>, String> {
    let path = run.step_dir(name)?.join(SCRIPT_LOCK);
    let pid = std::process::id();
    let line = larch_core::implement_epic::landing::lock_line(pid, name, &run.epic());
    let line = super::locks::started(pid, &line);
    if super::locks::try_lock(&path, &line)? {
        Ok(Some(ScriptClaim { path, line }))
    } else {
        Ok(None)
    }
}

/// The per-step lock file of a running scripted job.
pub const SCRIPT_LOCK: &str = "script.lock";

/// A held lock file of a step, a scripted job's or its attempts', released on
/// every exit path when dropped.
pub struct ScriptClaim {
    pub(super) path: PathBuf,
    pub(super) line: String,
}

impl Drop for ScriptClaim {
    fn drop(&mut self) {
        super::locks::unlock(&self.path, &self.line);
    }
}

/// Wait for the CI of a reformat step's PR as the run's protocol does,
/// starting none: the `pipeline` line, and why the step falls back, `None`
/// on a green end.
async fn reformat_ci(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    pr: &str,
    head: &str,
) -> Result<(String, Option<String>), String> {
    let protocol = run.protocol()?;
    Ok(
        match ci_wait_for(forge, pace, protocol, pr, head, false).await {
            Ok(result) => {
                let first = result.lines.first().cloned().unwrap_or_default();
                let short = match result.verdict {
                    CiVerdict::Green | CiVerdict::None => None,
                    verdict => Some(format!("{} CI", verdict.as_str())),
                };
                (format!("pipeline {first}"), short)
            }
            Err(ended) => (format!("pipeline - {ended}"), Some(ended.reason())),
        },
    )
}

/// The branch `reformat-do` makes for `issue`.
pub(super) fn reformat_branch(issue: &str) -> String {
    let number = reference_parts(issue, '#').map_or(0, |(_, number)| number);
    format!("{number}-reformat")
}

/// Whether the change's branch is one of `project`'s own, not a fork's or one
/// whose project the forge can't name.
pub(super) fn from_project(change: &ChangeRequest, project: &str) -> bool {
    let source = change.source_project.as_deref();
    source.is_some_and(|source| source.eq_ignore_ascii_case(project))
}

/// The merge base the forge gives for the change's own head.
pub(super) fn merge_base(change: &ChangeRequest) -> Option<&str> {
    let base = change.merge_base.as_deref();
    base.filter(|_| change.merge_base_head.as_ref() == Some(&change.head))
}

/// A new PR once the forge shows it at the commit `pushed`: it can show a
/// push late.
///
/// # Errors
/// A failed read, or another head.
async fn shown_at(
    forge: &dyn RunForge,
    pace: &Pace,
    change: ChangeRequest,
    pushed: &str,
) -> Result<ChangeRequest, String> {
    if change.head == pushed {
        return Ok(change);
    }
    let head = await_head(forge, pace, &change.reference, pushed)
        .await
        .map_err(|error| error.to_string())?;
    if head != pushed {
        return Err(format!(
            "{} is at {head}, not at the commit pushed, {pushed}: run the command again",
            change.reference
        ));
    }
    Ok(ChangeRequest { head, ..change })
}

/// Make a reformat step's PR (section 3, Reformat steps, `do`).
///
/// # Errors
/// Fails on a forge or file error.
pub async fn reformat_make(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
) -> Result<Vec<String>, String> {
    let Some(_claim) = claim_script(run, name)? else {
        return Ok(vec!["held running".to_owned()]);
    };
    let (issue, project, text) = match step_text(forge, run, name).await? {
        Ok(found) => found,
        Err(held) => return Ok(vec![held]),
    };
    let projects = [project.clone()];
    if let Some(held) = Preflight::new(forge)
        .hold(run, name, &issue, &text, &projects)
        .await?
    {
        return Ok(vec![held]);
    }
    let commands = match reformat::parse_block(&text.body) {
        Ok(commands) => commands,
        Err(why) => return Ok(vec![Verdict::Full(why).line()]),
    };
    let branch = reformat_branch(&issue);
    let settings = forge
        .settings(&project)
        .await
        .map_err(|error| error.to_string())?;
    let mut lines = Vec::new();
    let change = if let Some(change) = forge
        .find_change(&project, &branch)
        .await
        .map_err(|error| error.to_string())?
    {
        if !from_project(&change, &project) {
            // A fork's branch can have the same name.
            let why = "its open PR is from a branch of another project";
            return Ok(vec![Verdict::Full(why.to_owned()).line()]);
        }
        change
    } else {
        if forge
            .branch(&project, &branch)
            .await
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Ok(vec![
                Verdict::Full("the branch exists with no open PR".to_owned()).line(),
            ]);
        }
        // Read before the push: a read that failed after it would leave a
        // branch with no PR.
        let item = forge
            .read_issue(&issue)
            .await
            .map_err(|error| error.to_string())?;
        let formatted = match workspace
            .format_branch(
                &settings.clone_url,
                &settings.default_branch,
                &branch,
                &commands,
            )
            .await
        {
            Ok(formatted) => formatted,
            Err(why) => {
                return Ok(vec![
                    Verdict::Full(format!("a command failed: {why}")).line(),
                ]);
            }
        };
        if !formatted.changed {
            return Ok(vec![Verdict::Full("nothing changed".to_owned()).line()]);
        }
        lines.push(format!("counts {} {}", formatted.files, formatted.lines));
        let title = format!("Reformat: {}", item.title);
        let body = format!(
            "Formatter output only, made by script.\n\n{}\n",
            closing_line(&issue)
        );
        let change = forge
            .create_change(&project, &branch, &title, &body, true, &item.labels)
            .await
            .map_err(|error| error.to_string())?;
        shown_at(forge, pace, change, &formatted.head).await?
    };
    lines.insert(
        0,
        format!("mr {} {branch} {}", change.reference, change.head),
    );
    let (pipeline, short) = reformat_ci(forge, pace, run, &change.reference, &change.head).await?;
    lines.push(pipeline);
    let verdict = short.map_or_else(
        || Verdict::Agreed {
            pr: change.reference.clone(),
            head: change.head.clone(),
        },
        Verdict::Full,
    );
    lines.push(verdict.line());
    Ok(lines)
}

/// Check a reformat step's PR, read once as `change` (section 3, Reformat steps, `check`):
/// re-run the formatters on that read's merge base and compare the result
/// with its head's tree. A match, and other paths changed, go into the step's
/// [`RECHECK_FILE`](larch_core::implement_epic::agreement::RECHECK_FILE).
///
/// # Errors
/// Fails on a forge or file error.
pub async fn reformat_recheck(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    workspace: &dyn Workspace,
    name: &str,
    change: ChangeRequest,
) -> Result<Vec<String>, String> {
    let merge_base = merge_base(&change)
        .ok_or("the forge reports no merge base for the PR's head")?
        .to_owned();
    let Some(_claim) = claim_script(run, name)? else {
        return Ok(vec!["held running".to_owned()]);
    };
    let (issue, source, text) = match step_text(forge, run, name).await? {
        Ok(found) => found,
        Err(held) => return Ok(vec![held]),
    };
    let pr = change.reference.clone();
    let project = project_of(&pr).ok_or("the PR has no project")?.to_owned();
    // The formatters run in the PR's project.
    let mut projects = vec![source];
    if projects[0] != project {
        projects.push(project.clone());
    }
    if let Some(held) = Preflight::new(forge)
        .hold(run, name, &issue, &text, &projects)
        .await?
    {
        return Ok(vec![held]);
    }
    let commands = match reformat::parse_block(&text.body) {
        Ok(commands) => commands,
        Err(why) => return Ok(vec![Verdict::Full(why).line()]),
    };
    let settings = forge
        .settings(&project)
        .await
        .map_err(|error| error.to_string())?;
    let diff = forge
        .diff(&project, &change.base, &change.head)
        .await
        .map_err(|error| error.to_string())?;
    let lines_changed: usize = diff
        .values()
        .map(|file| file.added.len() + file.removed.len())
        .sum();
    let mut lines = vec![
        format!("mr {pr} {} {}", change.branch, change.head),
        format!("counts {} {lines_changed}", diff.len()),
    ];
    let (pipeline, short) = reformat_ci(forge, pace, run, &pr, &change.head).await?;
    lines.push(pipeline);
    let Compared { paths, rest } = match workspace
        .recheck(&settings.clone_url, &merge_base, &change.head, &commands)
        .await
    {
        Ok(compared) => compared,
        Err(why) => {
            return Ok([
                lines,
                vec![Verdict::Full(format!("a command failed: {why}")).line()],
            ]
            .concat());
        }
    };
    lines.extend(paths.iter().map(|path| format!("beyond {path}")));
    let recheck = Recheck {
        step: name.to_owned(),
        pr: pr.clone(),
        head: change.head.clone(),
        target: change.base,
        base: merge_base,
        commands: reformat::instructions(&commands),
        rest,
        paths: paths.clone(),
    };
    let verdict = if !reformat::listable(&paths) {
        Verdict::Full("check differs in paths that can't be listed".to_owned())
    } else if !paths.is_empty() {
        Verdict::Differs {
            pr,
            head: change.head,
            paths,
        }
    } else if let Some(why) = short {
        Verdict::Full(why)
    } else {
        Verdict::Match {
            pr,
            head: change.head,
        }
    };
    if !matches!(verdict, Verdict::Full(_)) {
        restricting::keep(&run.step_dir(name)?, &recheck)?;
    }
    lines.push(verdict.line());
    Ok(lines)
}

/// Record a reformat verdict (section 3, Reformat steps): a match with green CI is agreed
/// with zero rounds and findings; anything else falls back to the full path. The step changes
/// under one hold of the run's state lock, once it is still as checked and `accept` kept that the
/// result was taken.
///
/// # Errors
/// Refuses output with no verdict line, and a step that changed since it was checked.
pub async fn reformat_settle_checked(
    forge: &dyn RunForge,
    run: &Run,
    checked: CheckedResult<'_>,
) -> Result<Vec<String>, String> {
    let CheckedResult { step, output, .. } = checked;
    let (last, name) = (last_line(output), step.name.as_str());
    if last.starts_with("held ") {
        // A held job recorded nothing: a question or a running job holds it.
        return Ok(vec![format!("held {name}")]);
    }
    let verdict = Verdict::parse(last).ok_or_else(|| format!("`{last}` is no reformat verdict"))?;
    let green = output
        .lines()
        .any(|line| line.starts_with("pipeline green") || line.starts_with("pipeline none"));
    let mr = output
        .lines()
        .find_map(|line| line.strip_prefix("mr "))
        .map(|rest| rest.split(' ').collect::<Vec<_>>());
    let (lock, mut table) = checked.take(run)?;
    let step = table.get_mut(name)?;
    if let Some([pr, _, head]) = mr.as_deref() {
        step.mr = vec![(*pr).to_owned()];
        step.head = vec![(*head).to_owned()];
    }
    // An agreed step is checked again when its landing finds no proof.
    let fresh = matches!(step.state, StepState::Todo | StepState::Doing);
    match verdict {
        Verdict::Match { .. } if green => {
            run.save_table(&table)?;
            let started = if fresh {
                Some(step_local(run, &lock, name, &Op::Start)?.1)
            } else {
                None
            };
            step_local(run, &lock, name, &Op::Review)?;
            let (line, effect) = step_local(run, &lock, name, &Op::Agreed)?;
            drop(lock);
            // The child's status is written; only the last move is printed.
            if let Some(started) = started {
                step_status(forge, started).await;
            }
            let mut lines = vec![line];
            lines.extend(step_status(forge, effect).await);
            lines.push(format!("next land {name}"));
            Ok(lines)
        }
        Verdict::Agreed { .. } => {
            run.save_table(&table)?;
            Ok(vec![format!("next check {name}")])
        }
        other => {
            let (why, note) = match &other {
                Verdict::Differs { paths, .. } => (
                    format!("check differs in {}", paths.join(", ")),
                    reformat::paths_note(paths),
                ),
                Verdict::Full(why) => (why.clone(), reformat::failed_note(why)),
                _ => {
                    let why = "no green CI".to_owned();
                    let note = reformat::failed_note(&why);
                    (why, note)
                }
            };
            step.kind = StepKind::Issue;
            step.note = note;
            let has_pr = !step.mr.is_empty();
            if !has_pr {
                // `step start` left it `doing`, which no agent would pick up.
                step.state = StepState::Todo;
            }
            run.save_table(&table)?;
            let mut lines = Vec::new();
            let mut effects = Vec::new();
            if has_pr {
                let ops = [Op::Start, Op::Review];
                for op in ops.into_iter().skip(usize::from(!fresh)) {
                    effects.push(step_local(run, &lock, name, &op)?);
                }
            }
            drop(lock);
            for (line, effect) in effects {
                lines.push(line);
                lines.extend(step_status(forge, effect).await);
            }
            lines.push(format!("fallback {name} {why}"));
            Ok(lines)
        }
    }
}

/// [`reformat_settle_checked`] on the step as it is.
#[cfg(test)]
pub async fn reformat_settle(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    output: &str,
) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let step = table.get(name).ok_or("no such step")?;
    let checked = CheckedResult {
        step,
        output,
        accept: &|| Ok(()),
    };
    reformat_settle_checked(forge, run, checked).await
}

pub fn reformat_do(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, pace| {
        super::attempts::reformat_do(forge, pace, &run, &GitWorkspace, &args.step)
            .await
            .map(Outcome::ok)
    })
}

pub fn reformat_check(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, pace| {
        super::attempts::reformat_check(forge, pace, &run, &GitWorkspace, &args.step)
            .await
            .map(Outcome::ok)
    })
}

pub fn reformat_record(args: &ReformatRecordArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let output = super::read_file(&args.file)?;
    with_forge(&run.epic(), async |forge, pace| {
        super::attempts::record_reformat(forge, pace, &run, &args.step, &output)
            .await
            .map(Outcome::ok)
    })
}

async fn fact(forge: &dyn RunForge, action: &Action) -> Result<Fact, String> {
    Ok(match action {
        Action::ClosePr { pr, .. } => {
            let change = forge
                .read_change(pr)
                .await
                .map_err(|error| error.to_string())?;
            Fact::Pr {
                open: change.state == ChangeState::Open,
                merged: change.state == ChangeState::Merged,
                branch: change.branch,
                draft: change.draft,
            }
        }
        Action::DeleteBranch { repo, branch } => {
            let found = forge
                .branch(repo, branch)
                .await
                .map_err(|error| error.to_string())?;
            // Read for a missing branch too: a project that can't be read
            // answers as one without the branch, and fails here.
            let open = forge
                .open_changes(repo, branch)
                .await
                .map_err(|error| error.to_string())?;
            if open.exists.is_some_and(|exists| exists != found.is_some()) {
                return Err(format!(
                    "the forge says both that `{branch}` of {repo} exists and that it is missing"
                ));
            }
            Fact::Branch(BranchFact {
                protected: found.as_ref().is_some_and(|found| found.protected),
                default: found.as_ref().is_some_and(|found| found.default),
                tip: found.map(|found| found.head),
                open_from: open.from,
                open_onto: open.onto,
            })
        }
        Action::CloseIssue { issue, .. } => {
            let item = forge
                .read_issue(issue)
                .await
                .map_err(|error| error.to_string())?;
            Fact::Issue { closed: !item.open }
        }
    })
}

/// What a marked comment records of a chore: its action's number, 0 when it
/// does not tell, and for an attempt what it says.
type Record = (usize, Attempt);

/// Of the marked comments `found`, each with what it records, the first of
/// each record by an account with write access to the issue's project. An
/// author the forge does not name, or an access that can't be read, is an
/// error, unless another comment records the same: what the comment says may
/// hold or not. `what` names the kind of comment.
async fn vouched<'c>(
    preflight: &mut Preflight<'_>,
    project: &str,
    what: &str,
    found: Vec<(Record, &'c Comment)>,
) -> Result<BTreeMap<Record, &'c Comment>, Vec<String>> {
    let mut counted = BTreeMap::new();
    let mut unread = Vec::new();
    for (record, comment) in found {
        if counted.contains_key(&record) {
            continue;
        }
        let whose = match record.0 {
            0 => "an unknown action".to_owned(),
            number => format!("action {number}"),
        };
        if comment.author_id.is_empty() {
            let why = format!(
                "the forge names no account for the author of {whose}'s {what} comment {}",
                comment.id
            );
            unread.push((record, why));
            continue;
        }
        let author = Account {
            id: comment.author_id.clone(),
            login: comment.author.clone(),
        };
        let role = format!("{whose}'s {what} comment {}, by", comment.id);
        match preflight.lacks(&role, &author, project).await {
            None => {
                counted.insert(record, comment);
            }
            Some(why) if preflight.unread(&author, project) => unread.push((record, why)),
            Some(_) => {}
        }
    }
    unread.retain(|(record, _)| !counted.contains_key(record));
    if unread.is_empty() {
        Ok(counted)
    } else {
        Err(unread.into_iter().map(|(_, why)| why).collect())
    }
}

/// How a chore goes on with one action once every guard passed.
struct Plan {
    /// Who recorded an earlier attempt at it: the account's id.
    attempted: Option<String>,
    /// The forge shows the recorded attempt's effect: it is not repeated.
    effect: bool,
    /// The tip a deletion may delete.
    tip: Option<String>,
}

/// The actions of one chore run as they are carried out.
struct ChoreRun<'a> {
    forge: &'a dyn RunForge,
    step: &'a str,
    issue: &'a str,
}

impl ChoreRun<'_> {
    /// Whether the account that runs the chore, or `earlier`, the one that
    /// recorded an earlier attempt, left a comment on `target` whose first
    /// line is `mark`. One by any other account proves nothing.
    async fn left(&self, target: &str, mark: &str, earlier: Option<&str>) -> Result<bool, Failure> {
        let me = self.forge.current_user().await?;
        let comments = self.forge.unjudged_comments(target).await?;
        Ok(comments.iter().any(|comment| {
            (comment.author_id == me.id || Some(comment.author_id.as_str()) == earlier)
                && chore::first_line(&comment.body) == mark
        }))
    }

    /// Post `mark` and under it `text` on `target`. A post whose answer is an
    /// error counts only once the comment is read back by its mark, since the
    /// forge may keep the text redacted.
    async fn post(&self, target: &str, mark: &str, text: &str) -> Result<(), String> {
        let body = format!("{mark}\n{text}");
        let Err(why) = self.forge.post_comment(target, &body).await else {
            return Ok(());
        };
        match self.left(target, mark, None).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("{why}; no such comment is on {target}")),
            Err(unread) => Err(format!(
                "{why}; whether it is on {target} is uncertain ({unread})"
            )),
        }
    }

    /// Carry out the planned actions in order, up to the first that can't be
    /// confirmed: a line for each action, how many were done, and whether it
    /// stopped. An action with no plan was done before.
    async fn carry_out_all(
        &self,
        actions: &[Action],
        plans: &BTreeMap<usize, Plan>,
    ) -> (Vec<String>, usize, bool) {
        let mut lines = Vec::new();
        let mut count = 0;
        let mut stopped = false;
        for (number, action) in (1..).zip(actions) {
            let line = action.safe_line();
            let Some(plan) = plans.get(&number) else {
                lines.push(format!("already {number} {line}"));
                continue;
            };
            if stopped {
                lines.push(format!("left {number} {line}"));
                continue;
            }
            match self.carry_out(number, action, plan).await {
                Ok(()) => {
                    count += 1;
                    let word = if plan.effect { "adopted" } else { "done" };
                    lines.push(format!("{word} {number} {line}"));
                }
                Err(why) => {
                    stopped = true;
                    lines.push(format!("stopped {number} {line} ({why})"));
                }
            }
        }
        (lines, count, stopped)
    }

    /// Carry out one action: record the attempt, leave the note, act, and
    /// record it as done, each only when an earlier attempt did not. The
    /// error says how far it came.
    async fn carry_out(&self, number: usize, action: &Action, plan: &Plan) -> Result<(), String> {
        let text = chore::record_text(self.step, number, action);
        if plan.attempted.is_none() {
            let mark = chore::attempt_marker(self.step, number, action, plan.tip.as_deref());
            self.post(self.issue, &mark, &text)
                .await
                .map_err(|why| format!("not tried: its attempt could not be recorded: {why}"))?;
        }
        if let Action::ClosePr {
            pr: target, note, ..
        }
        | Action::CloseIssue {
            issue: target,
            note,
        } = action
            && !note.is_empty()
        {
            self.note(number, action, target, note, plan).await?;
        }
        if !plan.effect {
            self.act(action, plan).await?;
        }
        let mark = chore::done_marker(self.step, number, action);
        self.post(self.issue, &mark, &text)
            .await
            .map_err(|why| format!("it took effect, but its done comment is missing: {why}"))
    }

    async fn note(
        &self,
        number: usize,
        action: &Action,
        target: &str,
        note: &str,
        plan: &Plan,
    ) -> Result<(), String> {
        let mark = chore::note_marker(self.issue, self.step, number, action);
        let state = if plan.effect { "closed" } else { "not closed" };
        if let Some(earlier) = &plan.attempted
            && self
                .left(target, &mark, Some(earlier))
                .await
                .map_err(|why| format!("{state}; whether its note was left is uncertain: {why}"))?
        {
            return Ok(());
        }
        self.post(target, &mark, &format!("\n{note}\n"))
            .await
            .map_err(|why| format!("{state}: its note could not be left: {why}"))
    }

    /// Perform the action. One whose answer is an error counts only once the
    /// forge shows its effect.
    async fn act(&self, action: &Action, plan: &Plan) -> Result<(), String> {
        let tried = match action {
            Action::ClosePr { pr, .. } => self.forge.close_change(pr).await,
            Action::CloseIssue { issue, .. } => {
                self.forge.set_status(issue, ChildStatus::Done).await
            }
            Action::DeleteBranch { repo, branch } => {
                let tip = plan.tip.as_deref().unwrap_or_default();
                let now = fact(self.forge, action)
                    .await
                    .map_err(|why| format!("not deleted: the branch could not be read: {why}"))?;
                let Fact::Branch(now) = now else {
                    return Err("not deleted: the forge reported another kind of item".to_owned());
                };
                if let Some(why) = chore::deletion_guard(&now, tip) {
                    return Err(format!("not deleted: {why}"));
                }
                self.forge.delete_branch(repo, branch, tip).await
            }
        };
        let Err(why) = tried else {
            return Ok(());
        };
        match fact(self.forge, action).await {
            Ok(now) if chore::took_effect(action, &now) => Ok(()),
            Ok(_) => Err(format!("{why}; the forge shows no effect of it")),
            Err(unread) => Err(format!(
                "{why}; whether it took effect is uncertain ({unread})"
            )),
        }
    }
}

/// Why an action does not run.
enum Halt {
    Refused(String),
    /// What the forge shows of its target could not be read.
    Unread(String),
}

/// How to go on with the action at `index`, or why not. `attempt` is the
/// comment that records an earlier attempt at it, and the tip it names.
async fn plan(
    forge: &dyn RunForge,
    actions: &[Action],
    index: usize,
    issue: &str,
    done: &[usize],
    attempt: Option<&(Option<String>, &Comment)>,
) -> Result<Plan, Halt> {
    let action = &actions[index];
    let fact = fact(forge, action).await.map_err(|why| {
        Halt::Unread(attempt.map_or_else(
            || format!("its target could not be read: {why}"),
            |(_, comment)| {
                format!(
                    "whether the attempt in comment {} took effect is uncertain: its target could not be read: {why}",
                    comment.id
                )
            },
        ))
    })?;
    let effect = attempt.is_some() && chore::took_effect(action, &fact);
    if !effect {
        let refusal = chore::guard(actions, index, &fact, issue, done).or_else(|| {
            let (tip, comment) = attempt?;
            chore::attempt_guard(&comment.id, tip.as_deref()?, &fact)
        });
        if let Some(why) = refusal {
            return Err(Halt::Refused(why));
        }
    }
    Ok(Plan {
        attempted: attempt.map(|(_, comment)| comment.author_id.clone()),
        effect,
        tip: match fact {
            Fact::Branch(found) => found.tip,
            _ => None,
        },
    })
}

/// Plan every action not in `done`, and say in a line for each how far it
/// came: the plans, the lines, and whether any action may not run.
///
/// # Errors
/// Fails on a failed read when no earlier run left a record.
async fn plan_all(
    forge: &dyn RunForge,
    actions: &[Action],
    issue: &str,
    done: &[usize],
    attempts: &BTreeMap<Record, &Comment>,
) -> Result<(BTreeMap<usize, Plan>, Vec<String>, bool), String> {
    let fresh = done.is_empty() && attempts.is_empty();
    let mut plans = BTreeMap::new();
    let mut lines = Vec::new();
    let mut halted = false;
    for (index, action) in actions.iter().enumerate() {
        let number = index + 1;
        let line = action.safe_line();
        if done.contains(&number) {
            lines.push(format!("already {number} {line}"));
            continue;
        }
        let planned = match chore::attempt_of(attempts, number) {
            Ok(attempt) => plan(forge, actions, index, issue, done, attempt.as_ref()).await,
            Err(why) => Err(Halt::Refused(why)),
        };
        lines.push(match planned {
            Ok(plan) => {
                let line = match (plan.effect, plan.attempted.is_some()) {
                    (true, _) => format!(
                        "unmarked {number} {line} (an earlier run did it; its done comment is missing)"
                    ),
                    (false, true) => format!(
                        "left {number} {line} (tried before; the forge shows no effect of it)"
                    ),
                    (false, false) => format!("left {number} {line}"),
                };
                plans.insert(number, plan);
                line
            }
            Err(Halt::Unread(why)) if fresh => return Err(why),
            Err(Halt::Unread(why)) => {
                halted = true;
                format!("uncertain {number} {line} ({why})")
            }
            Err(Halt::Refused(why)) => {
                halted = true;
                format!("refused {number} {line} ({why})")
            }
        });
    }
    Ok((plans, lines, halted))
}

/// Hold a chore step that did nothing this run: a question with `why` and a
/// line for each action.
fn hold_chore(
    run: &Run,
    name: &str,
    why: &str,
    mut lines: Vec<String>,
    done: usize,
) -> Result<Outcome, String> {
    let why = format!(
        "chore refused, this run did nothing{why}: {}",
        lines.join("; ")
    );
    add_question(run, &[name.to_owned()], &why)?;
    lines.push(format!("chore {name} 0 {done}"));
    Ok(Outcome::with_code(lines, 1))
}

/// Run a chore step (section 3, Chore steps): every guard first, then the actions not
/// already done, each with its attempt recorded before it and a done comment
/// after it. The first action that can't be confirmed stops the run and holds
/// the step with a question. So does a refusal, and, once an earlier run may
/// have done something, a read that fails; the lines then say how far every
/// action came.
///
/// # Errors
/// Fails on a file error, and on a forge error before any action was tried.
pub async fn run_chore(forge: &dyn RunForge, run: &Run, name: &str) -> Result<Outcome, String> {
    let (issue, source, text) = match step_text(forge, run, name).await? {
        Ok(found) => found,
        Err(held) => return Ok(Outcome::with_code(vec![held], 1)),
    };
    // A block that doesn't parse names no targets; its author is checked
    // before anyone is told what is wrong with it.
    let parsed = chore::parse_block(&text.body);
    let mut projects = vec![source.clone()];
    for target in chore::target_projects(parsed.as_deref().unwrap_or_default()) {
        if target != source {
            projects.push(target);
        }
    }
    let mut preflight = Preflight::new(forge);
    if let Some(held) = preflight.hold(run, name, &issue, &text, &projects).await? {
        return Ok(Outcome::with_code(vec![held], 1));
    }
    let actions = parsed?;
    let comments = match forge.unjudged_comments(&issue).await {
        Ok(comments) => comments,
        Err(why) => {
            let why = format!(
                "; the comments of {issue}, which record what an earlier run did, could not be read ({why})"
            );
            let lines = (1..).zip(&actions).map(|(number, action)| {
                format!(
                    "uncertain {number} {} (whether an earlier run did it is not known)",
                    action.safe_line()
                )
            });
            return hold_chore(run, name, &why, lines.collect(), 0);
        }
    };
    let found = chore::done_markers(&comments, name, &actions).into_iter();
    let found = found.map(|(number, comment)| ((number, Attempt::Whole(None)), comment));
    let done: Vec<usize> = match vouched(&mut preflight, &source, "done", found.collect()).await {
        Ok(done) => done.into_keys().map(|(number, _)| number).collect(),
        Err(lacking) => {
            let held = held(run, name, &issue, &[source], &lacking)?;
            return Ok(Outcome::with_code(vec![held], 1));
        }
    };
    let mut found = chore::attempts(&comments, name, &actions);
    found.retain(|((number, _), _)| !done.contains(number) && done.len() < actions.len());
    let attempts = match vouched(&mut preflight, &source, "attempt", found).await {
        Ok(attempts) => attempts,
        Err(lacking) => {
            let held = held(run, name, &issue, &[source], &lacking)?;
            return Ok(Outcome::with_code(vec![held], 1));
        }
    };
    let (plans, lines, halted) = plan_all(forge, &actions, &issue, &done, &attempts).await?;
    if halted {
        return hold_chore(run, name, "", lines, done.len());
    }
    let chores = ChoreRun {
        forge,
        step: name,
        issue: &issue,
    };
    let (mut lines, count, stopped) = chores.carry_out_all(&actions, &plans).await;
    if stopped {
        let why = format!("chore stopped partway: {}", lines.join("; "));
        add_question(run, &[name.to_owned()], &why)?;
    }
    lines.push(format!("chore {name} {count} {}", done.len()));
    if stopped {
        return Ok(Outcome::with_code(lines, 1));
    }
    let table = run.table()?;
    if table
        .get(name)
        .is_some_and(|step| step.state == StepState::Todo)
    {
        step_op(forge, run, name, &Op::Start).await?;
    }
    Ok(Outcome::ok(lines))
}

pub fn chore(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        run_chore(forge, &run, &args.step).await
    })
}
