//! An in-memory [`RunForge`] with either forge's semantics, for
//! `/implement-epic` tests and the end-to-end dry runs.
//!
//! GitHub references look like `o/r#1` for issues and PRs and the epic is an
//! `[EPIC]` issue; a child's status lives in its title prefix. GitLab issues
//! look like `g/p#1`, merge requests `g/p!1`, epics `g&1`; a child's status
//! lives in its status widget. Scripts queue answers (CI snapshots, update,
//! rebase, and merge results, merge statuses, approvals), and every mutation
//! is logged in `calls`. Reads named in `failing` fail as a forge outage (a
//! 502) would, and those in `fail_times` fail that many times first; any
//! operation that checks its name can be scripted to refuse with a failure
//! of any kind (`script_refusal`). A GitLab
//! merge request's head pipeline, its commit's parents, the CI configuration
//! and pipeline starts are scripted too; on GitHub the gating CI is the checks
//! on the head. The change each head's tree makes, merge bases and raw contents
//! are scripted; `tree_judge` runs a real comparison instead.

use larch_core::gitlab::{GitLabCiConfigSource, unfenced_quick_action_line};
use larch_core::implement_epic::{
    approvals::{
        self, GitHubBranch, GitHubChange, GitLabBranch, GitLabChange, MergeStatus, PrState,
    },
    ci::{self, ChangedFile, Check, HeadPipeline},
    ci_absence::{Evidence, Expected, Unshown},
    first_parents::FirstParents,
    forge::{
        AccessTier, Account, ApprovalTarget, Approvals, AuditItem, AuditPage, Branch, BranchCommit,
        ChangeRequest, ChangeSize, ChangeState, Closer, Comment, Commit, CommitRead, DefaultCi,
        EpicView, Failure, FailureKind, ForgeKind, Gate, Issue, IssueClosure, IssueText, Kept,
        LastEditor, LiftReport, LiftRequest, MergeResult, Mergeability, OpenChanges, Parent,
        Pipeline, RebaseResult, RebaseWait, Recovery, RepoSettings, Requirement, Resolution,
        RunForge, RunFuture, SourceClone, SquashPolicy, StartResult, UpdateResult,
    },
    forge::{ApprovalLift, ApprovalSetting, ApprovalWrite, AutoMerge, Review, ReviewKind},
    holder,
    identity::{ObjectSource, TreeJudge},
    landing::Change,
    lift::{
        self, LiftPlace, LiftSettings,
        binding::{self, LiftClock, LiftRun, Pause},
        live::{LiftWatch, LiveLift},
    },
    ops::ChildStatus,
    settings::MergeMethod,
    table::project_of,
};
use larch_core::{
    DONE_PREFIX, IMPLEMENTING_PREFIX, redact_issue_description_outbound, redact_issue_text_outbound,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

/// One fake issue or epic.
#[derive(Clone, Debug, Default)]
pub struct FakeIssue {
    pub title: String,
    pub body: String,
    pub open: bool,
    /// The GitLab status widget value, or the GitHub title prefix's meaning.
    pub status: Option<ChildStatus>,
    pub labels: Vec<String>,
    pub comments: Vec<Comment>,
    pub closer: Option<Closer>,
    /// The epic this issue is a child of.
    pub parent: Option<String>,
    /// The author; `None` for a deleted account.
    pub author: Option<Account>,
    /// Every edit of the body, oldest first; `None` is an edit by an account
    /// the forge does not name.
    pub edits: Vec<Option<Account>>,
    /// A page of the edit history cannot be read (on GitLab, a notes page
    /// that is no JSON array).
    pub edits_unreadable: bool,
    /// How it was closed; `None` reads from `status` (not planned, else
    /// completed). A status write clears it.
    pub resolution: Option<Resolution>,
    /// When it was closed, in Unix seconds.
    pub closed_at: Option<i64>,
}

/// One fake PR or MR.
#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors the forge's change flags"
)]
pub struct FakeChange {
    pub project: String,
    pub state: ChangeState,
    pub head: String,
    pub branch: String,
    pub base: String,
    pub base_commit: Option<String>,
    pub draft: bool,
    pub merge_commit: Option<String>,
    pub squash_commit: Option<String>,
    pub mergeable: Mergeability,
    /// `Behind` is a stale base, not a rebase the forge asks for.
    pub stale_base: bool,
    /// The head lacks the target's tip; a `Behind` one always does.
    pub behind: bool,
    pub queue: bool,
    pub merge_base: Option<String>,
    /// The head the forge reports `merge_base` for; `None` reads as the
    /// change's own `head`.
    pub merge_base_head: Option<String>,
    pub title: String,
    pub description: String,
    pub comments: Vec<Comment>,
    /// GitLab's `squash` and `squash_on_merge`; `None` on GitHub.
    pub squash: Option<bool>,
    pub squash_on_merge: Option<bool>,
    /// GitLab is still working out the merge status.
    pub checking: bool,
    /// The project the branch lives in; `None` for a deleted fork.
    pub source_project: Option<String>,
    /// Lines added and deleted; `None` when the forge gives no figure.
    pub size: Option<ChangeSize>,
}

/// A change to an epic body that lands just before a body write, as a
/// person's edit or another writer between the read and the write would.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BodyEdit {
    /// Add this text at the end of the body.
    Append(String),
    /// Replace the whole body.
    Replace(String),
}

/// The answer a body write loses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LostWrite {
    /// The write is applied, then reported as a timeout.
    Applied,
    /// Nothing is applied, and a timeout is reported.
    Dropped,
    /// Nothing is applied, and success is reported: a write the forge drops.
    Unapplied,
}

/// One fake GitLab pipeline.
#[derive(Clone, Debug, Default)]
pub struct FakePipeline {
    /// The merge request it belongs to.
    pub change: String,
    /// The project it runs in; its jobs are the checks of `project@<sha>`.
    pub project: String,
    /// The SHA the merge request's `head_pipeline` shows; `None` for none.
    pub sha: Option<String>,
    /// The SHA a read of the pipeline itself gives.
    pub read_sha: Option<String>,
    pub git_ref: String,
    pub created: Option<i64>,
    /// Its `duration`.
    pub seconds: Option<u64>,
    /// The gate's notes on its downstream pipelines.
    pub notes: Vec<String>,
}

/// One scripted answer to a GitLab pipeline start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FakeStart {
    /// A 502; nothing was created.
    Fail,
    /// A 502 after GitLab created the pipeline at `created`.
    Lost { created: i64 },
    /// GitLab refused with this message.
    Refused(String),
}

/// A base branch's approval settings (#9197). The keep file is read from
/// `contents` and the run's account's tier from `tiers`, whatever is set
/// here.
#[derive(Clone, Debug)]
pub enum FakeApprovalBranch {
    GitLab(GitLabBranch),
    GitHub(GitHubBranch),
}

/// A GitLab project's approval settings and auto-merging MRs, for the
/// approval lift (#9198).
///
/// With one set for its project, a change's merge
/// honours its cached `owed` status, which only a title save computes
/// again.
#[derive(Clone, Debug, Default)]
pub struct FakeLiftProject {
    pub host: String,
    pub id: u64,
    /// The project's settings; an MR's own rules are in `mr_rules`.
    pub settings: Vec<ApprovalSetting>,
    /// Each MR's own rules, by change.
    pub mr_rules: BTreeMap<String, Vec<ApprovalSetting>>,
    /// Each other MR's auto-merge, by iid; its state is the change's when
    /// the change is listed.
    pub auto_merge: BTreeMap<u64, AutoMerge>,
    /// A cancel's scripted answer by iid: whether GitLab applied it, and the
    /// failure it answered.
    pub cancel_answers: BTreeMap<u64, (bool, Failure)>,
    /// When other MRs merged, Unix seconds, by iid.
    pub merged_at: BTreeMap<u64, u64>,
}

/// What the fake GitLab's lift runs with (#9198): its pid, which pids
/// live, its clock, and whether HUP, INT or TERM arrived.
#[derive(Clone, Debug)]
pub struct FakeLiftEnv {
    pub pid: u32,
    pub holds: fn(&str) -> bool,
    /// Unix seconds now; a pause adds to it.
    pub clock: Arc<AtomicU64>,
    /// Set to stand for a stop signal.
    pub signalled: Arc<AtomicBool>,
    /// Whether a settings read and write answer only on a second poll, as a
    /// real forge's do, so what waits beside the lift gets its turn.
    pub waits: bool,
}

impl Default for FakeLiftEnv {
    fn default() -> Self {
        Self {
            pid: std::process::id(),
            holds: |line| holder::pid(line).is_some_and(lift::alive),
            clock: Arc::new(AtomicU64::new(1_800_000_000)),
            signalled: Arc::new(AtomicBool::new(false)),
            waits: false,
        }
    }
}

/// A clock that moves only when it pauses, for a lift.
#[derive(Clone, Debug)]
pub struct FakeLiftClock(pub Arc<AtomicU64>);

impl LiftClock for FakeLiftClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    fn pause(&self, seconds: u64) -> Pause<'_> {
        self.0.fetch_add(seconds, Ordering::SeqCst);
        Box::pin(std::future::ready(()))
    }
}

/// A change's own approval facts (#9197). Its state, head, merge status
/// and queue come from the change, the owed approval from
/// `owed`, and GitHub's checks from `checks`, whatever is set here.
#[derive(Clone, Debug)]
pub enum FakeApprovalChange {
    GitLab(GitLabChange),
    GitHub(GitHubChange),
}

/// The fake's whole state.
#[derive(Debug, Default)]
pub struct FakeState {
    pub issues: BTreeMap<String, FakeIssue>,
    pub changes: BTreeMap<String, FakeChange>,
    /// CI snapshots per `project@sha`: each read pops one, the last repeats.
    pub checks: BTreeMap<String, VecDeque<Vec<Check>>>,
    /// Whether a project requires checks (GitHub: of its default branch and
    /// of any PR's target).
    pub requires_checks: BTreeMap<String, bool>,
    /// What a PR's evidence of CI to come says beside its head and target;
    /// unset, nothing is expected (GitHub).
    pub ci_evidence: BTreeMap<String, Evidence>,
    /// The default branch's own CI per `project@sha`: each read pops one,
    /// the last repeats; none scripted reads as `None`.
    pub default_ci: BTreeMap<String, VecDeque<Option<DefaultCi>>>,
    /// Whether a retry's answer lacks the new job's id.
    pub lost_retry_ids: bool,
    /// The files the change that landed a commit changed, per `project@sha`.
    pub landed_files: BTreeMap<String, Vec<ChangedFile>>,
    /// A failed job's repository-fetch error, per `project#job`.
    pub checkout_errors: BTreeMap<String, String>,
    pub settings: BTreeMap<String, RepoSettings>,
    pub branches: BTreeMap<String, Branch>,
    pub tags: BTreeMap<String, Vec<String>>,
    pub durations: BTreeMap<String, BTreeMap<String, u64>>,
    /// Scripted update results per change; empty means `Updated` to a new head.
    pub updates: BTreeMap<String, VecDeque<UpdateResult>>,
    /// Scripted merge results per change; empty means merged.
    pub merges: BTreeMap<String, VecDeque<MergeResult>>,
    /// Changes whose next merge happens but whose answer is lost.
    pub lost_merges: BTreeSet<String>,
    /// Changes in the merge queue or set to auto-merge.
    pub queued: BTreeSet<String>,
    /// Scripted GitLab rebase results per change; empty means `Rebased`.
    pub rebases: BTreeMap<String, VecDeque<RebaseResult>>,
    /// Scripted merge statuses per change, with whether GitLab is still
    /// checking: each read pops one, the last repeats.
    pub statuses: BTreeMap<String, VecDeque<(Mergeability, bool)>>,
    /// Scripted approvals per change: each read pops one, the last repeats.
    pub approvals: BTreeMap<String, VecDeque<Approvals>>,
    /// Whether a person's approval is still owed, per change; a change not
    /// listed owes none. `approval_owed` reads it, and fails as any read
    /// named in `failing` or `fail_times` does.
    pub owed: BTreeMap<String, bool>,
    /// Approval settings per `project:branch`; a branch not listed has none.
    /// The read named `approval_policy` failing every try leaves the rules
    /// (GitLab) or the branch protection (GitHub) unread.
    pub approval_branches: BTreeMap<String, FakeApprovalBranch>,
    /// A change's own approval facts; a change not listed has none.
    pub approval_changes: BTreeMap<String, FakeApprovalChange>,
    /// Source projects per change; absent means the target project.
    pub sources: BTreeMap<String, SourceClone>,
    /// The diff each head makes against its target, by head SHA.
    pub diffs: BTreeMap<String, Change>,
    /// The change each head's tree makes, by head: heads with one text make
    /// the same change, and one with none can't be compared.
    pub trees: BTreeMap<String, String>,
    /// The comparison run on real repositories in place of `trees`.
    pub tree_judge: Option<TreeJudge>,
    /// Merge bases by `project:left:right`, either order. One not listed, of
    /// a change's target and its head, is that change's `merge_base`.
    pub merge_bases: BTreeMap<String, String>,
    /// Raw contents by `project:ref:path`; a missing one is no file.
    pub contents: BTreeMap<String, Vec<u8>>,
    /// Operation names that fail as denied; `read_change <change>` for the
    /// reads of one change.
    pub denied: BTreeSet<String>,
    /// Changes that are there while their target or its compare is not found.
    pub part_gone: BTreeSet<String>,
    /// Read names (`current_user`, `access_level`, `issue_editors`) that fail
    /// as a forge outage.
    pub failing: BTreeSet<String>,
    /// Operation names that fail as a 502 this many more times.
    pub fail_times: BTreeMap<String, u32>,
    /// Operations named in `fail_times` first pass this many more times.
    pub pass_first: BTreeMap<String, u32>,
    /// Comment posts and filed items that land and are refused all the same, as after a
    /// read-back that failed, this many more times.
    pub landed_refusals: u32,
    /// Closes, status writes and branch deletions, by operation name, whose
    /// next call lands and then fails: its answer is lost.
    pub lost_answers: BTreeSet<String>,
    /// Scripted refusals per operation name, of any kind (a child limit, a
    /// timeout, a refusal whose text names a limit): each call pops one
    /// before anything else is checked.
    pub refusals: BTreeMap<String, VecDeque<Failure>>,
    /// GitLab pipelines by id.
    pub pipelines: BTreeMap<String, FakePipeline>,
    /// A merge request's head pipeline id, by change.
    pub head_pipelines: BTreeMap<String, String>,
    /// Commit parents by `project@sha`; a commit not listed is not found.
    pub parents: BTreeMap<String, Vec<String>>,
    /// The changes that contain a commit, by `project@sha` with the full sha;
    /// a commit not listed is in none.
    pub commit_changes: BTreeMap<String, Vec<String>>,
    /// The commits between two refs by `project:from...to`; a missing one is
    /// not found.
    pub histories: BTreeMap<String, Vec<String>>,
    /// Every commit a branch reaches, by `project:branch`, newest first: a
    /// merged branch's own commits too. A branch not listed is not found.
    pub branch_commits: BTreeMap<String, Vec<BranchCommit>>,
    /// The paths a commit of `branch_commits` changed, by `<project>@<sha>`;
    /// one not listed changed none.
    pub commit_files: BTreeMap<String, Vec<String>>,
    /// The commits, as `commit_files` names them, whose files the forge
    /// doesn't list whole.
    pub cut_files: BTreeSet<String>,
    /// Every first-parent listing asked for: `<project> <branch> <since>
    /// <until> <page limit>`.
    pub first_parent_reads: Vec<String>,
    /// Whether a project is archived; one not listed doesn't say.
    pub archived: BTreeMap<String, bool>,
    /// GitLab's `ci_config_path` by project; unset is `.gitlab-ci.yml`, read
    /// from `contents` at the commit.
    pub ci_config_paths: BTreeMap<String, String>,
    /// Scripted start answers per change; with none a start creates a
    /// pipeline at the head.
    pub starts: BTreeMap<String, VecDeque<FakeStart>>,
    /// The account the run is logged in as.
    pub account: Option<Account>,
    /// The most children an epic takes; an add past it is refused as the
    /// child limit.
    pub child_limit: Option<usize>,
    /// The editors of a comment by its id, oldest edit first; one not listed
    /// was never edited.
    pub comment_edits: BTreeMap<String, Vec<Account>>,
    /// The `after` of every page of audit items read.
    pub audit_pages: Vec<Option<String>>,
    /// PRs GitHub lists among a repository's issues.
    pub listed_pulls: BTreeSet<String>,
    /// The id of the account that holds a login, for one that changed hands:
    /// the access of another id under that login is refused.
    pub login_holders: BTreeMap<String, String>,
    /// Access tiers by project or filing destination, then login; an account not listed is `None`,
    /// the run's account `Write`.
    pub tiers: BTreeMap<String, BTreeMap<String, AccessTier>>,
    /// Projects' numeric ids, which a lift's lock and counts are keyed by;
    /// a project not listed has one made from its path.
    pub project_ids: BTreeMap<String, u64>,
    /// Every mutation, in order.
    pub calls: Vec<String>,
    pub next_number: u64,
    /// The head a created change gets on a branch not in `branches`, in place
    /// of the short `c0ffee1` that version 58's fixtures hold.
    pub created_head: Option<String>,
    /// Edits applied one per body write, before its compare.
    pub body_edits: VecDeque<BodyEdit>,
    /// Lost answers, one per body write that reaches its compare.
    pub lost_writes: VecDeque<LostWrite>,
    /// A file whose presence each epic read and body write records in
    /// `watched`, as `read <bool>` or `write <bool>`.
    pub watch: Option<std::path::PathBuf>,
    pub watched: Vec<String>,
    /// One-shot hooks by operation name, each run as that operation starts,
    /// before its checks and with the state unlocked: another process acting
    /// while the call is under way.
    pub before: BTreeMap<String, CallHook>,
    /// GitLab projects' approval lift facts, by project (#9198).
    pub lift_projects: BTreeMap<String, FakeLiftProject>,
    /// What the fake GitLab's lift runs with.
    pub lift_env: FakeLiftEnv,
    /// Where the fake GitLab looks for a live or left lift on an approval
    /// read, as its binding's lift watch does on the host `forge.test`;
    /// `None` looks nowhere.
    pub lift_watch: Option<LiftWatch>,
}

/// A hook [`FakeState::before`] runs once.
pub struct CallHook(pub Box<dyn FnOnce() + Send>);

impl std::fmt::Debug for CallHook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CallHook")
    }
}

/// The fake forge.
#[derive(Debug)]
pub struct FakeRunForge {
    kind: ForgeKind,
    state: Mutex<FakeState>,
}

/// An outbound text whose redaction could not be proved, as both adapters
/// refuse it.
fn unpublished(error: larch_core::IssueMutationError) -> Failure {
    Failure::new(FailureKind::Rejected, error.to_string())
}

fn not_found(what: &str) -> Failure {
    Failure::new(FailureKind::NotFound, what)
}

/// The fake's run account, which also writes its comments.
#[must_use]
pub fn run_account() -> Account {
    Account {
        id: "1".to_owned(),
        login: "run-bot".to_owned(),
    }
}

impl FakeRunForge {
    #[must_use]
    pub fn new(kind: ForgeKind) -> Self {
        Self {
            kind,
            state: Mutex::new(FakeState {
                next_number: 100,
                account: Some(run_account()),
                ..FakeState::default()
            }),
        }
    }

    /// Lock the state for setup or assertions.
    ///
    /// # Panics
    /// Panics when a previous holder panicked.
    pub fn state(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().expect("fake forge state")
    }

    /// The change separator of this forge.
    #[must_use]
    pub const fn change_separator(&self) -> char {
        match self.kind {
            ForgeKind::GitHub => '#',
            ForgeKind::GitLab => '!',
        }
    }

    /// `comment` as this forge's binding reads it: GitHub's says nothing of
    /// its author's access.
    fn as_bound(&self, comment: &Comment) -> Comment {
        Comment {
            trusted: comment.trusted && self.kind == ForgeKind::GitLab,
            ..comment.clone()
        }
    }

    /// Give the account `login` the access `tier` on `project`.
    pub fn set_tier(&self, project: &str, login: &str, tier: AccessTier) {
        self.state()
            .tiers
            .entry(project.to_owned())
            .or_default()
            .insert(login.to_owned(), tier);
    }

    /// Add an open issue (or epic) by the run's account.
    pub fn add_issue(&self, reference: &str, title: &str, body: &str) {
        self.state().issues.insert(
            reference.to_owned(),
            FakeIssue {
                title: title.to_owned(),
                body: body.to_owned(),
                open: true,
                status: Some(ChildStatus::ToDo),
                author: Some(run_account()),
                ..FakeIssue::default()
            },
        );
    }

    /// Add an open change.
    pub fn add_change(&self, reference: &str, branch: &str, head: &str) {
        let project = reference
            .rsplit_once(['#', '!'])
            .map_or(reference, |(project, _)| project)
            .to_owned();
        let squash = (self.kind == ForgeKind::GitLab).then_some(false);
        self.state().changes.insert(
            reference.to_owned(),
            FakeChange {
                source_project: Some(project.clone()),
                project,
                state: ChangeState::Open,
                head: head.to_owned(),
                branch: branch.to_owned(),
                base: "main".to_owned(),
                base_commit: None,
                draft: false,
                merge_commit: None,
                squash_commit: None,
                mergeable: Mergeability::Clean,
                stale_base: false,
                behind: false,
                queue: false,
                merge_base: Some("ba5e000".to_owned()),
                merge_base_head: None,
                title: String::new(),
                description: String::new(),
                comments: Vec::new(),
                squash,
                squash_on_merge: squash,
                checking: false,
                size: None,
            },
        );
    }

    /// Default settings for a project: every method, checks required.
    pub fn add_project(&self, project: &str) {
        let methods = match self.kind {
            ForgeKind::GitHub => vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
            ForgeKind::GitLab => vec![MergeMethod::Merge],
        };
        self.state()
            .requires_checks
            .insert(project.to_owned(), true);
        self.state().settings.insert(
            project.to_owned(),
            RepoSettings {
                default_branch: "main".to_owned(),
                methods,
                merge_without_checks: false,
                clone_url: format!("https://forge.test/{project}.git"),
                squash: SquashPolicy::DefaultOff,
            },
        );
    }

    /// Queue CI snapshots for one commit.
    pub fn script_checks(&self, project: &str, sha: &str, snapshots: Vec<Vec<Check>>) {
        self.state()
            .checks
            .insert(format!("{project}@{sha}"), snapshots.into());
    }

    /// Refuse the next call of `operation` with a failure of `kind`.
    pub fn script_refusal(&self, operation: &str, kind: FailureKind, detail: &str) {
        self.state()
            .refusals
            .entry(operation.to_owned())
            .or_default()
            .push_back(Failure::new(kind, detail));
    }

    fn check(&self, operation: &str) -> Result<(), Failure> {
        let hook = self.state().before.remove(operation);
        if let Some(CallHook(hook)) = hook {
            hook();
        }
        let (denied, failing) = {
            let mut state = self.state();
            if let Some(refusal) = state
                .refusals
                .get_mut(operation)
                .and_then(VecDeque::pop_front)
            {
                return Err(refusal);
            }
            let passes = state.pass_first.get_mut(operation).is_some_and(|left| {
                let passes = *left > 0;
                *left = left.saturating_sub(1);
                passes
            });
            let counted = !passes
                && state.fail_times.get_mut(operation).is_some_and(|left| {
                    let fails = *left > 0;
                    *left = left.saturating_sub(1);
                    fails
                });
            (
                state.denied.contains(operation),
                counted || state.failing.contains(operation),
            )
        };
        if denied {
            return Err(Failure::new(FailureKind::Denied, operation));
        }
        if failing {
            return Err(Failure::new(
                FailureKind::Other,
                format!("{operation} returned 502"),
            ));
        }
        Ok(())
    }

    /// Lose the answer of `operation`, which landed, when that is scripted.
    fn answered(&self, operation: &str) -> Result<(), Failure> {
        if self.state().lost_answers.remove(operation) {
            let why = format!("{operation}'s answer was lost");
            return Err(Failure::new(FailureKind::Other, why));
        }
        Ok(())
    }

    /// Lose the answer of a comment or item that landed, when one is scripted.
    fn landed(&self) -> Result<(), Failure> {
        let mut state = self.state();
        if state.landed_refusals == 0 {
            return Ok(());
        }
        state.landed_refusals -= 1;
        drop(state);
        Err(Failure::new(
            FailureKind::Other,
            "protected-issue-mutation:comment-read-back-failed",
        ))
    }

    /// GitLab's binding posts no line GitLab would run as a quick action.
    fn refuse_quick_action(&self, body: &str) -> Result<(), Failure> {
        if self.kind == ForgeKind::GitLab
            && let Some(line) = unfenced_quick_action_line(body)
        {
            return Err(Failure::new(
                FailureKind::Rejected,
                format!("line {line} starts a GitLab quick action"),
            ));
        }
        Ok(())
    }

    /// Whether `operation` reads within [`approvals::TRIES`] tries.
    fn tried(&self, operation: &str) -> bool {
        (0..approvals::TRIES).any(|_| self.check(operation).is_ok())
    }

    /// The fake's approval requirement (#9197), decided as the bindings do.
    fn requirement(&self, target: ApprovalTarget<'_>) -> Result<Requirement, Failure> {
        self.check("approval_requirement")?;
        let (project, branch, change, methods) = match target {
            ApprovalTarget::Branch {
                project,
                branch,
                methods,
            } => (project.to_owned(), branch.to_owned(), None, methods),
            ApprovalTarget::Change {
                change,
                head,
                methods,
            } => {
                let state = self.state();
                let item = state.changes.get(change).ok_or_else(|| not_found(change))?;
                let pr = FakePr {
                    change: change.to_owned(),
                    head: head.to_owned(),
                    queue: item.queue,
                    state: PrState {
                        open: item.state == ChangeState::Open,
                        draft: item.draft,
                        head: item.head.clone(),
                        merge: merge_status(item),
                    },
                };
                let found = (item.project.clone(), item.base.clone());
                drop(state);
                (found.0, found.1, Some(pr), methods)
            }
        };
        if self.kind == ForgeKind::GitLab {
            let watch = self.state().lift_watch.clone();
            if let Some(LiveLift::Left(file)) =
                watch.and_then(|watch| watch.read("forge.test", self.project_id(&project)))
            {
                return Ok(Requirement::Kept(Kept::LeftLifted(
                    file.display().to_string(),
                )));
            }
        }
        let keep = self.tried("approval_keep").then(|| {
            self.state()
                .contents
                .get(&format!("{project}:{branch}:{}", approvals::KEEP_FILE))
                .map(|bytes| approvals::keep_reason(bytes))
        });
        let login = self
            .state()
            .account
            .clone()
            .unwrap_or_else(run_account)
            .login;
        let tier = self
            .state()
            .tiers
            .get(&project)
            .and_then(|tiers| tiers.get(&login))
            .copied()
            .unwrap_or(AccessTier::None);
        let policy = self.tried("approval_policy");
        let owed = change.as_ref().and_then(|pr| {
            self.tried("approval_owed")
                .then(|| self.state().owed.get(&pr.change).copied().unwrap_or(false))
        });
        let read = FakeRead {
            project,
            branch,
            keep,
            tier,
            policy,
            owed,
            methods: methods.to_vec(),
        };
        Ok(if self.kind == ForgeKind::GitLab {
            self.gitlab_requirement(read, change)
        } else {
            self.github_requirement(read, change)
        })
    }

    fn gitlab_requirement(&self, read: FakeRead, change: Option<FakePr>) -> Requirement {
        let key = format!("{}:{}", read.project, read.branch);
        let state = self.state();
        let protected = state.branches.get(&key).is_some_and(|item| item.protected);
        let mut branch = match state.approval_branches.get(&key) {
            Some(FakeApprovalBranch::GitLab(branch)) => branch.clone(),
            _ => GitLabBranch {
                branch: read.branch,
                keep: None,
                access: None,
                protected: Some(protected),
                rules: Some(Vec::new()),
                protections: Some(Vec::new()),
                codeowners: Some(false),
                approvals_before_merge: Some(0),
                merge_trains: Some(false),
            },
        };
        branch.keep = read.keep;
        branch.access = Some(approvals::gitlab_level(read.tier));
        if !read.policy {
            branch.rules = None;
        }
        let Some(pr) = change else {
            return approvals::gitlab(&branch, None);
        };
        let mut mr = match state.approval_changes.get(&pr.change) {
            Some(FakeApprovalChange::GitLab(mr)) => mr.clone(),
            _ => GitLabChange {
                pr: PrState::default(),
                overwritten: Some(false),
                mr_rules: Some(Vec::new()),
                changes_requested: Some(false),
                blocking_threads: Some(false),
                pipeline: Some(None),
                approval_owed: None,
            },
        };
        drop(state);
        mr.pr = pr.state;
        mr.approval_owed = read.owed;
        approvals::gitlab(&branch, Some((&mr, &pr.head)))
    }

    fn github_requirement(&self, read: FakeRead, change: Option<FakePr>) -> Requirement {
        let key = format!("{}:{}", read.project, read.branch);
        let mut state = self.state();
        let mut branch = match state.approval_branches.get(&key) {
            Some(FakeApprovalBranch::GitHub(branch)) => branch.clone(),
            _ => GitHubBranch {
                branch: read.branch,
                keep: None,
                admin: None,
                protection: Some(None),
                rulesets: Some(Vec::new()),
                queue: Some(false),
                methods: Vec::new(),
            },
        };
        branch.keep = read.keep;
        branch.methods = read.methods;
        branch.admin = Some(read.tier == AccessTier::Admin);
        if !read.policy {
            branch.protection = None;
        }
        let Some(pr) = change else {
            return approvals::github(&branch, None);
        };
        let mut hub = match state.approval_changes.get(&pr.change) {
            Some(FakeApprovalChange::GitHub(hub)) => hub.clone(),
            _ => GitHubChange {
                pr: PrState::default(),
                changes_requested: Some(false),
                open_threads: Some(false),
                checks: None,
                behind: Some(false),
                approval_owed: None,
            },
        };
        let checks = Self::next_snapshot(&mut state, &format!("{}@{}", read.project, pr.head));
        drop(state);
        hub.pr = pr.state;
        if pr.queue {
            branch.queue = Some(true);
        }
        hub.approval_owed = read.owed;
        hub.checks = Some(checks.unwrap_or_default());
        approvals::github(&branch, Some((&hub, &pr.head)))
    }

    fn log(&self, call: String) {
        self.state().calls.push(call);
    }

    /// `project`'s numeric id: the one set in `project_ids`, else an FNV-1a
    /// hash of its path.
    fn project_id(&self, project: &str) -> u64 {
        self.state()
            .project_ids
            .get(project)
            .copied()
            .unwrap_or_else(|| {
                project.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
                })
            })
    }

    fn title_for(&self, title: &str, status: ChildStatus) -> String {
        if self.kind == ForgeKind::GitLab {
            return title.to_owned();
        }
        let bare = title
            .strip_prefix(IMPLEMENTING_PREFIX)
            .or_else(|| title.strip_prefix(DONE_PREFIX))
            .unwrap_or(title);
        match status {
            ChildStatus::InProgress => format!("{IMPLEMENTING_PREFIX}{bare}"),
            ChildStatus::Done => format!("{DONE_PREFIX}{bare}"),
            ChildStatus::ToDo | ChildStatus::NotPlanned => bare.to_owned(),
        }
    }

    fn new_number(&self) -> u64 {
        let mut state = self.state();
        state.next_number += 1;
        state.next_number
    }

    /// The one commit of `project` in `parents` whose full id starts with
    /// `sha`, compared as text; none or several is not found.
    fn full_id(state: &FakeState, project: &str, sha: &str) -> Result<String, Failure> {
        let prefix = format!("{project}@{sha}");
        let mut found = state
            .parents
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .filter_map(|key| key.split_once('@').map(|(_, id)| id.to_owned()));
        match (found.next(), found.next()) {
            (Some(id), None) => Ok(id),
            _ => Err(not_found(&prefix)),
        }
    }

    fn comments_of<'s>(state: &'s mut FakeState, target: &str) -> Option<&'s mut Vec<Comment>> {
        if let Some(issue) = state.issues.get_mut(target) {
            return Some(&mut issue.comments);
        }
        state
            .changes
            .get_mut(target)
            .map(|change| &mut change.comments)
    }

    fn next_snapshot(state: &mut FakeState, key: &str) -> Option<Vec<Check>> {
        let queue = state.checks.entry(key.to_owned()).or_default();
        if queue.len() > 1 {
            queue.pop_front()
        } else {
            queue.front().cloned()
        }
    }

    fn issue_view(reference: &str, issue: &FakeIssue) -> Issue {
        Issue {
            reference: reference.to_owned(),
            title: issue.title.clone(),
            body: issue.body.clone(),
            open: issue.open,
            status: if issue.open { issue.status } else { None },
            labels: issue.labels.clone(),
            url: format!("https://forge.test/{reference}"),
            author: issue.author.clone(),
            resolution: issue.resolution.or(match (issue.open, issue.status) {
                (false, Some(ChildStatus::NotPlanned)) => Some(Resolution::NotPlanned),
                (true, Some(ChildStatus::Done)) | (false, _) => Some(Resolution::Completed),
                (true, _) => None,
            }),
        }
    }

    fn change_view(reference: &str, change: &FakeChange) -> ChangeRequest {
        ChangeRequest {
            reference: reference.to_owned(),
            state: change.state,
            head: change.head.clone(),
            branch: change.branch.clone(),
            base: change.base.clone(),
            base_commit: change.base_commit.clone(),
            draft: change.draft,
            merge_commit: change.merge_commit.clone(),
            squash_commit: change.squash_commit.clone(),
            url: format!("https://forge.test/{reference}"),
            // GitLab names a closing MR by its global id; the fake's is the iid.
            global_id: reference
                .rsplit_once('!')
                .map(|(_, iid)| format!("gid://gitlab/MergeRequest/{iid}")),
            mergeable: change.mergeable.clone(),
            stale_base: change.stale_base,
            behind: change.behind || change.mergeable == Mergeability::Behind,
            queue: change.queue,
            merge_base: change.merge_base.clone(),
            merge_base_head: change.merge_base.as_ref().map(|_| {
                change
                    .merge_base_head
                    .clone()
                    .unwrap_or_else(|| change.head.clone())
            }),
            title: change.title.clone(),
            description: change.description.clone(),
            squash: change.squash,
            squash_on_merge: change.squash_on_merge,
            checking: change.checking,
            not_ready: false,
            source_project: change.source_project.clone(),
        }
    }

    fn next_scripted<T: Clone>(queue: Option<&mut VecDeque<T>>) -> Option<T> {
        let queue = queue?;
        if queue.len() > 1 {
            queue.pop_front()
        } else {
            queue.front().cloned()
        }
    }

    fn policy(state: &FakeState, change: &str) -> SquashPolicy {
        state
            .changes
            .get(change)
            .and_then(|item| state.settings.get(&item.project))
            .map_or(SquashPolicy::DefaultOff, |settings| settings.squash)
    }

    fn do_merge(
        &self,
        change: &str,
        head: &str,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> Result<MergeResult, Failure> {
        self.check("merge")?;
        if self.kind == ForgeKind::GitHub
            && matches!(
                (method, squash),
                (MergeMethod::Squash, Some(false))
                    | (MergeMethod::Merge | MergeMethod::Rebase, Some(true))
            )
        {
            return Err(Failure::new(
                FailureKind::Rejected,
                "the squash flag contradicts the method",
            ));
        }
        let mut state = self.state();
        if Self::cached_owed(&state, change) {
            return Ok(MergeResult::ReviewRequired(Review::new(
                ReviewKind::Approval,
                "not_approved",
            )));
        }
        let policy = Self::policy(&state, change);
        let scripted = state.merges.get_mut(change).and_then(VecDeque::pop_front);
        let allowed = state
            .changes
            .get(change)
            .and_then(|item| state.settings.get(&item.project))
            .is_none_or(|settings| settings.methods.contains(&method));
        let item = state
            .changes
            .get_mut(change)
            .ok_or_else(|| not_found(change))?;
        if let Some(result) = scripted {
            // A forge that refuses for a review shows that review.
            if let MergeResult::ReviewRequired(review) = &result {
                item.mergeable = Mergeability::ReviewRequired(review.clone());
            }
            return Ok(result);
        }
        if !allowed {
            return Ok(MergeResult::MethodNotAllowed);
        }
        if item.head != head {
            return Ok(MergeResult::HeadMoved);
        }
        // GitLab applies `squash` only when it is true; the MR's own flag
        // and the project's policy decide otherwise.
        let squashed = match self.kind {
            ForgeKind::GitHub => false,
            ForgeKind::GitLab => {
                policy == SquashPolicy::Always
                    || squash == Some(true)
                    || item.squash_on_merge.or(item.squash).unwrap_or(false)
            }
        };
        // A full commit id, as a real forge reports a merge.
        let commit = format!("{:040x}", 0x0a00_0000 + state.calls.len());
        let item = state
            .changes
            .get_mut(change)
            .ok_or_else(|| not_found(change))?;
        item.state = ChangeState::Merged;
        item.merge_commit = Some(commit.clone());
        item.squash_commit = squashed.then(|| commit.clone());
        let lost = state.lost_merges.remove(change);
        let flag = squash.map_or_else(String::new, |on| format!(" squash={on}"));
        state
            .calls
            .push(format!("merge {change} {head} {}{flag}", method.as_str()));
        drop(state);
        if lost {
            return Err(Failure::new(FailureKind::Timeout, "the answer was lost"));
        }
        Ok(MergeResult::Merged {
            squash_commit: squashed.then(|| commit.clone()),
            commit,
        })
    }

    /// Whether a change in a lift project owes an approval by its cached
    /// status.
    fn cached_owed(state: &FakeState, change: &str) -> bool {
        state
            .changes
            .get(change)
            .is_some_and(|item| state.lift_projects.contains_key(&item.project))
            && state.owed.get(change).copied().unwrap_or(false)
    }

    /// A lift call's `answer`, as [`FakeLiftEnv::waits`] says.
    fn lift_answer<'a, T: Send + 'a>(&self, answer: Result<T, Failure>) -> RunFuture<'a, T> {
        let waits = self.state().lift_env.waits;
        Box::pin(async move {
            if waits {
                tokio::task::yield_now().await;
            }
            answer
        })
    }

    fn lift_project<'s>(
        state: &'s mut FakeState,
        change: &str,
    ) -> Result<&'s mut FakeLiftProject, Failure> {
        let project = change
            .rsplit_once('!')
            .map_or(change, |(project, _)| project)
            .to_owned();
        state
            .lift_projects
            .get_mut(&project)
            .ok_or_else(|| not_found(&project))
    }

    /// An MR of a lift project, its state read from the change when listed.
    fn auto_merge_view(state: &FakeState, change: &str, iid: u64) -> Option<AutoMerge> {
        let project = change
            .rsplit_once('!')
            .map_or(change, |(project, _)| project);
        let mut view = state
            .lift_projects
            .get(project)?
            .auto_merge
            .get(&iid)?
            .clone();
        if let Some(item) = state.changes.get(&format!("{project}!{iid}")) {
            view.state = item.state;
            view.head.clone_from(&item.head);
        }
        Some(view)
    }

    /// Whether a change still owes an approval by the live settings: what
    /// a title save makes GitLab compute again.
    fn live_owed(state: &FakeState, change: &str) -> bool {
        let Some(item) = state.changes.get(change) else {
            return false;
        };
        let Some(project) = state.lift_projects.get(&item.project) else {
            return false;
        };
        let covering = project.settings.iter().filter(|setting| {
            setting.branches.is_empty()
                || setting
                    .branches
                    .iter()
                    .any(|pattern| approvals::branch_matches(pattern, &item.base))
        });
        let own = project.mr_rules.get(change).into_iter().flatten();
        covering
            .chain(own.filter(|setting| !setting.satisfied))
            .any(|setting| setting.value != setting.lifted)
    }

    /// Make pipeline `id` the merge request's head pipeline.
    pub fn set_head_pipeline(&self, change: &str, id: &str, pipeline: FakePipeline) {
        let mut state = self.state();
        state.pipelines.insert(id.to_owned(), pipeline);
        state
            .head_pipelines
            .insert(change.to_owned(), id.to_owned());
    }

    fn pipeline_url(project: &str, id: &str) -> String {
        format!("https://forge.test/{project}/-/pipelines/{id}")
    }

    fn github_gate(&self, change: &str, head: &str) -> Result<Gate, Failure> {
        self.check("gating_ci")?;
        let project = change
            .rsplit_once('#')
            .map_or(change, |(project, _)| project);
        let checks = Self::next_snapshot(&mut self.state(), &format!("{project}@{head}"))
            .unwrap_or_default();
        let mut checks = checks;
        let requires = self.state().requires_checks.get(project).copied();
        let scripted = self.state().ci_evidence.get(change).cloned();
        let unshown = scripted.map_or_else(Unshown::default, |evidence| evidence.unshown);
        if checks.is_empty() && requires == Some(true) {
            let any = ci::RequiredCheck {
                context: "ci".to_owned(),
                app: None,
            };
            ci::require(&mut checks, &[any]);
        }
        if checks.is_empty() {
            return Ok(Gate::Absent(unshown));
        }
        let seconds = Some(ci::wall_seconds(&checks));
        Ok(Gate::Ours {
            checks,
            url: None,
            seconds,
            project: None,
            notes: Vec::new(),
            unshown,
        })
    }

    fn gitlab_gate(&self, change: &str, head: &str) -> Result<Gate, Failure> {
        self.check("gating_ci")?;
        let (item_head, id) = {
            let state = self.state();
            let item = state.changes.get(change).ok_or_else(|| not_found(change))?;
            (item.head.clone(), state.head_pipelines.get(change).cloned())
        };
        if item_head.is_empty() {
            return Ok(Gate::NoHead);
        }
        if !item_head.eq_ignore_ascii_case(head) {
            return Ok(Gate::NotYet);
        }
        let Some(id) = id else {
            return Ok(Gate::Absent(Unshown::default()));
        };
        let pipeline = self
            .state()
            .pipelines
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found(&id))?;
        let sha = match pipeline.sha.clone() {
            Some(sha) => sha,
            None if self.check("pipeline").is_err() => return Ok(Gate::NotYet),
            None => match pipeline.read_sha.clone() {
                Some(sha) => sha,
                None => return Ok(Gate::NotYet),
            },
        };
        let iid = change.rsplit_once('!').map_or("", |(_, iid)| iid);
        let ours = match ci::head_pipeline(iid, &item_head, &sha, &pipeline.git_ref) {
            HeadPipeline::Head => true,
            HeadPipeline::MergedResults => {
                let key = format!("{}@{sha}", pipeline.project);
                match self.state().parents.get(&key) {
                    Some(parents) => ci::merge_commit_of(parents, &item_head),
                    None => return Ok(Gate::NotYet),
                }
            }
            HeadPipeline::Other => false,
        };
        if !ours {
            return Ok(Gate::NotYet);
        }
        let key = format!("{}@{sha}", pipeline.project);
        let checks = Self::next_snapshot(&mut self.state(), &key).unwrap_or_default();
        Ok(Gate::Ours {
            checks,
            url: Some(Self::pipeline_url(&pipeline.project, &id)),
            seconds: pipeline.seconds,
            project: Some(pipeline.project),
            notes: pipeline.notes,
            unshown: Unshown::default(),
        })
    }

    fn gitlab_configured(&self, project: &str, sha: &str) -> bool {
        let state = self.state();
        let path = state.ci_config_paths.get(project).map(String::as_str);
        match GitLabCiConfigSource::from_project(path, false) {
            GitLabCiConfigSource::External => true,
            GitLabCiConfigSource::RepositoryFile(file) => state
                .contents
                .contains_key(&format!("{project}:{sha}:{file}")),
        }
    }

    fn gitlab_start(&self, change: &str) -> Result<StartResult, Failure> {
        self.check("start_ci")?;
        let (project, head, scripted) = {
            let mut state = self.state();
            state.calls.push(format!("start-ci {change}"));
            let scripted = state.starts.get_mut(change).and_then(VecDeque::pop_front);
            let item = state.changes.get(change).ok_or_else(|| not_found(change))?;
            let found = (item.project.clone(), item.head.clone(), scripted);
            drop(state);
            found
        };
        let created = match scripted {
            Some(FakeStart::Fail) => {
                return Err(Failure::new(FailureKind::Other, "start_ci returned 502"));
            }
            Some(FakeStart::Refused(message)) => return Ok(StartResult::Refused(message)),
            Some(FakeStart::Lost { created }) => Some(created),
            None => None,
        };
        let id = self.new_number().to_string();
        let iid = change.rsplit_once('!').map_or("", |(_, iid)| iid);
        self.set_head_pipeline(
            change,
            &id,
            FakePipeline {
                change: change.to_owned(),
                project: project.clone(),
                sha: Some(head),
                read_sha: None,
                git_ref: format!("refs/merge-requests/{iid}/head"),
                created,
                seconds: None,
                notes: Vec::new(),
            },
        );
        if created.is_some() {
            return Err(Failure::new(FailureKind::Other, "start_ci returned 502"));
        }
        Ok(StartResult::Started {
            url: Self::pipeline_url(&project, &id),
            id,
        })
    }
}

/// A fake change's merge status for the approval requirement: unread
/// while GitLab is still working it out, else its conflict or staleness.
const fn merge_status(item: &FakeChange) -> Option<MergeStatus> {
    if item.checking {
        return None;
    }
    Some(match item.mergeable {
        Mergeability::Conflict => MergeStatus::Conflict,
        Mergeability::Behind if !item.stale_base => MergeStatus::Behind,
        _ => MergeStatus::Clear,
    })
}

/// A change the fake's approval requirement reads.
struct FakePr {
    change: String,
    head: String,
    queue: bool,
    state: PrState,
}

/// What the fake's approval requirement reads on both forges.
struct FakeRead {
    project: String,
    branch: String,
    keep: approvals::Fact<Option<String>>,
    tier: AccessTier,
    policy: bool,
    owed: Option<bool>,
    /// The merge methods a lift's admin merge could use, as the target gives them.
    methods: Vec<MergeMethod>,
}

fn boxed<'a, T: Send + 'a>(result: Result<T, Failure>) -> RunFuture<'a, T> {
    Box::pin(std::future::ready(result))
}

impl RunForge for FakeRunForge {
    fn kind(&self) -> ForgeKind {
        self.kind
    }

    fn read_epic<'a>(&'a self, epic: &'a str) -> RunFuture<'a, EpicView> {
        if let Err(failure) = self.check("read_epic") {
            return boxed(Err(failure));
        }
        let mut state = self.state();
        if let Some(path) = state.watch.clone() {
            state.watched.push(format!("read {}", path.exists()));
        }
        boxed(
            state
                .issues
                .get(epic)
                .ok_or_else(|| not_found(epic))
                .map(|issue| EpicView {
                    reference: epic.to_owned(),
                    title: issue.title.clone(),
                    body: issue.body.clone(),
                    open: issue.open,
                    url: format!("https://forge.test/{epic}"),
                }),
        )
    }

    fn write_epic_body<'a>(
        &'a self,
        epic: &'a str,
        before: &'a str,
        after: &'a str,
    ) -> RunFuture<'a, ()> {
        boxed(self.check("write_epic_body").and_then(|()| {
            // As both adapters' mutation owner does.
            let after = redact_issue_description_outbound(after).map_err(unpublished)?;
            let mut state = self.state();
            if let Some(path) = state.watch.clone() {
                state.watched.push(format!("write {}", path.exists()));
            }
            let edit = state.body_edits.pop_front();
            let issue = state.issues.get_mut(epic).ok_or_else(|| not_found(epic))?;
            match edit {
                Some(BodyEdit::Append(text)) => issue.body.push_str(&text),
                Some(BodyEdit::Replace(text)) => issue.body = text,
                None => {}
            }
            if issue.body != before {
                return Err(Failure::new(FailureKind::Conflict, "the body changed"));
            }
            let lost = state.lost_writes.pop_front();
            if lost == Some(LostWrite::Dropped) {
                return Err(Failure::new(FailureKind::Timeout, "the write timed out"));
            }
            if lost == Some(LostWrite::Unapplied) {
                return Ok(());
            }
            let issue = state.issues.get_mut(epic).ok_or_else(|| not_found(epic))?;
            issue.body = after;
            state.calls.push(format!("write-body {epic}"));
            drop(state);
            if lost == Some(LostWrite::Applied) {
                return Err(Failure::new(FailureKind::Timeout, "the write timed out"));
            }
            Ok(())
        }))
    }

    fn epic_children<'a>(&'a self, epic: &'a str) -> RunFuture<'a, Vec<Issue>> {
        let state = self.state();
        boxed(Ok(state
            .issues
            .iter()
            .filter(|(_, issue)| issue.parent.as_deref() == Some(epic))
            .map(|(reference, issue)| Self::issue_view(reference, issue))
            .collect()))
    }

    fn add_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> RunFuture<'a, ()> {
        boxed(self.check("add_child").and_then(|()| {
            let mut state = self.state();
            let children = state
                .issues
                .values()
                .filter(|item| item.parent.as_deref() == Some(epic))
                .count();
            let fresh = state
                .issues
                .get(issue)
                .is_some_and(|item| item.parent.is_none());
            if fresh && state.child_limit.is_some_and(|limit| children >= limit) {
                return Err(Failure::new(
                    FailureKind::ChildLimit,
                    "the epic is at its limit of children",
                ));
            }
            let item = state
                .issues
                .get_mut(issue)
                .ok_or_else(|| not_found(issue))?;
            match item.parent.as_deref() {
                Some(parent) if parent != epic => {
                    return Err(Failure::new(
                        FailureKind::OtherParent,
                        "the issue already has another parent",
                    ));
                }
                Some(_) => return Ok(()),
                None => item.parent = Some(epic.to_owned()),
            }
            state.calls.push(format!("add-child {epic} {issue}"));
            drop(state);
            Ok(())
        }))
    }

    fn close_epic<'a>(&'a self, epic: &'a str) -> RunFuture<'a, ()> {
        boxed(self.check("close_epic").and_then(|()| {
            let mut state = self.state();
            let open_child = state
                .issues
                .values()
                .any(|issue| issue.parent.as_deref() == Some(epic) && issue.open);
            if open_child {
                return Err(Failure::new(
                    FailureKind::Rejected,
                    "the epic still has open children",
                ));
            }
            state
                .issues
                .get_mut(epic)
                .ok_or_else(|| not_found(epic))?
                .open = false;
            state.calls.push(format!("close-epic {epic}"));
            drop(state);
            Ok(())
        }))
    }

    fn read_issue<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Issue> {
        if let Err(failure) = self.check("read_issue") {
            return boxed(Err(failure));
        }
        let state = self.state();
        boxed(
            state
                .issues
                .get(issue)
                .map(|item| Self::issue_view(issue, item))
                .ok_or_else(|| not_found(issue)),
        )
    }

    fn set_status<'a>(&'a self, issue: &'a str, status: ChildStatus) -> RunFuture<'a, ()> {
        boxed(self.check("set_status").and_then(|()| {
            let title = {
                let state = self.state();
                state
                    .issues
                    .get(issue)
                    .ok_or_else(|| not_found(issue))?
                    .title
                    .clone()
            };
            let title = self.title_for(&title, status);
            let mut state = self.state();
            let item = state
                .issues
                .get_mut(issue)
                .ok_or_else(|| not_found(issue))?;
            item.title = title;
            item.open = !status.is_closed();
            item.status = Some(status);
            item.resolution = None;
            state
                .calls
                .push(format!("status {issue} {}", status.as_str()));
            drop(state);
            self.answered("set_status")
        }))
    }

    fn closed_by<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Option<Closer>> {
        let state = self.state();
        boxed(
            state
                .issues
                .get(issue)
                .map(|item| if item.open { None } else { item.closer.clone() })
                .ok_or_else(|| not_found(issue)),
        )
    }

    fn create_issue<'a>(
        &'a self,
        project: &'a str,
        title: &'a str,
        body: &'a str,
        labels: &'a [String],
    ) -> RunFuture<'a, String> {
        boxed(self.check("create_issue").map(|()| {
            let reference = format!("{project}#{}", self.new_number());
            self.add_issue(&reference, title, body);
            let mut state = self.state();
            if let Some(issue) = state.issues.get_mut(&reference) {
                issue.labels = labels.to_vec();
            }
            state
                .calls
                .push(format!("create-issue {reference} {title}"));
            drop(state);
            reference
        }))
    }

    fn find_open_issue<'a>(
        &'a self,
        project: &'a str,
        title: &'a str,
    ) -> RunFuture<'a, Option<String>> {
        let state = self.state();
        boxed(Ok(state
            .issues
            .iter()
            .find(|(reference, issue)| {
                issue.open && issue.title == title && reference.starts_with(&format!("{project}#"))
            })
            .map(|(reference, _)| reference.clone())))
    }

    fn open_issues<'a>(&'a self, project: &'a str) -> RunFuture<'a, Vec<Issue>> {
        boxed(self.check("open_issues").map(|()| {
            self.state()
                .issues
                .iter()
                .filter(|(reference, issue)| {
                    issue.open && reference.starts_with(&format!("{project}#"))
                })
                .map(|(reference, issue)| Self::issue_view(reference, issue))
                .collect()
        }))
    }

    fn parent_of<'a>(&'a self, issue: &'a str, epic: &'a str) -> RunFuture<'a, Parent> {
        boxed(self.check("parent_of").and_then(|()| {
            let parent = self
                .state()
                .issues
                .get(issue)
                .ok_or_else(|| not_found(issue))?
                .parent
                .clone();
            Ok(match parent.as_deref() {
                None => Parent::None,
                Some(parent) if parent == epic => Parent::This,
                Some(_) => Parent::Other,
            })
        }))
    }

    fn comments<'a>(&'a self, target: &'a str) -> RunFuture<'a, Vec<Comment>> {
        if let Err(failure) = self.check("comments") {
            return boxed(Err(failure));
        }
        let mut state = self.state();
        // As the bindings do, a forge's own system notes are left out.
        boxed(
            Self::comments_of(&mut state, target)
                .map(|comments| {
                    comments
                        .iter()
                        .filter(|comment| !comment.system)
                        .map(|comment| self.as_bound(comment))
                        .collect()
                })
                .ok_or_else(|| not_found(target)),
        )
    }

    fn unjudged_comments<'a>(&'a self, target: &'a str) -> RunFuture<'a, Vec<Comment>> {
        Box::pin(async move {
            let mut comments = self.comments(target).await?;
            for comment in &mut comments {
                comment.trusted = false;
            }
            Ok(comments)
        })
    }

    fn post_comment<'a>(&'a self, target: &'a str, body: &'a str) -> RunFuture<'a, String> {
        boxed(self.check("post_comment").and_then(|()| {
            // As both adapters do.
            let kept = redact_issue_text_outbound(body).map_err(unpublished)?;
            self.refuse_quick_action(&kept)?;
            let id = self.new_number().to_string();
            let mut state = self.state();
            let comments =
                Self::comments_of(&mut state, target).ok_or_else(|| not_found(target))?;
            comments.push(Comment {
                id: id.clone(),
                author: "run-bot".to_owned(),
                author_id: run_account().id,
                trusted: true,
                body: kept,
                created_at: String::new(),
                system: false,
            });
            state.calls.push(format!("comment {target}"));
            drop(state);
            self.landed()?;
            Ok(id)
        }))
    }

    fn edit_comment<'a>(
        &'a self,
        target: &'a str,
        id: &'a str,
        body: &'a str,
    ) -> RunFuture<'a, ()> {
        boxed(self.check("edit_comment").and_then(|()| {
            let kept = redact_issue_text_outbound(body).map_err(unpublished)?;
            let mut state = self.state();
            let comments =
                Self::comments_of(&mut state, target).ok_or_else(|| not_found(target))?;
            let comment = comments
                .iter_mut()
                .find(|comment| comment.id == id)
                .ok_or_else(|| not_found(id))?;
            comment.body = kept;
            state.calls.push(format!("edit-comment {target} {id}"));
            drop(state);
            Ok(())
        }))
    }

    fn read_comment<'a>(&'a self, target: &'a str, id: &'a str) -> RunFuture<'a, Option<Comment>> {
        boxed(self.check("read_comment").and_then(|()| {
            Self::comments_of(&mut self.state(), target)
                .map(|comments| {
                    comments
                        .iter()
                        .find(|comment| comment.id == id)
                        .map(|comment| self.as_bound(comment))
                })
                .ok_or_else(|| not_found(target))
        }))
    }

    fn delete_comment<'a>(&'a self, target: &'a str, id: &'a str) -> RunFuture<'a, ()> {
        boxed(self.check("delete_comment").and_then(|()| {
            let mut state = self.state();
            let comments =
                Self::comments_of(&mut state, target).ok_or_else(|| not_found(target))?;
            let before = comments.len();
            comments.retain(|comment| comment.id != id);
            if comments.len() == before {
                return Err(not_found(id));
            }
            state.calls.push(format!("delete-comment {target} {id}"));
            drop(state);
            Ok(())
        }))
    }

    fn read_change<'a>(&'a self, change: &'a str) -> RunFuture<'a, ChangeRequest> {
        if let Err(failure) = self.check("read_change") {
            return boxed(Err(failure));
        }
        let mut state = self.state();
        let status = Self::next_scripted(state.statuses.get_mut(change));
        if let (Some((status, checking)), Some(item)) = (status, state.changes.get_mut(change)) {
            item.mergeable = status;
            item.checking = checking;
        }
        let read = state
            .changes
            .get(change)
            .map(|item| Self::change_view(change, item))
            .ok_or_else(|| not_found(change));
        // Its target or its compare is gone, as a forge finds after the change.
        let part_gone = state.part_gone.contains(change);
        drop(state);
        boxed(read.and_then(|view| {
            if part_gone {
                return Err(not_found(&view.base).of_related());
            }
            self.check(&format!("read_change {change}")).map(|()| view)
        }))
    }

    fn find_change<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
    ) -> RunFuture<'a, Option<ChangeRequest>> {
        let state = self.state();
        boxed(Ok(state
            .changes
            .iter()
            .find(|(_, item)| {
                item.project == project && item.branch == branch && item.state == ChangeState::Open
            })
            .map(|(reference, item)| Self::change_view(reference, item))))
    }

    fn changes_from<'a>(&'a self, project: &'a str, branch: &'a str) -> RunFuture<'a, Vec<String>> {
        boxed(self.check("changes_from").map(|()| {
            self.state()
                .changes
                .iter()
                .filter(|(_, item)| {
                    item.project == project
                        && item.branch == branch
                        && item.state == ChangeState::Open
                })
                .map(|(reference, _)| reference.clone())
                .collect()
        }))
    }

    fn create_change<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
        title: &'a str,
        _body: &'a str,
        draft: bool,
        _labels: &'a [String],
    ) -> RunFuture<'a, ChangeRequest> {
        boxed(self.check("create_change").and_then(|()| {
            let reference = format!("{project}{}{}", self.change_separator(), self.new_number());
            let head = {
                let state = self.state();
                state
                    .branches
                    .get(&format!("{project}:{branch}"))
                    .map(|_| "b0b0b0b".to_owned())
                    .or_else(|| state.created_head.clone())
            }
            .unwrap_or_else(|| "c0ffee1".to_owned());
            self.add_change(&reference, branch, &head);
            let mut state = self.state();
            let item = state
                .changes
                .get_mut(&reference)
                .ok_or_else(|| not_found(&reference))?;
            item.draft = draft;
            let view = Self::change_view(&reference, item);
            state
                .calls
                .push(format!("create-change {reference} {title}"));
            drop(state);
            Ok(view)
        }))
    }

    fn diff<'a>(
        &'a self,
        _project: &'a str,
        _base: &'a str,
        head: &'a str,
    ) -> RunFuture<'a, Change> {
        if let Err(failure) = self.check("diff") {
            return boxed(Err(failure));
        }
        let diff = self.state().diffs.get(head).cloned().unwrap_or_default();
        boxed(Ok(diff))
    }

    fn first_same<'a>(
        &'a self,
        source: &'a ObjectSource,
        pairs: &'a [(String, String)],
    ) -> RunFuture<'a, Option<usize>> {
        if let Err(failure) = self.check("first_same") {
            return boxed(Err(failure));
        }
        let state = self.state();
        let judge = state.tree_judge;
        let trees = state.trees.clone();
        drop(state);
        if let Some(judge) = judge {
            let judged = judge(source, pairs);
            return boxed(judged.map_err(|why| Failure::new(FailureKind::Other, why)));
        }
        let tree = |head: &String| trees.get(head).ok_or_else(|| not_found(head));
        boxed((|| {
            for (index, (reviewed, head)) in pairs.iter().enumerate() {
                if tree(reviewed)? == tree(head)? {
                    return Ok(Some(index));
                }
            }
            Ok(None)
        })())
    }

    fn merge_base<'a>(
        &'a self,
        project: &'a str,
        left: &'a str,
        right: &'a str,
    ) -> RunFuture<'a, Option<String>> {
        if let Err(failure) = self.check("merge_base") {
            return boxed(Err(failure));
        }
        let state = self.state();
        boxed(Ok(state
            .merge_bases
            .get(&format!("{project}:{left}:{right}"))
            .or_else(|| state.merge_bases.get(&format!("{project}:{right}:{left}")))
            .or_else(|| {
                // A change's target, by name or as merged, and its head.
                let of = |change: &&FakeChange| {
                    change.project == project
                        && change.head == right
                        && (change.base == left || change.base_commit.as_deref() == Some(left))
                };
                state.changes.values().find(of)?.merge_base.as_ref()
            })
            .cloned()))
    }

    fn remove_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> RunFuture<'a, ()> {
        boxed(self.check("remove_child").and_then(|()| {
            let mut state = self.state();
            let item = state
                .issues
                .get_mut(issue)
                .ok_or_else(|| not_found(issue))?;
            if item.parent.as_deref() == Some(epic) {
                item.parent = None;
            }
            state.calls.push(format!("remove-child {epic} {issue}"));
            drop(state);
            Ok(())
        }))
    }

    fn checks<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Vec<Check>> {
        let snapshot = Self::next_snapshot(&mut self.state(), &format!("{project}@{sha}"));
        boxed(Ok(snapshot.unwrap_or_default()))
    }

    /// The retried job's new id is `<job>-retried`.
    fn retry_job<'a>(&'a self, project: &'a str, job: &'a str) -> RunFuture<'a, Option<String>> {
        self.log(format!("retry {project} {job}"));
        boxed(self.check("retry_job").map(|()| {
            let lost = self.state().lost_retry_ids;
            (!lost).then(|| format!("{job}-retried"))
        }))
    }

    /// Logged as `default-ci <project> <commit> <pipeline id or ->`.
    fn default_ci<'a>(
        &'a self,
        project: &'a str,
        commit: &'a str,
        _branch: &'a str,
        pipeline: Option<&'a str>,
    ) -> RunFuture<'a, Option<DefaultCi>> {
        self.log(format!(
            "default-ci {project} {commit} {}",
            pipeline.unwrap_or("-")
        ));
        boxed(self.check("default_ci").map(|()| {
            let mut state = self.state();
            let queue = state
                .default_ci
                .entry(format!("{project}@{commit}"))
                .or_default();
            let read = if queue.len() > 1 {
                queue.pop_front().flatten()
            } else {
                queue.front().cloned().flatten()
            };
            drop(state);
            read
        }))
    }

    fn landed_files<'a>(
        &'a self,
        project: &'a str,
        commit: &'a str,
        _branch: &'a str,
    ) -> RunFuture<'a, Vec<ChangedFile>> {
        boxed(self.check("landed_files").map(|()| {
            self.state()
                .landed_files
                .get(&format!("{project}@{commit}"))
                .cloned()
                .unwrap_or_default()
        }))
    }

    fn checkout_error<'a>(
        &'a self,
        project: &'a str,
        job: &'a str,
    ) -> RunFuture<'a, Option<String>> {
        boxed(self.check("checkout_error").map(|()| {
            self.state()
                .checkout_errors
                .get(&format!("{project}#{job}"))
                .cloned()
        }))
    }

    fn gating_ci<'a>(&'a self, change: &'a str, head: &'a str) -> RunFuture<'a, Gate> {
        boxed(match self.kind {
            ForgeKind::GitHub => self.github_gate(change, head),
            ForgeKind::GitLab => self.gitlab_gate(change, head),
        })
    }

    fn ci_evidence<'a>(&'a self, change: &'a str) -> RunFuture<'a, Evidence> {
        boxed(self.check("ci_evidence").and_then(|()| {
            let state = self.state();
            let item = state.changes.get(change).ok_or_else(|| not_found(change))?;
            let scripted = state.ci_evidence.get(change);
            let project = change.rsplit_once('#').map_or(change, |(own, _)| own);
            // What the gate's next read gives, so what registers after its last.
            let next = state.checks.get(&format!("{project}@{}", item.head));
            let next = next.and_then(VecDeque::front);
            let evidence = Evidence {
                head: item.head.clone(),
                present: next.map_or_else(BTreeSet::new, |checks| ci::given(checks)),
                target: item.base.clone(),
                unshown: scripted.map_or_else(Unshown::default, |own| own.unshown.clone()),
                expected: scripted.map_or(Expected::Nothing, |own| own.expected.clone()),
            };
            drop(state);
            Ok(evidence)
        }))
    }

    fn ci_configured<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, bool> {
        boxed(self.check("ci_configured").map(|()| match self.kind {
            ForgeKind::GitHub => true,
            ForgeKind::GitLab => self.gitlab_configured(project, sha),
        }))
    }

    fn ci_pipelines<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<Pipeline>> {
        boxed(self.check("ci_pipelines").map(|()| {
            self.state()
                .pipelines
                .iter()
                .filter(|(_, pipeline)| pipeline.change == change)
                .map(|(id, pipeline)| Pipeline {
                    id: id.clone(),
                    sha: pipeline
                        .sha
                        .clone()
                        .or_else(|| pipeline.read_sha.clone())
                        .unwrap_or_default(),
                    git_ref: pipeline.git_ref.clone(),
                    created: pipeline.created,
                    url: Self::pipeline_url(&pipeline.project, id),
                })
                .collect()
        }))
    }

    fn start_ci<'a>(&'a self, change: &'a str) -> RunFuture<'a, StartResult> {
        boxed(match self.kind {
            ForgeKind::GitHub => Ok(StartResult::Unsupported),
            ForgeKind::GitLab => self.gitlab_start(change),
        })
    }

    fn base_durations<'a>(
        &'a self,
        project: &'a str,
        _branch: &'a str,
    ) -> RunFuture<'a, BTreeMap<String, u64>> {
        let state = self.state();
        boxed(Ok(state
            .durations
            .get(project)
            .cloned()
            .unwrap_or_default()))
    }

    fn settings<'a>(&'a self, project: &'a str) -> RunFuture<'a, RepoSettings> {
        let state = self.state();
        boxed(
            state
                .settings
                .get(project)
                .cloned()
                .ok_or_else(|| not_found(project)),
        )
    }

    fn requires_checks<'a>(&'a self, project: &'a str) -> RunFuture<'a, bool> {
        let required = self.state().requires_checks.get(project).copied();
        boxed(required.ok_or_else(|| not_found(project)))
    }

    fn update_branch<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        may_rebase: bool,
    ) -> RunFuture<'a, UpdateResult> {
        boxed(self.check("update_branch").and_then(|()| {
            let mut state = self.state();
            let scripted = state.updates.get_mut(change).and_then(VecDeque::pop_front);
            state
                .calls
                .push(format!("update {change} {head} rebase={may_rebase}"));
            let result = scripted.unwrap_or_else(|| {
                UpdateResult::Updated(format!("{}e", &head[..head.len().min(6)]))
            });
            let item = state
                .changes
                .get_mut(change)
                .ok_or_else(|| not_found(change))?;
            if let UpdateResult::Updated(new_head) = &result {
                item.head.clone_from(new_head);
                item.behind = false;
                if !matches!(item.mergeable, Mergeability::ReviewRequired(_)) {
                    item.mergeable = Mergeability::Clean;
                }
                if !state.diffs.contains_key(new_head)
                    && let Some(diff) = state.diffs.get(head).cloned()
                {
                    state.diffs.insert(new_head.clone(), diff);
                }
            }
            drop(state);
            Ok(result)
        }))
    }

    fn mark_ready<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()> {
        boxed(self.check("mark_ready").and_then(|()| {
            let mut state = self.state();
            state
                .changes
                .get_mut(change)
                .ok_or_else(|| not_found(change))?
                .draft = false;
            state.calls.push(format!("ready {change}"));
            drop(state);
            Ok(())
        }))
    }

    fn merge<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> RunFuture<'a, MergeResult> {
        boxed(self.do_merge(change, head, method, squash))
    }

    fn set_squash<'a>(&'a self, change: &'a str, on: bool) -> RunFuture<'a, ()> {
        if self.kind == ForgeKind::GitHub {
            return boxed(Ok(()));
        }
        boxed(self.check("set_squash").and_then(|()| {
            let mut state = self.state();
            let always = Self::policy(&state, change) == SquashPolicy::Always;
            let item = state
                .changes
                .get_mut(change)
                .ok_or_else(|| not_found(change))?;
            item.squash = Some(on);
            item.squash_on_merge = Some(on || always);
            state.calls.push(format!("squash {change} {on}"));
            drop(state);
            Ok(())
        }))
    }

    fn rebase<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        _wait: RebaseWait,
    ) -> RunFuture<'a, RebaseResult> {
        if self.kind == ForgeKind::GitHub {
            return boxed(Ok(RebaseResult::Unavailable));
        }
        boxed(self.check("rebase").and_then(|()| {
            let mut state = self.state();
            let scripted = state.rebases.get_mut(change).and_then(VecDeque::pop_front);
            let result = scripted.unwrap_or_else(|| {
                RebaseResult::Rebased(format!("{}r", &head[..head.len().min(6)]))
            });
            if !matches!(result, RebaseResult::Current(_)) {
                state.calls.push(format!("rebase {change} {head}"));
            }
            let item = state
                .changes
                .get_mut(change)
                .ok_or_else(|| not_found(change))?;
            if let RebaseResult::Rebased(new_head) = &result {
                item.head.clone_from(new_head);
                item.behind = false;
                if !matches!(item.mergeable, Mergeability::ReviewRequired(_)) {
                    item.mergeable = Mergeability::Clean;
                }
            }
            drop(state);
            Ok(result)
        }))
    }

    fn recheck_mergeability<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()> {
        if self.kind == ForgeKind::GitLab {
            self.log(format!("recheck {change}"));
        }
        boxed(Ok(()))
    }

    fn approvals_state<'a>(&'a self, change: &'a str) -> RunFuture<'a, Approvals> {
        let mut state = self.state();
        boxed(Ok(
            Self::next_scripted(state.approvals.get_mut(change)).unwrap_or_default()
        ))
    }

    fn approval_owed<'a>(&'a self, change: &'a str) -> RunFuture<'a, bool> {
        if let Err(failure) = self.check("approval_owed") {
            return boxed(Err(failure));
        }
        boxed(Ok(self.state().owed.get(change).copied().unwrap_or(false)))
    }

    fn approval_requirement<'a>(
        &'a self,
        target: ApprovalTarget<'a>,
    ) -> RunFuture<'a, Requirement> {
        boxed(self.requirement(target))
    }

    /// GitHub's admin merge as the binding makes it ([`lift::admin_merge`]),
    /// on the host `forge.test`; GitLab's lift as its binding makes it
    /// ([`binding::merge_lifting_approval`]), with
    /// [`FakeState::lift_env`]. Every call is logged as `lift <change>`.
    fn merge_lifting_approval<'a>(&'a self, request: LiftRequest<'a>) -> RunFuture<'a, LiftReport> {
        self.log(format!("lift {}", request.change));
        if self.kind == ForgeKind::GitLab {
            return Box::pin(async move {
                self.check("merge_lifting_approval")?;
                let env = self.state().lift_env.clone();
                let clock = FakeLiftClock(Arc::clone(&env.clock));
                let signalled = || env.signalled.load(Ordering::SeqCst);
                let run = LiftRun {
                    forge: self,
                    lift: self,
                    settings: request.settings,
                    pid: env.pid,
                    start: None,
                    holds: &env.holds,
                    clock: &clock,
                    signalled: &signalled,
                };
                Ok(binding::merge_lifting_approval(&run, &request).await)
            });
        }
        Box::pin(async move {
            self.check("merge_lifting_approval")?;
            let project = project_of(request.change).unwrap_or(request.change);
            let place = LiftPlace {
                host: "forge.test".to_owned(),
                project_id: self.project_id(project),
            };
            let env = self.state().lift_env.clone();
            let signalled = || env.signalled.load(Ordering::SeqCst);
            lift::admin_merge(self, &place, &request, &env.holds, None, &signalled).await
        })
    }

    /// As the adapters do: GitHub's lift leaves nothing to restore.
    fn recover_approvals<'a>(
        &'a self,
        change: &'a str,
        settings: &'a LiftSettings,
    ) -> RunFuture<'a, Recovery> {
        // A project with no lift facts was never lifted.
        let known = project_of(change)
            .is_some_and(|project| self.state().lift_projects.contains_key(project));
        if self.kind == ForgeKind::GitHub || !known {
            return boxed(Ok(Recovery::Clear(Vec::new())));
        }
        Box::pin(async move {
            let env = self.state().lift_env.clone();
            let run = LiftRun {
                forge: self,
                lift: self,
                settings,
                pid: env.pid,
                start: None,
                holds: &env.holds,
                clock: &FakeLiftClock(Arc::clone(&env.clock)),
                signalled: &|| false,
            };
            Ok(binding::recover(&run, change).await)
        })
    }

    fn source_clone<'a>(&'a self, change: &'a str) -> RunFuture<'a, SourceClone> {
        let state = self.state();
        if let Some(source) = state.sources.get(change) {
            return boxed(Ok(source.clone()));
        }
        boxed(
            state
                .changes
                .get(change)
                .and_then(|item| state.settings.get(&item.project))
                .map(|settings| SourceClone {
                    clone_url: settings.clone_url.clone(),
                    default_branch: settings.default_branch.clone(),
                })
                .ok_or_else(|| not_found(change)),
        )
    }

    fn enqueue<'a>(&'a self, change: &'a str, head: &'a str) -> RunFuture<'a, MergeResult> {
        self.log(format!("enqueue {change}"));
        boxed(self.do_merge(change, head, MergeMethod::Merge, None))
    }

    fn queued<'a>(&'a self, change: &'a str) -> RunFuture<'a, bool> {
        boxed(
            self.check("queued")
                .map(|()| self.state().queued.contains(change)),
        )
    }

    fn read_pause(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::ready(()))
    }

    fn close_change<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()> {
        boxed(self.check("close_change").and_then(|()| {
            let mut state = self.state();
            state
                .changes
                .get_mut(change)
                .ok_or_else(|| not_found(change))?
                .state = ChangeState::Closed;
            state.calls.push(format!("close-change {change}"));
            drop(state);
            self.answered("close_change")
        }))
    }

    fn branch<'a>(&'a self, project: &'a str, name: &'a str) -> RunFuture<'a, Option<Branch>> {
        boxed(self.check("branch").map(|()| {
            self.state()
                .branches
                .get(&format!("{project}:{name}"))
                .cloned()
        }))
    }

    fn open_changes<'a>(&'a self, project: &'a str, name: &'a str) -> RunFuture<'a, OpenChanges> {
        boxed(self.check("open_changes").map(|()| {
            let state = self.state();
            let open = |needs: &dyn Fn(&FakeChange) -> bool| {
                state
                    .changes
                    .iter()
                    .filter(|(_, item)| item.state == ChangeState::Open && needs(item))
                    .map(|(reference, _)| reference.clone())
                    .collect()
            };
            OpenChanges {
                from: open(&|item| {
                    item.source_project.as_deref() == Some(project) && item.branch == name
                }),
                onto: open(&|item| item.project == project && item.base == name),
                exists: (self.kind == ForgeKind::GitHub)
                    .then(|| state.branches.contains_key(&format!("{project}:{name}"))),
            }
        }))
    }

    /// As the adapters do: GitHub refuses a tip that moved, GitLab does not.
    fn delete_branch<'a>(
        &'a self,
        project: &'a str,
        name: &'a str,
        tip: &'a str,
    ) -> RunFuture<'a, ()> {
        boxed(self.check("delete_branch").and_then(|()| {
            let mut state = self.state();
            let key = format!("{project}:{name}");
            let found = state.branches.get(&key).ok_or_else(|| not_found(&key))?;
            if self.kind == ForgeKind::GitHub && found.head != tip {
                return Err(Failure::new(FailureKind::Rejected, "the ref moved"));
            }
            state.branches.remove(&key);
            state.calls.push(format!("delete-branch {project} {name}"));
            drop(state);
            self.answered("delete_branch")
        }))
    }

    fn commit_tags<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Vec<String>> {
        let state = self.state();
        boxed(Ok(state
            .tags
            .get(&format!("{project}@{sha}"))
            .cloned()
            .unwrap_or_default()))
    }

    fn commit_changes<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Vec<String>> {
        boxed(self.check("commit_changes").and_then(|()| {
            let state = self.state();
            let full = Self::full_id(&state, project, sha)?;
            Ok(state
                .commit_changes
                .get(&format!("{project}@{full}"))
                .cloned()
                .unwrap_or_default())
        }))
    }

    fn commit<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, Commit> {
        boxed(self.check("commit").and_then(|()| {
            let state = self.state();
            let id = Self::full_id(&state, project, sha)?;
            let parents = state.parents[&format!("{project}@{id}")].clone();
            drop(state);
            Ok(Commit { id, parents })
        }))
    }

    fn commits_between<'a>(
        &'a self,
        project: &'a str,
        from: &'a str,
        to: &'a str,
    ) -> RunFuture<'a, Vec<String>> {
        boxed(self.check("commits_between").map(|()| {
            let state = self.state();
            if let Some(history) = state.histories.get(&format!("{project}:{from}...{to}")) {
                return history.clone();
            }
            // None set: the commits with known parents, `to` back to `from`.
            let mut history: Vec<String> = Vec::new();
            let mut next = vec![to.to_owned()];
            while let Some(id) = next.pop() {
                if id != from
                    && !history.contains(&id)
                    && let Some(parents) = state.parents.get(&format!("{project}@{id}"))
                {
                    next.extend(parents.iter().cloned());
                    history.push(id);
                }
            }
            drop(state);
            history
        }))
    }

    fn current_user(&self) -> RunFuture<'_, Account> {
        boxed(self.check("current_user").and_then(|()| {
            self.state()
                .account
                .clone()
                .ok_or_else(|| Failure::new(FailureKind::Other, "GET /user named no account"))
        }))
    }

    fn access_level<'a>(
        &'a self,
        project: &'a str,
        account: &'a Account,
    ) -> RunFuture<'a, AccessTier> {
        boxed(self.check("access_level").and_then(|()| {
            let state = self.state();
            if state
                .login_holders
                .get(&account.login)
                .is_some_and(|id| *id != account.id)
            {
                return Err(Failure::new(FailureKind::Other, "another account's login"));
            }
            // The run's account posts the run's own records, so it writes
            // unless a test says otherwise.
            let unset = if account.login == run_account().login {
                AccessTier::Write
            } else {
                AccessTier::None
            };
            Ok(state
                .tiers
                .get(project)
                .and_then(|tiers| tiers.get(&account.login))
                .copied()
                .unwrap_or(unset))
        }))
    }

    fn issue_editors<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Vec<Account>> {
        boxed(self.check("issue_editors").and_then(|()| {
            let state = self.state();
            let item = state.issues.get(issue).ok_or_else(|| not_found(issue))?;
            if item.edits_unreadable {
                return Err(Failure::new(
                    FailureKind::Other,
                    "a page of the edit history is no list",
                ));
            }
            let mut editors: Vec<Account> = Vec::new();
            for edit in &item.edits {
                let editor = edit
                    .clone()
                    .ok_or_else(|| Failure::new(FailureKind::Other, "an edit names no editor"))?;
                if !editors.contains(&editor) {
                    editors.push(editor);
                }
            }
            drop(state);
            Ok(editors)
        }))
    }

    fn issue_text<'a>(&'a self, issue: &'a str) -> RunFuture<'a, IssueText> {
        boxed(self.check("issue_text").and_then(|()| {
            let item = self
                .state()
                .issues
                .get(issue)
                .cloned()
                .ok_or_else(|| not_found(issue))?;
            Ok(IssueText {
                body: item.body,
                author: item.author,
                editor: match item.edits.last().cloned() {
                    None => LastEditor::Never,
                    Some(None) => LastEditor::Unnamed,
                    Some(Some(editor)) => LastEditor::Account(editor),
                },
            })
        }))
    }

    /// The items of `destination` are its issues or epics, the highest number
    /// the newest.
    #[expect(
        clippy::significant_drop_tightening,
        reason = "the call holds the state for its whole read"
    )]
    fn list_audit_items<'a>(
        &'a self,
        destination: &'a str,
        title_prefix: &'a str,
        after: Option<&'a str>,
        rows: usize,
    ) -> RunFuture<'a, AuditPage> {
        if let Err(failure) = self.check("list_audit_items") {
            return boxed(Err(failure));
        }
        let mark = match self.kind {
            ForgeKind::GitHub => '#',
            ForgeKind::GitLab => '&',
        };
        let mut state = self.state();
        state.audit_pages.push(after.map(str::to_owned));
        let mut listed = state
            .issues
            .iter()
            .filter_map(|(reference, issue)| {
                let (place, number) = reference.rsplit_once(mark)?;
                (place == destination).then(|| (number.parse::<u64>().ok(), reference, issue))
            })
            .collect::<Vec<_>>();
        listed.sort_by_key(|(number, ..)| std::cmp::Reverse(*number));
        let start = after.map_or(0, |after| after.parse::<usize>().expect("a page"));
        let items = listed
            .iter()
            .skip(start)
            .take(rows)
            .filter(|(_, reference, issue)| {
                !state.listed_pulls.contains(*reference) && issue.title.starts_with(title_prefix)
            })
            .map(|(_, reference, issue)| AuditItem {
                reference: (*reference).clone(),
                title: issue.title.clone(),
                open: issue.open,
                url: format!("https://forge.test/{reference}"),
                body: issue.body.clone(),
                author: issue.author.clone(),
            })
            .collect();
        let end = start + rows;
        boxed(Ok(AuditPage {
            items,
            next: (listed.len() > end).then(|| end.to_string()),
        }))
    }

    /// An epic on GitLab, and its text redacted as the bindings do.
    fn create_audit_item<'a>(
        &'a self,
        destination: &'a str,
        title: &'a str,
        body: &'a str,
    ) -> RunFuture<'a, (String, String)> {
        boxed(self.check("create_audit_item").and_then(|()| {
            self.refuse_quick_action(body)?;
            let body = redact_issue_text_outbound(body)
                .map_err(|error| Failure::new(FailureKind::Rejected, error.to_string()))?;
            let mark = match self.kind {
                ForgeKind::GitHub => '#',
                ForgeKind::GitLab => '&',
            };
            let reference = format!("{destination}{mark}{}", self.new_number());
            self.add_issue(&reference, title, &body);
            self.state().calls.push(format!("create-item {reference}"));
            self.landed()?;
            let url = format!("https://forge.test/{reference}");
            Ok((reference, url))
        }))
    }

    #[expect(
        clippy::significant_drop_tightening,
        reason = "the call holds the state for its whole read"
    )]
    fn comment_writers<'a>(
        &'a self,
        item: &'a str,
        comment: &'a str,
    ) -> RunFuture<'a, (Account, Vec<Account>)> {
        boxed(self.check("comment_writers").and_then(|()| {
            let mut state = self.state();
            let editors = state
                .comment_edits
                .get(comment)
                .cloned()
                .unwrap_or_default();
            if self.kind == ForgeKind::GitLab && !editors.is_empty() {
                return Err(Failure::new(FailureKind::Other, "an edited note"));
            }
            Self::comments_of(&mut state, item)
                .and_then(|comments| comments.iter().find(|found| found.id == comment))
                .map(|found| {
                    let author = Account {
                        id: found.author.clone(),
                        login: found.author.clone(),
                    };
                    (author, editors)
                })
                .ok_or_else(|| not_found(comment))
        }))
    }

    fn destination_access<'a>(
        &'a self,
        destination: &'a str,
        account: &'a Account,
    ) -> RunFuture<'a, AccessTier> {
        match self.check("destination_access") {
            Ok(()) => self.access_level(destination, account),
            Err(failure) => boxed(Err(failure)),
        }
    }

    fn change_size<'a>(&'a self, change: &'a str) -> RunFuture<'a, Option<ChangeSize>> {
        let state = self.state();
        boxed(Ok(state.changes.get(change).and_then(|item| item.size)))
    }

    /// An issue's `resolution` is what the forge says it was closed as.
    fn issue_closure<'a>(&'a self, issue: &'a str) -> RunFuture<'a, IssueClosure> {
        boxed(self.check("issue_closure").and_then(|()| {
            self.state()
                .issues
                .get(issue)
                .map(|item| IssueClosure {
                    open: item.open,
                    closed_at: item.closed_at.filter(|_| !item.open),
                    closed_as: item
                        .resolution
                        .filter(|resolution| !item.open && *resolution != Resolution::Other),
                })
                .ok_or_else(|| not_found(issue))
        }))
    }

    fn repo_archived<'a>(&'a self, project: &'a str) -> RunFuture<'a, Option<bool>> {
        boxed(
            self.check("repo_archived")
                .map(|()| self.state().archived.get(project).copied()),
        )
    }

    /// GitHub's walk is the binding's own, through pages of 100; GitLab
    /// filters whatever the page limit. A SHA starts the walk at that commit
    /// of a listed branch.
    fn first_parent_commits<'a>(
        &'a self,
        project: &'a str,
        branch: &'a str,
        since: i64,
        until: i64,
        page_limit: usize,
    ) -> RunFuture<'a, Vec<BranchCommit>> {
        self.state()
            .first_parent_reads
            .push(format!("{project} {branch} {since} {until} {page_limit}"));
        boxed(self.check("first_parent_commits").and_then(|()| {
            let key = format!("{project}:{branch}");
            let state = self.state();
            let commits = state
                .branch_commits
                .get(&key)
                .cloned()
                .or_else(|| {
                    state
                        .branch_commits
                        .iter()
                        .filter(|(listed, _)| listed.split(':').next() == Some(project))
                        .find_map(|(_, commits)| {
                            let at = commits.iter().position(|commit| commit.sha == branch)?;
                            Some(commits[at..].to_vec())
                        })
                })
                .ok_or_else(|| not_found(&key))?;
            drop(state);
            if commits.is_empty() {
                return Ok(commits);
            }
            let mut walk = FirstParents::new(since, until);
            let pages = match self.kind {
                ForgeKind::GitHub => page_limit,
                ForgeKind::GitLab => usize::MAX,
            };
            for page in commits.chunks(100).take(pages) {
                if walk.page(page.to_vec()) {
                    return Ok(walk.into_commits());
                }
            }
            Err(Failure::new(
                FailureKind::Rejected,
                format!("{key} needs more pages of commits"),
            ))
        }))
    }

    fn read_commit<'a>(&'a self, project: &'a str, sha: &'a str) -> RunFuture<'a, CommitRead> {
        boxed(self.check("read_commit").and_then(|()| {
            let state = self.state();
            let head = state.branch_commits.get(&format!("{project}:{sha}"));
            let mut reached = state
                .branch_commits
                .iter()
                .filter(|(branch, _)| branch.split(':').next() == Some(project))
                .flat_map(|(_, commits)| commits);
            let commit = head
                .and_then(|commits| commits.first())
                .or_else(|| reached.find(|commit| commit.sha == sha))
                .cloned()
                .ok_or_else(|| not_found(sha))?;
            let key = format!("{project}@{}", commit.sha);
            Ok(CommitRead {
                commit,
                files: state.commit_files.get(&key).cloned().unwrap_or_default(),
                whole: !state.cut_files.contains(&key),
            })
        }))
    }
}

#[expect(
    clippy::significant_drop_tightening,
    reason = "each call holds the state for its whole read or write"
)]
impl ApprovalLift for FakeRunForge {
    fn project_key<'a>(&'a self, change: &'a str) -> RunFuture<'a, (String, u64)> {
        boxed(self.check("project_key").and_then(|()| {
            let mut state = self.state();
            let project = Self::lift_project(&mut state, change)?;
            Ok((project.host.clone(), project.id))
        }))
    }

    fn approval_settings<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<ApprovalSetting>> {
        self.lift_answer(self.check("approval_settings").and_then(|()| {
            let mut state = self.state();
            let project = Self::lift_project(&mut state, change)?;
            let mut settings = project.settings.clone();
            settings.extend(project.mr_rules.get(change).cloned().unwrap_or_default());
            Ok(settings)
        }))
    }

    /// As GitLab's: the rule's lookup (`rule_id`), the stop, then the write.
    fn write_approval<'a>(
        &'a self,
        change: &'a str,
        write: ApprovalWrite<'a>,
    ) -> RunFuture<'a, ()> {
        let ApprovalWrite {
            name,
            value,
            stopped,
        } = write;
        let ready = self.check("rule_id").and_then(|()| {
            if stopped() {
                return Err(Failure::new(FailureKind::Other, lift::INTERRUPTED));
            }
            self.check("write_approval")
        });
        self.lift_answer(ready.and_then(|()| {
            let mut state = self.state();
            let merged = state
                .changes
                .get(change)
                .is_some_and(|item| item.state == ChangeState::Merged);
            let project = Self::lift_project(&mut state, change)?;
            let own = project.mr_rules.entry(change.to_owned()).or_default();
            let setting = project
                .settings
                .iter_mut()
                .chain(own.iter_mut())
                .find(|setting| setting.name == name)
                .ok_or_else(|| not_found(name))?;
            if setting.mr_rule && merged {
                return Err(Failure::new(
                    FailureKind::Rejected,
                    "a merged MR's rules can't be changed",
                ));
            }
            value.clone_into(&mut setting.value);
            state.calls.push(format!("write approval {name} {value}"));
            Ok(())
        }))
    }

    fn auto_merging<'a>(&'a self, change: &'a str) -> RunFuture<'a, Vec<AutoMerge>> {
        boxed(self.check("auto_merging").and_then(|()| {
            let mut state = self.state();
            #[expect(
                clippy::needless_collect,
                reason = "the ids are taken before the state is read again"
            )]
            let iids: Vec<u64> = Self::lift_project(&mut state, change)?
                .auto_merge
                .keys()
                .copied()
                .collect();
            Ok(iids
                .into_iter()
                .filter_map(|iid| Self::auto_merge_view(&state, change, iid))
                .filter(|mr| {
                    mr.set
                        && mr.state == ChangeState::Open
                        && !change.ends_with(&format!("!{}", mr.iid))
                })
                .collect())
        }))
    }

    fn read_auto_merge<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, AutoMerge> {
        boxed(self.check("read_auto_merge").and_then(|()| {
            Self::auto_merge_view(&self.state(), change, iid)
                .ok_or_else(|| not_found(&format!("!{iid}")))
        }))
    }

    fn cancel_auto_merge<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, ()> {
        boxed(self.check("cancel_auto_merge").and_then(|()| {
            let mut state = self.state();
            let project = Self::lift_project(&mut state, change)?;
            let answer = project.cancel_answers.remove(&iid);
            let applied = answer.as_ref().is_none_or(|(applied, _)| *applied);
            if applied && let Some(mr) = project.auto_merge.get_mut(&iid) {
                mr.set = false;
            }
            if applied {
                state.calls.push(format!("cancel auto-merge !{iid}"));
            }
            answer.map_or(Ok(()), |(_, failure)| Err(failure))
        }))
    }

    fn set_auto_merge<'a>(&'a self, change: &'a str, paused: &'a AutoMerge) -> RunFuture<'a, ()> {
        boxed(self.check("set_auto_merge").and_then(|()| {
            let mut state = self.state();
            let project = Self::lift_project(&mut state, change)?;
            let mr = project
                .auto_merge
                .get_mut(&paused.iid)
                .ok_or_else(|| not_found(&format!("!{}", paused.iid)))?;
            mr.set = true;
            mr.strategy.clone_from(&paused.strategy);
            mr.squash = paused.squash;
            mr.should_remove_source_branch = paused.should_remove_source_branch;
            mr.force_remove_source_branch = paused.force_remove_source_branch;
            "run-bot".clone_into(&mut mr.merge_user);
            state.calls.push(format!(
                "set auto-merge !{} {} {} squash={} remove={} force={}",
                paused.iid,
                paused.head,
                paused.strategy,
                paused.squash,
                paused.should_remove_source_branch,
                paused.force_remove_source_branch
            ));
            Ok(())
        }))
    }

    fn save_title<'a>(&'a self, change: &'a str, iid: u64) -> RunFuture<'a, ()> {
        boxed(self.check("save_title").map(|()| {
            let mut state = self.state();
            let project = change
                .rsplit_once('!')
                .map_or(change, |(project, _)| project);
            let target = format!("{project}!{iid}");
            let owed = Self::live_owed(&state, &target);
            state.owed.insert(target, owed);
            state.calls.push(format!("save title !{iid}"));
        }))
    }

    fn merged_between<'a>(
        &'a self,
        change: &'a str,
        from: u64,
        to: u64,
    ) -> RunFuture<'a, Vec<u64>> {
        boxed(self.check("merged_between").and_then(|()| {
            let mut state = self.state();
            Ok(Self::lift_project(&mut state, change)?
                .merged_at
                .iter()
                .filter(|(_, at)| (from..=to).contains(*at))
                .map(|(iid, _)| *iid)
                .collect())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    fn named(login: &str) -> Account {
        Account {
            id: format!("id-{login}"),
            login: login.to_owned(),
        }
    }

    #[test]
    fn the_new_reads_answer_on_both_forges() {
        for (kind, change) in [(ForgeKind::GitHub, "o/r#5"), (ForgeKind::GitLab, "o/r!5")] {
            let fake = FakeRunForge::new(kind);
            assert_eq!(block_on(fake.current_user()).expect("user"), run_account());
            fake.state()
                .tiers
                .entry("o/r".to_owned())
                .or_default()
                .insert("ann".to_owned(), AccessTier::Maintain);
            assert_eq!(
                block_on(fake.access_level("o/r", &named("ann"))).expect("tier"),
                AccessTier::Maintain
            );
            assert_eq!(
                block_on(fake.access_level("o/r", &named("eve"))).expect("no member"),
                AccessTier::None
            );
            fake.add_issue("o/r#1", "T", "");
            assert_eq!(
                block_on(fake.read_issue("o/r#1")).expect("issue").author,
                Some(run_account())
            );
            assert_eq!(block_on(fake.issue_editors("o/r#1")).expect("unedited"), []);
            fake.state().issues.get_mut("o/r#1").expect("issue").edits =
                vec![Some(named("ann")), Some(named("bob")), Some(named("ann"))];
            assert_eq!(
                block_on(fake.issue_editors("o/r#1")).expect("editors"),
                [named("ann"), named("bob")]
            );
            fake.state()
                .issues
                .get_mut("o/r#1")
                .expect("issue")
                .edits
                .push(None);
            assert!(
                block_on(fake.issue_editors("o/r#1")).is_err(),
                "an unnamed editor"
            );
            fake.state()
                .issues
                .get_mut("o/r#1")
                .expect("issue")
                .edits
                .pop();
            fake.state()
                .issues
                .get_mut("o/r#1")
                .expect("issue")
                .edits_unreadable = true;
            assert!(
                block_on(fake.issue_editors("o/r#1")).is_err(),
                "an unreadable page"
            );
            fake.add_change(change, "b", "abc");
            assert_eq!(
                block_on(fake.read_change(change))
                    .expect("change")
                    .source_project
                    .as_deref(),
                Some("o/r")
            );
            assert_eq!(block_on(fake.change_size(change)).expect("no figure"), None);
            let size = ChangeSize {
                additions: 4,
                deletions: 2,
            };
            fake.state().changes.get_mut(change).expect("change").size = Some(size);
            fake.state()
                .changes
                .get_mut(change)
                .expect("change")
                .source_project = Some("fork/r".to_owned());
            assert_eq!(
                block_on(fake.change_size(change)).expect("size"),
                Some(size)
            );
            assert_eq!(
                block_on(fake.read_change(change))
                    .expect("change")
                    .source_project
                    .as_deref(),
                Some("fork/r")
            );
            fake.state()
                .changes
                .get_mut(change)
                .expect("change")
                .source_project = None;
            assert_eq!(
                block_on(fake.read_change(change))
                    .expect("change")
                    .source_project,
                None
            );
        }
    }

    #[test]
    fn a_failed_read_is_an_error_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let fake = FakeRunForge::new(kind);
            fake.add_issue("o/r#1", "T", "");
            for read in ["current_user", "access_level", "issue_editors"] {
                fake.state().failing.insert(read.to_owned());
            }
            assert!(block_on(fake.current_user()).is_err());
            let outage =
                block_on(fake.access_level("o/r", &named("ann"))).expect_err("a 502 is no tier");
            assert_eq!(outage.kind, FailureKind::Other);
            assert!(block_on(fake.issue_editors("o/r#1")).is_err());
        }
    }
}
