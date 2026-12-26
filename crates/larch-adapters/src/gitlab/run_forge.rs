//! The GitLab binding of `/implement-epic`'s `RunForge` (#9096).
//!
//! The epic is a group work item; its children are issues in the group's
//! projects. A child's status is its lifecycle (status widget, else labels)
//! through the GitLab issue-mutation owner; GitLab carries no title prefixes.
//! Merge requests merge by the project's own merge method, a stale head is
//! brought up through the rebase API only where history may be rewritten, and
//! CI is the head's newest pipeline (protocol 1) or the merge request's head
//! pipeline, merged-results ones included (protocol 2's gating CI).

use super::{
    GitLabClient, GitLabEpicForge, GitLabIssueCreateRequest, GitLabIssueMutationOwner,
    GitLabIssueUpdate, GitLabMergeOptions, GitLabMergeRequestCreate, GitLabPipelineStart,
    GitLabPoll, GitLabRebaseOutcome,
};
use crate::approval_lift::{Stops, lift_holder, process_start};
use crate::github::{LiveMutationRequest, settled_read, tried};
use larch_core::{
    ProcessCancellation,
    epic_forge::EpicForge,
    forge::{EpicChildRef, EpicRef},
    gitlab::{
        GitLabAccessLevel, GitLabBridge, GitLabCiStatus, GitLabCommit, GitLabCompare,
        GitLabDetailedMergeStatus, GitLabDiff, GitLabDownstreamPipeline, GitLabError,
        GitLabErrorKind, GitLabFailureClass, GitLabFailureReason, GitLabIssue, GitLabJob,
        GitLabLifecycle, GitLabLifecycleConfig, GitLabMergeMethod, GitLabMergeRequest,
        GitLabNamespacePath, GitLabPipeline, GitLabProjectPath, GitLabReference,
        GitLabSquashOption, GitLabState, GitLabStateEvent, GitLabStateEventInput, GitLabWorkItem,
        GitLabWorkItemState, GitLabWorkItemUpdate, branch_pipeline, classify_failure_reason,
        default_branch_candidates,
    },
    implement_epic::{
        approvals::{
            self, GitLabBranch, GitLabChange, MergeStatus, MrRule, PrState, ProjectRule,
            Protection, RuleKind, branch_matches,
        },
        blocks::parts::comment_number,
        ci::{
            ChangedFile, Check, CheckState, Conclusion, HeadPipeline, Optional, Producer,
            gating_state, gitlab_checkout_error, gitlab_default_reason, gitlab_default_retryable,
            gitlab_fetch_failed, head_pipeline, hold_created, landed_change, listed_retries,
            merge_commit_of, only_created_move, reconcile, unexplained,
        },
        ci_absence::{Evidence, Unshown},
        forge::{
            AccessTier, Account, ApprovalTarget, Approvals, AuditItem, AuditPage, Branch,
            BranchCommit, ChangeRequest, ChangeSize, ChangeState, Closer, Comment, Commit,
            CommitRead, DefaultCi, EpicView, Failure, FailureKind, ForgeKind, Gate, Issue,
            IssueClosure, IssueText, Kept, LastEditor, LiftReport, LiftRequest, MergeResult,
            Mergeability, OpenChanges, Parent, Pipeline, RebaseResult, RebaseWait, Recovery,
            RepoSettings, Requirement, Resolution, Review, ReviewKind, SourceClone, SquashPolicy,
            StartResult, UpdateResult, base64_content, cached_account,
        },
        identity::{TreeJudge, no_judge},
        landing::{Change, parse_patch},
        lift::{
            LiftSettings,
            binding::{self, LiftRun},
            live::{self, LiftWatch, LiveLift},
        },
        ops::ChildStatus,
        parse_utc,
        settings::MergeMethod,
        timeline::is_full_sha,
        utc_seconds,
    },
    redact_issue_text_outbound,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
    time::Duration,
};

/// The operator invoked `/implement-epic`, which approves the epic's plan.
const AUTHORIZATION: LiveMutationRequest<'static> = LiveMutationRequest {
    context_file: None,
    operator_mode: true,
    run_id: "",
    trusted_root: None,
    test_deny: false,
};

/// The GitLab run forge.
pub struct GitLabRunForge<'a> {
    client: &'a GitLabClient,
    lifecycle: GitLabLifecycleConfig,
    cancellation: &'a dyn ProcessCancellation,
    /// The run's account, read once.
    account: OnceLock<Account>,
    /// The wait between two tries of an approval read.
    read_poll: Duration,
    /// Where an approval read looks for a live lift (#9198, rule 14).
    lift_watch: Option<LiftWatch>,
    /// Compares two heads on complete trees.
    trees: TreeJudge,
}

fn failure(error: &GitLabError) -> Failure {
    let kind = match error.kind() {
        GitLabErrorKind::Credential
        | GitLabErrorKind::InsufficientScope
        | GitLabErrorKind::NoPermission => FailureKind::Denied,
        GitLabErrorKind::NotFoundOrNoAccess => FailureKind::NotFound,
        GitLabErrorKind::Conflict | GitLabErrorKind::HeadMismatch => FailureKind::Conflict,
        GitLabErrorKind::DeadlineExceeded => FailureKind::Timeout,
        GitLabErrorKind::Rejected
        | GitLabErrorKind::NotMergeable
        | GitLabErrorKind::MergeFailed
        | GitLabErrorKind::InvalidInput => FailureKind::Rejected,
        _ => FailureKind::Other,
    };
    Failure::new(kind, error.to_string())
}

/// A job trace GitLab refuses to give: not found (erased or missing) or
/// forbidden. Any other failed read is asked again.
const fn trace_refused(error: &GitLabError) -> bool {
    matches!(
        error.kind(),
        GitLabErrorKind::NotFoundOrNoAccess | GitLabErrorKind::NoPermission
    )
}

fn other(detail: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Rejected, detail.to_string())
}

fn issue_parts(reference: &str) -> Result<(GitLabProjectPath, u64), Failure> {
    match GitLabReference::parse(reference) {
        Ok(
            GitLabReference::Issue { project, iid }
            | GitLabReference::MergeRequest { project, iid },
        ) => Ok((project, iid)),
        _ => Err(other(format!(
            "`{reference}` is no GitLab issue or merge request"
        ))),
    }
}

fn epic_parts(reference: &str) -> Result<(GitLabNamespacePath, u64), Failure> {
    match GitLabReference::parse(reference) {
        Ok(GitLabReference::Epic { group, iid }) => Ok((group, iid)),
        _ => Err(other(format!("`{reference}` is no GitLab epic"))),
    }
}

fn project(text: &str) -> Result<GitLabProjectPath, Failure> {
    GitLabProjectPath::parse(text).map_err(other)
}

fn namespace(project: &GitLabProjectPath) -> Result<GitLabNamespacePath, Failure> {
    GitLabNamespacePath::parse(project.as_str()).map_err(other)
}

/// A child's status from its lifecycle.
#[must_use]
pub const fn lifecycle_status(lifecycle: GitLabLifecycle) -> Option<ChildStatus> {
    match lifecycle {
        GitLabLifecycle::Open => Some(ChildStatus::ToDo),
        GitLabLifecycle::Implementing => Some(ChildStatus::InProgress),
        GitLabLifecycle::Done => None,
    }
}

/// What a GitLab issue came to, from its work item: with the status widget,
/// Done is completed, Won't do not planned, Duplicate a duplicate, and any
/// other status other; without it, the Done lifecycle label is completed and
/// the In progress one other. A closed issue with no status or label is
/// completed; an open one counts only a Done status or label.
#[must_use]
pub fn work_item_resolution(
    item: &GitLabWorkItem,
    lifecycle: &GitLabLifecycleConfig,
    open: bool,
) -> Option<Resolution> {
    let read = if item.has_status_widget {
        let name = item.status.as_ref().map_or_else(String::new, |status| {
            status.name.trim().replace('\u{2019}', "'")
        });
        if name.is_empty() {
            None
        } else if name.eq_ignore_ascii_case(lifecycle.status(GitLabLifecycle::Done)) {
            Some(Resolution::Completed)
        } else if name.eq_ignore_ascii_case("won't do") {
            Some(Resolution::NotPlanned)
        } else if name.eq_ignore_ascii_case("duplicate") {
            Some(Resolution::Duplicate)
        } else {
            Some(Resolution::Other)
        }
    } else {
        match lifecycle.lifecycle_of(item) {
            Ok(GitLabLifecycle::Done) => Some(Resolution::Completed),
            Ok(GitLabLifecycle::Open) => None,
            Ok(GitLabLifecycle::Implementing) | Err(_) => Some(Resolution::Other),
        }
    };
    if open {
        read.filter(|resolution| *resolution == Resolution::Completed)
    } else {
        Some(read.unwrap_or(Resolution::Completed))
    }
}

/// Whether a GitLab issue is open, and how it was closed, from its work item.
/// Only the status widget says how, by GitLab's own status names, whatever
/// this checkout calls its Done status: an item without one, or with no status
/// in it, was closed as nothing GitLab names.
///
/// # Errors
/// An item in a state that is neither open nor closed.
pub fn work_item_closure(item: &GitLabWorkItem) -> Result<IssueClosure, Failure> {
    let open = match &item.state {
        GitLabWorkItemState::Open => true,
        GitLabWorkItemState::Closed => false,
        GitLabWorkItemState::Other(state) => {
            return Err(Failure::new(
                FailureKind::Rejected,
                format!("a GitLab work item is in the unknown state {state:?}"),
            ));
        }
    };
    let status = item
        .status
        .as_ref()
        .filter(|_| !open && item.has_status_widget)
        .map(|status| {
            status
                .name
                .trim()
                .replace('\u{2019}', "'")
                .to_ascii_lowercase()
        });
    Ok(IssueClosure {
        open,
        closed_at: item
            .closed_at
            .as_deref()
            .filter(|_| !open)
            .and_then(parse_utc),
        closed_as: match status.as_deref() {
            Some("done") => Some(Resolution::Completed),
            Some("won't do") => Some(Resolution::NotPlanned),
            Some("duplicate") => Some(Resolution::Duplicate),
            _ => None,
        },
    })
}

/// The username of the last close's actor, from state events oldest first.
#[must_use]
pub fn closer_username(events: &[GitLabStateEvent]) -> Option<String> {
    events
        .iter()
        .rev()
        .find(|event| event.closer().is_some())
        .and_then(|event| event.user.as_ref())
        .map(|user| user.username.clone())
        .filter(|username| !username.is_empty())
}

/// An account from a GitLab user.
#[must_use]
pub fn account(user: &larch_core::gitlab::GitLabUser) -> Account {
    Account {
        id: user.id.to_string(),
        login: user.username.clone(),
    }
}

/// The tier of a member's access level: Owner is `Admin`, Maintainer
/// `Maintain`, Developer `Write`, Guest to below Developer `Read`, and
/// Minimal access `None`.
#[must_use]
pub const fn access_tier(level: GitLabAccessLevel) -> AccessTier {
    match level.0 {
        50.. => AccessTier::Admin,
        40..50 => AccessTier::Maintain,
        30..40 => AccessTier::Write,
        10..30 => AccessTier::Read,
        _ => AccessTier::None,
    }
}

/// The account of a raw user, from REST (a numeric id) or GraphQL (a global
/// id); `None` when GitLab names no one.
fn raw_account(user: &Value) -> Option<Account> {
    let id = user.get("id")?;
    let id = id.as_u64().or_else(|| {
        id.as_str()?
            .strip_prefix("gid://gitlab/User/")?
            .parse()
            .ok()
    })?;
    let login = user.get("username")?.as_str()?;
    (!login.is_empty()).then(|| Account {
        id: id.to_string(),
        login: login.to_owned(),
    })
}

/// The distinct authors of the system notes that changed the description of
/// an issue or an epic, in note order (oldest first), each once. A note that
/// carries a description version changed it, whatever its text: ticking a
/// task box writes another text.
///
/// # Errors
/// A description change whose author GitLab does not name: the caller could
/// never show that editor to be trusted.
pub fn description_editors(notes: &[Value]) -> Result<Vec<Account>, Failure> {
    let mut editors: Vec<Account> = Vec::new();
    for note in notes {
        let system = note.get("system").and_then(Value::as_bool) == Some(true);
        let body = note.get("body").and_then(Value::as_str).unwrap_or("");
        let version = note
            .pointer("/systemNoteMetadata/descriptionVersion")
            .is_some_and(|version| !version.is_null());
        if !system || !(version || body.contains("changed the description")) {
            continue;
        }
        let editor = note.get("author").and_then(raw_account).ok_or_else(|| {
            Failure::new(FailureKind::Other, "a description change names no author")
        })?;
        if !editors.contains(&editor) {
            editors.push(editor);
        }
    }
    Ok(editors)
}

/// One epic of `group` as an audit item; `None` for a row with no iid or of
/// another group.
fn audit_item(group: &GitLabNamespacePath, row: &Value) -> Option<AuditItem> {
    let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    let reference = format!("{}&{}", group.as_str(), text("iid")?);
    if !text("reference")?.eq_ignore_ascii_case(&reference) {
        return None;
    }
    Some(AuditItem {
        reference,
        title: text("title")?,
        open: text("state")? == "OPEN",
        url: text("webUrl").unwrap_or_default(),
        body: row
            .get("widgets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|widget| widget.get("description")?.as_str())
            .unwrap_or_default()
            .to_owned(),
        author: row.get("author").and_then(raw_account),
    })
}

/// Map a merge request's detailed status. A blocking status's printed
/// reason is the one protocol 1 prints.
#[must_use]
pub fn mergeability(status: &GitLabDetailedMergeStatus) -> Mergeability {
    use GitLabDetailedMergeStatus as S;
    match status {
        S::Mergeable | S::DraftStatus => Mergeability::Clean,
        S::NeedRebase => Mergeability::Behind,
        S::Conflict => Mergeability::Conflict,
        S::Checking
        | S::Unchecked
        | S::Preparing
        | S::ApprovalsSyncing
        | S::CiMustPass
        | S::CiStillRunning => Mergeability::Pending,
        other => Mergeability::ReviewRequired(Review::new(
            review_kind(other),
            format!("{other:?}").to_ascii_lowercase(),
        )),
    }
}

/// A merge request's detailed status as the approval requirement reads it:
/// `None` while GitLab is still working it out. `not_approved` and the
/// statuses whose gate is read on its own (a draft, threads, requested
/// changes, CI) are clear here, though each then has the checks it hides
/// read by [`checked_merge_status`]; every other status names another
/// gate.
#[must_use]
pub fn approval_merge_status(status: &GitLabDetailedMergeStatus) -> Option<MergeStatus> {
    use GitLabDetailedMergeStatus as S;
    match status {
        S::Checking | S::Unchecked | S::Preparing | S::ApprovalsSyncing => None,
        S::Conflict => Some(MergeStatus::Conflict),
        S::NeedRebase => Some(MergeStatus::Behind),
        S::Mergeable
        | S::NotApproved
        | S::DraftStatus
        | S::DiscussionsNotResolved
        | S::RequestedChanges
        | S::CiMustPass
        | S::CiStillRunning => Some(MergeStatus::Clear),
        other => Some(MergeStatus::Other(other.as_wire().to_owned())),
    }
}

/// Mergeability checks whose gates the approval requirement reads on its
/// own, as GraphQL names them.
const OWN_CHECKS: [&str; 5] = [
    "NOT_APPROVED",
    "DRAFT_STATUS",
    "DISCUSSIONS_NOT_RESOLVED",
    "REQUESTED_CHANGES",
    "CI_MUST_PASS",
];

/// An MR's merge status from every mergeability check GitLab ran
/// (identifier and status, in GitLab's order), for an MR whose REST status
/// names a gate read on its own (`not_approved`, a draft, threads,
/// requested changes, CI): that names only the first failing check, and
/// GitLab runs the conflict and rebase checks after those. The first
/// failed check not read on its own names the status: `CONFLICT` is a
/// conflict, `NEED_REBASE` behind, any other is another gate, written as
/// REST writes it. A check read on its own is skipped while still
/// `CHECKING` too, so a running pipeline stays its own reason.
///
/// # Errors
/// A check not read on its own still being worked out (`CHECKING`).
pub fn checked_merge_status(checks: &[(String, String)]) -> Result<MergeStatus, Failure> {
    if checks.iter().any(|(identifier, status)| {
        status == "CHECKING" && !OWN_CHECKS.contains(&identifier.as_str())
    }) {
        return Err(other("a mergeability check is still being worked out"));
    }
    let failed = checks.iter().find(|(identifier, status)| {
        !matches!(status.as_str(), "SUCCESS" | "INACTIVE" | "WARNING")
            && !OWN_CHECKS.contains(&identifier.as_str())
    });
    Ok(match failed.map(|(identifier, _)| identifier.as_str()) {
        None => MergeStatus::Clear,
        Some("CONFLICT") => MergeStatus::Conflict,
        Some("NEED_REBASE") => MergeStatus::Behind,
        Some(identifier) => MergeStatus::Other(identifier.to_ascii_lowercase()),
    })
}

/// What review a blocking status owes: only `not_approved` is an approval.
#[must_use]
pub const fn review_kind(status: &GitLabDetailedMergeStatus) -> ReviewKind {
    use GitLabDetailedMergeStatus as S;
    match status {
        S::NotApproved => ReviewKind::Approval,
        S::DiscussionsNotResolved => ReviewKind::Thread,
        S::RequestedChanges => ReviewKind::Changes,
        _ => ReviewKind::Other,
    }
}

/// A project's squash policy; GitLab's default is `default_off`.
#[must_use]
pub const fn squash_policy(option: Option<&GitLabSquashOption>) -> SquashPolicy {
    match option {
        Some(GitLabSquashOption::Always) => SquashPolicy::Always,
        Some(GitLabSquashOption::DefaultOn) => SquashPolicy::DefaultOn,
        Some(GitLabSquashOption::Never) => SquashPolicy::Never,
        _ => SquashPolicy::DefaultOff,
    }
}

/// An approvals answer; a missing endpoint (a paid feature) leaves both
/// unknown, so the merge status alone decides.
#[must_use]
pub fn approvals(answer: Result<&larch_core::gitlab::GitLabApprovals, &GitLabError>) -> Approvals {
    answer.map_or_else(
        |_| Approvals::default(),
        |approvals| Approvals {
            left: Some(approvals.approvals_left),
            approved: approvals.approved,
        },
    )
}

/// Follows a rebase asked for at `head` while the merge request's error was
/// `before_error`.
#[derive(Clone, Debug)]
pub struct RebaseWatch {
    head: String,
    before_error: Option<String>,
    /// A poll showed no error, so any error after it is new.
    cleared: bool,
    /// A poll showed the rebase in progress.
    ran: bool,
}

impl RebaseWatch {
    #[must_use]
    pub fn new(head: &str, before_error: Option<&str>) -> Self {
        Self {
            head: head.to_owned(),
            before_error: before_error
                .filter(|error| !error.is_empty())
                .map(str::to_owned),
            cleared: false,
            ran: false,
        }
    }

    fn error(request: &GitLabMergeRequest) -> Option<&str> {
        request
            .merge_error
            .as_deref()
            .filter(|error| !error.is_empty())
    }

    /// Read one poll: `None` waits on.
    pub fn poll(&mut self, request: &GitLabMergeRequest) -> Option<RebaseResult> {
        if request.rebase_in_progress == Some(true) {
            self.ran = true;
            return None;
        }
        if let Some(head) = request.sha.as_deref().filter(|head| *head != self.head) {
            return Some(RebaseResult::Rebased(head.to_owned()));
        }
        match Self::error(request) {
            None => {
                self.cleared = true;
                None
            }
            Some(error) if self.cleared || Some(error) != self.before_error.as_deref() => {
                Some(RebaseResult::Failed(error.to_owned()))
            }
            Some(_) => None,
        }
    }

    /// The result at the limit, from the last read.
    #[must_use]
    pub fn at_limit(&self, request: &GitLabMergeRequest) -> RebaseResult {
        if request.rebase_in_progress == Some(true) {
            return RebaseResult::Timeout("still being rebased".to_owned());
        }
        if let Some(error) = Self::error(request) {
            return RebaseResult::Failed(error.to_owned());
        }
        RebaseResult::Timeout(
            if self.ran {
                "ran, and its head is unchanged"
            } else {
                "not started"
            }
            .to_owned(),
        )
    }
}

/// Where a job or bridge of this status stands.
const fn ci_state(status: &GitLabCiStatus, allow_failure: bool) -> CheckState {
    match status {
        GitLabCiStatus::Success => CheckState::Done(Conclusion::Success),
        GitLabCiStatus::Skipped => CheckState::Done(Conclusion::Skipped),
        GitLabCiStatus::Failed if allow_failure => CheckState::Done(Conclusion::Neutral),
        GitLabCiStatus::Failed => CheckState::Done(Conclusion::Failure),
        GitLabCiStatus::Canceled => CheckState::Done(Conclusion::Cancelled),
        GitLabCiStatus::Manual => CheckState::WaitingApproval,
        GitLabCiStatus::Running | GitLabCiStatus::Canceling => CheckState::Running,
        _ => CheckState::Pending,
    }
}

/// Map one CI job to a check.
#[must_use]
pub fn job_check(job: &GitLabJob, fetch_failed: bool, origin: &str, project: &str) -> Check {
    let state = ci_state(&job.status, job.allow_failure);
    let failed = matches!(state, CheckState::Done(Conclusion::Failure));
    let infra = if !failed {
        None
    } else if classify_failure_reason(job.failure_reason.as_ref())
        == GitLabFailureClass::Infrastructure
    {
        job.failure_reason
            .as_ref()
            .map(|reason| format!("{reason:?}").to_ascii_lowercase())
    } else if fetch_failed {
        Some("source-fetch".to_owned())
    } else {
        None
    };
    Check {
        job: job.id.to_string(),
        workflow: job.stage.clone().unwrap_or_default(),
        name: job.name.clone(),
        state,
        required: !job.allow_failure,
        started: job.started_at.as_deref().and_then(parse_utc),
        completed: job.finished_at.as_deref().and_then(parse_utc),
        url: job
            .web_url
            .clone()
            .unwrap_or_else(|| format!("{origin}/{project}/-/jobs/{}", job.id)),
        infra,
        cause: None,
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

/// A failed job's `infra` on the default branch (protocol 2's `post-merge`,
/// rule 3): its failure reason as [`gitlab_default_reason`] reads it, set
/// only when [`gitlab_default_retryable`] lets it be retried. `trace` is
/// `None` when GitLab would not give it.
#[must_use]
pub fn default_job_infra(job: &GitLabJob, trace: Option<&str>) -> Option<String> {
    let reason = job
        .failure_reason
        .as_ref()
        .map_or("", GitLabFailureReason::as_wire);
    gitlab_default_retryable(reason, trace).then(|| gitlab_default_reason(reason, trace).to_owned())
}

/// A failed job's failure reason on the default branch, as
/// [`gitlab_default_reason`] reads it, whether or not it may be retried;
/// `None` when GitLab gives none.
#[must_use]
pub fn default_job_reason(job: &GitLabJob, trace: Option<&str>) -> Option<String> {
    job.failure_reason
        .as_ref()
        .map(|reason| gitlab_default_reason(reason.as_wire(), trace).to_owned())
}

/// A commit's id and parents; one with no id or no list of parents fails.
fn commit_view(id: String, parents: Option<Vec<String>>) -> Result<Commit, Failure> {
    if id.is_empty() {
        return Err(Failure::new(
            FailureKind::Other,
            "the GitLab commit has no id",
        ));
    }
    let Some(parents) = parents else {
        return Err(Failure::new(
            FailureKind::Other,
            format!("GitLab commit {id} has no list of parents"),
        ));
    };
    Ok(Commit { id, parents })
}

/// A commit as read: one with no id, no list of parents (which would read as
/// a root) or no committer time fails.
fn branch_commit(commit: GitLabCommit) -> Result<BranchCommit, Failure> {
    let Commit { id, parents } = commit_view(commit.id, commit.parent_ids)?;
    let Some(time) = commit.committed_date.as_deref().and_then(parse_utc) else {
        return Err(Failure::new(
            FailureKind::Other,
            format!("GitLab commit {id} has no committer time"),
        ));
    };
    Ok(BranchCommit {
        sha: id,
        time,
        parents,
        message: commit.message.unwrap_or_default(),
    })
}

/// One file diff as a changed file (protocol 2's `post-merge`, rule 6): no
/// patch when GitLab sent none for a file too large or collapsed.
#[must_use]
pub fn changed_file(diff: GitLabDiff) -> ChangedFile {
    ChangedFile {
        patch: (!diff.too_large && !diff.collapsed).then_some(diff.diff),
        path: diff.new_path,
        old_mode: diff.a_mode,
        new_mode: diff.b_mode,
        renamed: diff.renamed_file,
    }
}

/// A bridge as a check (protocol 2's `post-merge`, rule 3), its state
/// mapped as a job's: one still pending or running is waited for, one on
/// its manual button waits for approval, and a failed one not allowed to
/// fail is a failure never retried, its reason in `cause`.
#[must_use]
pub fn bridge_check(bridge: &GitLabBridge, origin: &str, project: &str) -> Check {
    let state = ci_state(&bridge.status, bridge.allow_failure);
    let failed = state == CheckState::Done(Conclusion::Failure);
    Check {
        job: bridge.id.to_string(),
        workflow: bridge.stage.clone().unwrap_or_default(),
        name: bridge.name.clone(),
        state,
        required: !bridge.allow_failure,
        started: None,
        completed: None,
        url: bridge
            .web_url
            .clone()
            .unwrap_or_else(|| format!("{origin}/{project}/-/jobs/{}", bridge.id)),
        infra: None,
        cause: failed
            .then_some(bridge.failure_reason.as_ref())
            .flatten()
            .map(|reason| reason.as_wire().to_owned()),
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

/// A pipeline's own state as a check, for a verdict its visible checks do
/// not explain ([`reconcile`]). It is no job: a failed one has no `infra`,
/// so it is never retried.
#[must_use]
pub fn pipeline_check(pipeline: &GitLabPipeline, url: &str) -> Check {
    Check {
        job: pipeline.id.to_string(),
        workflow: String::new(),
        name: format!("pipeline-{}", pipeline.id),
        state: ci_state(&pipeline.status, false),
        required: true,
        started: None,
        completed: None,
        url: url.to_owned(),
        infra: None,
        cause: None,
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

const fn moving(state: CheckState) -> bool {
    matches!(state, CheckState::Pending | CheckState::Running)
}

/// A downstream pipeline in a note: its page, else its id and project.
fn downstream_name(child: &GitLabDownstreamPipeline) -> String {
    child.web_url.clone().unwrap_or_else(|| {
        let project = child
            .project_id
            .map_or_else(|| "unnamed".to_owned(), |id| id.to_string());
        format!("{} of project {project}", child.id)
    })
}

/// The note on a bridge that succeeded without its downstream pipeline
/// having done so: nothing waits for that pipeline, so it changes no verdict.
fn independent_note(bridge: &GitLabBridge) -> Option<String> {
    let child = match &bridge.downstream_pipeline {
        Some(child)
            if matches!(
                child.status,
                Some(GitLabCiStatus::Success | GitLabCiStatus::Skipped)
            ) =>
        {
            return None;
        }
        Some(child) => format!(
            "its downstream pipeline {} {}",
            downstream_name(child),
            child.status.as_ref().map_or_else(
                || "has no status GitLab gives".to_owned(),
                |status| format!("is {}", status.as_wire())
            )
        ),
        None => "GitLab names no downstream pipeline".to_owned(),
    };
    Some(format!(
        "bridge {} ({}) already succeeded and {child}: the verdict leaves that pipeline out",
        bridge.name, bridge.id
    ))
}

/// The note on a running bridge whose downstream pipeline has no status GitLab
/// gives: what the bridge waits for cannot be told.
fn statusless_note(bridge: &GitLabBridge) -> Option<String> {
    let child = bridge.downstream_pipeline.as_ref()?;
    let running = ci_state(&bridge.status, bridge.allow_failure) == CheckState::Running;
    (running && child.status.is_none()).then(|| {
        format!(
            "what bridge {} ({}) waits for could not be read, so it counts as running: \
             GitLab gives no status for pipeline {}",
            bridge.name,
            bridge.id,
            downstream_name(child)
        )
    })
}

/// An end without success, and its page when GitLab names it.
type FailedEnd = (Conclusion, Option<String>);

/// Where the pipelines a running bridge waits for stand.
enum Below {
    /// Work that can move, or a result a bridge has yet to take.
    Runs,
    /// Nothing but a person's button holds them, beside this required failure
    /// when there is one.
    Held(Option<FailedEnd>),
    /// One ended without success.
    Failed(FailedEnd),
}

/// A merge request's head pipeline judged against a head.
enum HeadRead {
    /// The merge request was read with no head.
    NoHead,
    /// The merge request, at that head, has none.
    Absent,
    /// It is another commit's, or whose it is cannot be told.
    Unresolved,
    /// It is the head's, and runs in this project.
    Known(GitLabProjectPath, Box<GitLabPipeline>),
}

impl<'a> GitLabRunForge<'a> {
    #[must_use]
    pub const fn new(
        client: &'a GitLabClient,
        lifecycle: GitLabLifecycleConfig,
        cancellation: &'a dyn ProcessCancellation,
    ) -> Self {
        Self {
            client,
            lifecycle,
            cancellation,
            account: OnceLock::new(),
            read_poll: Duration::from_secs(approvals::POLL_SECONDS),
            trees: no_judge,
            lift_watch: None,
        }
    }

    /// Make every approval read of a project take a live or left lift in
    /// `watch`'s state directory into account (#9198, rule 14).
    #[must_use]
    pub fn with_lift_watch(mut self, watch: LiftWatch) -> Self {
        self.lift_watch = Some(watch);
        self
    }

    /// The same forge, comparing heads on complete trees with `trees`.
    #[must_use]
    pub fn with_trees(mut self, trees: TreeJudge) -> Self {
        self.trees = trees;
        self
    }

    fn owner(&self) -> GitLabIssueMutationOwner<'a> {
        GitLabIssueMutationOwner::new(self.client, self.lifecycle.clone())
    }

    fn origin(&self) -> String {
        self.client.origin.as_str().trim_end_matches('/').to_owned()
    }

    async fn trusted(&self, project: &GitLabProjectPath, user: u64) -> bool {
        self.client
            .member(project, user, self.cancellation)
            .await
            .ok()
            .flatten()
            .is_some_and(|member| member.access_level >= GitLabAccessLevel::DEVELOPER)
    }

    async fn read_issue(&self, reference: &str) -> Result<Issue, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let item = self
            .client
            .issue(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let open = item.state != GitLabState::Closed;
        let status = if open {
            let lifecycle = self
                .owner()
                .read_lifecycle(&namespace(&project)?, iid, self.cancellation)
                .await;
            lifecycle.ok().and_then(lifecycle_status)
        } else {
            None
        };
        // An open issue To do or In progress came to nothing yet; any other
        // is read for how it ended. A failed read describes nothing.
        let resolution = if open && status.is_some() {
            None
        } else {
            self.client
                .work_item(&namespace(&project)?, iid, self.cancellation)
                .await
                .ok()
                .and_then(|item| work_item_resolution(&item, &self.lifecycle, open))
        };
        Ok(Issue {
            reference: reference.to_owned(),
            title: item.title,
            body: item.description.unwrap_or_default(),
            open,
            status,
            labels: item.labels,
            url: item.web_url,
            author: item.author.as_ref().map(account),
            resolution,
        })
    }

    async fn reopen_or_close(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        open: bool,
    ) -> Result<(), Failure> {
        let current = self
            .client
            .issue(project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if (current.state != GitLabState::Closed) == open {
            return Ok(());
        }
        let update = GitLabIssueUpdate {
            title: None,
            description: None,
            add_labels: Vec::new(),
            remove_labels: Vec::new(),
            state_event: Some(if open {
                GitLabStateEventInput::Reopen
            } else {
                GitLabStateEventInput::Close
            }),
        };
        self.client
            .update_issue(project, iid, &update, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn status(&self, reference: &str, status: ChildStatus) -> Result<(), Failure> {
        let (project, iid) = issue_parts(reference)?;
        let open = !status.is_closed();
        if open {
            self.reopen_or_close(&project, iid, true).await?;
        }
        let target = match status {
            ChildStatus::ToDo | ChildStatus::NotPlanned => GitLabLifecycle::Open,
            ChildStatus::InProgress => GitLabLifecycle::Implementing,
            ChildStatus::Done => GitLabLifecycle::Done,
        };
        let snapshot = self
            .owner()
            .read_snapshot(&namespace(&project)?, iid, self.cancellation)
            .await
            .map_err(other)?;
        self.owner()
            .set_lifecycle(self.cancellation, &AUTHORIZATION, &snapshot, target)
            .await
            .map_err(other)?;
        if !open {
            self.reopen_or_close(&project, iid, false).await?;
        }
        Ok(())
    }

    async fn change(&self, reference: &str) -> Result<ChangeRequest, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let request = self
            .client
            .merge_request(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        self.change_of(reference, &project, &request)
            .await
            .map_err(Failure::of_related)
    }

    /// The merge request `request`, with what other reads tell of it.
    async fn change_of(
        &self,
        reference: &str,
        project: &GitLabProjectPath,
        request: &GitLabMergeRequest,
    ) -> Result<ChangeRequest, Failure> {
        let mut view = change_view(reference, request);
        if let Mergeability::ReviewRequired(review) = &mut view.mergeable
            && review.kind == ReviewKind::Approval
        {
            // Only a 404 (no approvals endpoint) leaves the status alone to decide.
            review.approvals_left = self.approvals_state(reference).await?.left;
        }
        view.source_project = self.source_project(project, request).await;
        if view.state == ChangeState::Merged {
            view.merge_commit = self.landed_revision(project, request).await;
        }
        if view.state == ChangeState::Open {
            view.behind = self.behind(project, request).await?;
            // Only a merge-commit project merges a head that lacks the target's
            // tip untested; larch reads no merged-results setting, so it treats
            // every merge-commit project as having none.
            view.stale_base = view.behind
                && self
                    .client
                    .project(project, self.cancellation)
                    .await
                    .map_err(|error| failure(&error))?
                    .merge_method
                    == GitLabMergeMethod::Merge;
            view.mergeable =
                larch_core::implement_epic::forge::with_stale_base(view.mergeable, view.behind);
        }
        Ok(view)
    }

    /// Whether an open merge request's head lacks its target's tip. Its diff
    /// refs answer only for the head they name; without them GitLab is asked
    /// for the merge base. A head GitLab doesn't give holds nothing.
    async fn behind(
        &self,
        project: &GitLabProjectPath,
        request: &GitLabMergeRequest,
    ) -> Result<bool, Failure> {
        let Some(head) = request.sha.as_deref() else {
            return Ok(true);
        };
        let tip = self
            .client
            .branch(project, &request.target_branch, self.cancellation)
            .await
            .map_err(|error| {
                let failure = failure(&error);
                let target = &request.target_branch;
                Failure::new(failure.kind, format!("target {target}: {}", failure.detail))
            })?
            .commit
            .id;
        let of_head = request
            .diff_refs
            .as_ref()
            .and_then(|refs| refs.head_sha.as_deref())
            == Some(head);
        if of_head && let Some(base) = request.base_sha() {
            return Ok(base != tip);
        }
        let base = self
            .client
            .merge_base(project, &tip, head, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .ok_or_else(|| {
                Failure::new(
                    FailureKind::Other,
                    format!("GitLab gives no merge base of {tip} and {head}"),
                )
            })?;
        Ok(base != tip)
    }

    /// The path of the project a merge request's branch lives in; `None`
    /// when GitLab names none or that project cannot be read.
    async fn source_project(
        &self,
        project: &GitLabProjectPath,
        request: &GitLabMergeRequest,
    ) -> Option<String> {
        let source = request.source_project_id?;
        if source == request.project_id {
            return Some(project.as_str().to_owned());
        }
        self.client
            .project_by_id(source, self.cancellation)
            .await
            .ok()
            .map(|found| found.path_with_namespace)
    }

    async fn epic_id(&self, epic: &str) -> Result<larch_core::gitlab::GitLabWorkItemId, Failure> {
        let (group, iid) = epic_parts(epic)?;
        Ok(self
            .client
            .work_item(&group, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .id)
    }

    async fn notes(&self, target: &str) -> Result<Vec<Comment>, Failure> {
        if target.contains('&') {
            let me = self
                .client
                .current_user(self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            let notes = self
                .client
                .work_item_notes(self.epic_id(target).await?, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            return Ok(notes
                .into_iter()
                .map(|note| Comment {
                    trusted: note.author_id == me.id,
                    id: note.id,
                    author: note.author,
                    author_id: note.author_id.to_string(),
                    body: note.body,
                    created_at: String::new(),
                    system: false,
                })
                .collect());
        }
        let project = issue_parts(target)?.0;
        let mut comments = self.unjudged_comments(target).await?;
        for comment in &mut comments {
            let author = comment.author_id.parse().map_err(other)?;
            comment.trusted = self.trusted(&project, author).await;
        }
        Ok(comments)
    }

    async fn unjudged_comments(&self, target: &str) -> Result<Vec<Comment>, Failure> {
        let (project, iid) = issue_parts(target)?;
        let notes = if target.contains('!') {
            self.client
                .merge_request_notes(&project, iid, self.cancellation)
                .await
        } else {
            self.client
                .issue_notes(&project, iid, self.cancellation)
                .await
        }
        .map_err(|error| failure(&error))?;
        Ok(notes
            .into_iter()
            .filter(|note| !note.system)
            .map(|note| Comment {
                id: note.id.to_string(),
                author: note.author.username,
                author_id: note.author.id.to_string(),
                trusted: false,
                body: note.body,
                created_at: note.created_at,
                system: false,
            })
            .collect())
    }

    async fn pipeline_checks(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
    ) -> Result<Vec<Check>, Failure> {
        let configured = self
            .client
            .ci_configured_at(project, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if !configured {
            return Ok(Vec::new());
        }
        let pipelines = self
            .client
            .pipelines_for_sha(project, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let Some(pipeline) = pipelines.iter().max_by_key(|pipeline| pipeline.id) else {
            return Ok(Vec::new());
        };
        Ok(self.job_checks(project, pipeline.id).await?.0)
    }

    /// The default branch's own pipeline of `sha` (protocol 2's
    /// `post-merge`): of the commit's pipelines on `branch`, none started by
    /// a merge request, the newest whose own read says it is no tag's.
    ///
    /// # Errors
    /// A failed read.
    pub async fn default_branch_pipeline(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        branch: &str,
    ) -> Result<Option<GitLabPipeline>, Failure> {
        let listed = self
            .client
            .pipelines_for_sha_on_ref(project, sha, branch, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        for id in default_branch_candidates(&listed, branch) {
            let pipeline = self
                .client
                .pipeline(project, id, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            if branch_pipeline(&pipeline) {
                return Ok(Some(pipeline));
            }
        }
        Ok(None)
    }

    /// The checks of the default branch's own pipeline (protocol 2's
    /// `post-merge`, rule 3): its latest jobs, each failed one's `infra` set
    /// by [`default_job_infra`] from its trace, then its bridges
    /// ([`bridge_check`]); and each job label's retries GitLab already lists.
    ///
    /// # Errors
    /// A failed read of the jobs, a failed job's trace (one GitLab refuses
    /// counts as none), or the bridges.
    pub async fn default_branch_checks(
        &self,
        project: &GitLabProjectPath,
        pipeline: u64,
    ) -> Result<(Vec<Check>, BTreeMap<String, u32>), Failure> {
        let origin = self.origin();
        let listed = self
            .client
            .pipeline_jobs(project, pipeline, true, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let labels: Vec<String> = listed
            .iter()
            .map(|job| job_check(job, false, &origin, project.as_str()).label())
            .collect();
        let retries = listed_retries(labels.iter().map(String::as_str));
        let jobs = self
            .client
            .pipeline_jobs(project, pipeline, false, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut checks = Vec::new();
        for job in &jobs {
            let mut check = job_check(job, false, &origin, project.as_str());
            if matches!(check.state, CheckState::Done(Conclusion::Failure)) {
                let trace = match self
                    .client
                    .job_trace(project, job.id, self.cancellation)
                    .await
                {
                    Ok(trace) => Some(trace),
                    Err(error) if trace_refused(&error) => None,
                    Err(error) => return Err(failure(&error)),
                };
                check.infra = default_job_infra(job, trace.as_deref());
                check.cause = if check.infra.is_some() {
                    None
                } else {
                    default_job_reason(job, trace.as_deref())
                };
            }
            checks.push(check);
        }
        let bridges = self
            .client
            .pipeline_bridges(project, pipeline, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        checks.extend(
            bridges
                .iter()
                .map(|bridge| bridge_check(bridge, &origin, project.as_str())),
        );
        Ok((checks, retries))
    }

    /// A pipeline's jobs as checks, failures infrastructure-classified; and
    /// the ids of the `created` ones, which wait for an earlier stage.
    async fn job_checks(
        &self,
        project: &GitLabProjectPath,
        pipeline: u64,
    ) -> Result<(Vec<Check>, BTreeSet<String>), Failure> {
        let jobs = self
            .client
            .pipeline_jobs(project, pipeline, false, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut checks = Vec::new();
        for job in &jobs {
            let script = job.status == GitLabCiStatus::Failed
                && job.failure_reason == Some(GitLabFailureReason::ScriptFailure);
            let fetch_failed = script
                && self
                    .client
                    .job_trace(project, job.id, self.cancellation)
                    .await
                    .is_ok_and(|trace| gitlab_fetch_failed(&trace));
            checks.push(job_check(
                job,
                fetch_failed,
                &self.origin(),
                project.as_str(),
            ));
        }
        let created = jobs
            .iter()
            .filter(|job| job.status == GitLabCiStatus::Created)
            .map(|job| job.id.to_string())
            .collect();
        Ok((checks, created))
    }

    /// The project a pipeline runs in: its own, when GitLab names another.
    async fn pipeline_project(
        &self,
        home: &GitLabProjectPath,
        request: &GitLabMergeRequest,
        pipeline: &GitLabPipeline,
    ) -> Result<GitLabProjectPath, Failure> {
        match pipeline.project_id {
            Some(id) if id != request.project_id => {
                let found = self
                    .client
                    .project_by_id(id, self.cancellation)
                    .await
                    .map_err(|error| failure(&error))?;
                project(&found.path_with_namespace)
            }
            _ => Ok(home.clone()),
        }
    }

    fn pipeline_url(&self, project: &GitLabProjectPath, pipeline: &GitLabPipeline) -> String {
        pipeline.web_url.clone().unwrap_or_else(|| {
            format!(
                "{}/{}/-/pipelines/{}",
                self.origin(),
                project.as_str(),
                pipeline.id
            )
        })
    }

    /// Whose `request`'s head pipeline is, judged against `head`: the one
    /// rule of the gate and of approval eligibility.
    async fn head_read(
        &self,
        home: &GitLabProjectPath,
        request: &GitLabMergeRequest,
        head: &str,
    ) -> Result<HeadRead, Failure> {
        // The head comes first: only at `head` does no pipeline mean no CI.
        match request.sha.as_deref() {
            None | Some("") => return Ok(HeadRead::NoHead),
            Some(sha) if !sha.eq_ignore_ascii_case(head) => return Ok(HeadRead::Unresolved),
            Some(_) => {}
        }
        let Some(mut pipeline) = request.head_pipeline.clone() else {
            return Ok(HeadRead::Absent);
        };
        let runs_in = self.pipeline_project(home, request, &pipeline).await?;
        if pipeline.sha.is_empty() {
            // The read only tells whose the pipeline is: the next poll asks again.
            match self
                .client
                .pipeline(&runs_in, pipeline.id, self.cancellation)
                .await
            {
                Ok(read) if !read.sha.is_empty() => pipeline = read,
                _ => return Ok(HeadRead::Unresolved),
            }
        }
        let git_ref = pipeline.git_ref.as_deref().unwrap_or("");
        let ours = match head_pipeline(&request.iid.to_string(), head, &pipeline.sha, git_ref) {
            HeadPipeline::Head => true,
            HeadPipeline::MergedResults => {
                match self
                    .client
                    .commit(&runs_in, &pipeline.sha, self.cancellation)
                    .await
                {
                    Ok(commit) => commit
                        .parent_ids
                        .is_some_and(|parents| merge_commit_of(&parents, head)),
                    Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => false,
                    Err(error) => return Err(failure(&error)),
                }
            }
            HeadPipeline::Other => false,
        };
        Ok(if ours {
            HeadRead::Known(runs_in, Box::new(pipeline))
        } else {
            HeadRead::Unresolved
        })
    }

    /// The merge request's head pipeline judged against `head` (protocol 2).
    async fn gate(&self, change: &str, head: &str) -> Result<Gate, Failure> {
        let (home, iid) = issue_parts(change)?;
        let request = self
            .client
            .merge_request(&home, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let (runs_in, pipeline) = match self.head_read(&home, &request, head).await? {
            HeadRead::NoHead => return Ok(Gate::NoHead),
            HeadRead::Absent => return Ok(Gate::Absent(Unshown::default())),
            HeadRead::Unresolved => return Ok(Gate::NotYet),
            HeadRead::Known(runs_in, pipeline) => (runs_in, pipeline),
        };
        let project_id = pipeline.project_id.unwrap_or(request.project_id);
        let (checks, notes) = self.gating_checks(&runs_in, project_id, &pipeline).await?;
        Ok(Gate::Ours {
            checks,
            url: Some(self.pipeline_url(&runs_in, &pipeline)),
            seconds: pipeline.duration,
            project: Some(runs_in.to_string()),
            notes,
            unshown: Unshown::default(),
        })
    }

    /// The gating pipeline's jobs and bridges, with what a bridge still
    /// running waits for and the pipeline's own state; and the notes on
    /// downstream pipelines left out or not followed.
    ///
    /// GitLab does not say whether a bridge mirrors its downstream pipeline.
    /// Its own status does: one that does not succeeds once that pipeline is
    /// made, one that does runs until that pipeline ends, then takes its
    /// result. So a pipeline that ended without success below a running bridge
    /// is that bridge's end already.
    async fn gating_checks(
        &self,
        runs_in: &GitLabProjectPath,
        project_id: u64,
        pipeline: &GitLabPipeline,
    ) -> Result<(Vec<Check>, Vec<String>), Failure> {
        let (mut checks, mut created) = self.job_checks(runs_in, pipeline.id).await?;
        let bridges = self
            .client
            .pipeline_bridges(runs_in, pipeline.id, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let origin = self.origin();
        let mut notes = Vec::new();
        let mut followed = Vec::new();
        for bridge in &bridges {
            let mut check = bridge_check(bridge, &origin, runs_in.as_str());
            if bridge.status == GitLabCiStatus::Created {
                created.insert(check.job.clone());
            }
            notes.extend(statusless_note(bridge));
            match (check.state, &bridge.downstream_pipeline) {
                (CheckState::Done(Conclusion::Success), _) => {
                    notes.extend(independent_note(bridge));
                }
                (CheckState::Running, Some(child)) => followed.push((checks.len(), child)),
                (_, Some(child)) => {
                    if let Some(url) = &child.web_url {
                        check.url.clone_from(url);
                    }
                }
                _ => {}
            }
            checks.push(check);
        }
        for check in &mut checks {
            check.state = gating_state(check.state, check.required);
        }
        // What a running bridge waits for matters only once nothing else can
        // move: a `created` job waits for an earlier stage.
        let runs_elsewhere = checks.iter().enumerate().any(|(at, check)| {
            moving(check.state)
                && !created.contains(&check.job)
                && followed.iter().all(|(bridge, _)| *bridge != at)
        });
        let mut ended = false;
        if !runs_elsewhere {
            let mut seen = BTreeSet::from([(project_id, pipeline.id)]);
            for (at, child) in followed {
                let below = self
                    .downstream((runs_in, project_id), child, &mut seen, &mut notes)
                    .await;
                let check = &mut checks[at];
                match (below, check.required) {
                    // One allowed to fail still waits for the button.
                    (Ok(Below::Held(None)), _) | (Ok(Below::Held(_)), false) => {
                        check.state = CheckState::WaitingApproval;
                    }
                    // The bridge may fail: its end holds nothing back.
                    (Ok(Below::Failed(_)), false) => {
                        check.state = CheckState::Done(Conclusion::Neutral);
                    }
                    (Ok(Below::Held(Some((end, url))) | Below::Failed((end, url))), true) => {
                        ended = true;
                        check.state = CheckState::Done(end);
                        if let Some(url) = url {
                            check.url = url;
                        }
                    }
                    (Ok(Below::Runs), _) => {}
                    (Err(why), _) => notes.push(format!(
                        "what bridge {} waits for could not be read, so it counts as running: {why}",
                        check.label()
                    )),
                }
            }
        }
        let mut own = pipeline_check(pipeline, &self.pipeline_url(runs_in, pipeline));
        if only_created_move(&checks, &created) {
            let mut held = ended
                || checks
                    .iter()
                    .any(|check| check.state == CheckState::WaitingApproval);
            if !held && own.state == CheckState::WaitingApproval {
                own.state = self.own_state(runs_in, pipeline.id).await?;
                held = own.state == CheckState::WaitingApproval;
            }
            if held {
                hold_created(&mut checks, &created);
            }
        }
        if unexplained(&checks, own.state) {
            own.state = self.own_state(runs_in, pipeline.id).await?;
        }
        reconcile(&mut checks, own);
        Ok((checks, notes))
    }

    /// The pipeline's own state read by its id: the merge request's copy is
    /// older than the lists read after it.
    async fn own_state(
        &self,
        project: &GitLabProjectPath,
        pipeline: u64,
    ) -> Result<CheckState, Failure> {
        let read = self
            .client
            .pipeline(project, pipeline, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(ci_state(&read.status, false))
    }

    /// Where the pipeline `first`, which a running bridge waits for, stands
    /// with every pipeline below it that a running bridge waits for. A failure
    /// below a bridge allowed to fail counts for nothing, nor does a `created`
    /// job, which waits for an earlier stage. A required job or bridge that
    /// failed counts once only a button holds its pipeline, whose own state
    /// tells of it otherwise. `seen` keeps the pipelines read, by project and
    /// id; `notes` takes the note of each bridge read that succeeded, or whose
    /// pipeline has no status: such a pipeline counts as running.
    ///
    /// # Errors
    /// Why the observation is incomplete: a pipeline met twice, one with no
    /// project, or a failed read.
    async fn downstream(
        &self,
        (root, root_id): (&GitLabProjectPath, u64),
        first: &GitLabDownstreamPipeline,
        seen: &mut BTreeSet<(u64, u64)>,
        notes: &mut Vec<String>,
    ) -> Result<Below, String> {
        let mut held = false;
        let mut failed = None;
        let mut listed = None;
        let mut next = vec![(first.clone(), true)];
        while let Some((child, required)) = next.pop() {
            // Noted where its bridge was listed.
            let Some(status) = &child.status else {
                return Ok(Below::Runs);
            };
            let name = downstream_name(&child);
            let Some(project_id) = child.project_id else {
                return Err(format!("GitLab names no project for pipeline {name}"));
            };
            if !seen.insert((project_id, child.id)) {
                return Err(format!("pipeline {name} is met twice"));
            }
            match ci_state(status, false) {
                // GitLab says `manual` over a failure too: its lists tell.
                CheckState::WaitingApproval => held = true,
                // The bridge takes this result at a later read.
                CheckState::Done(end) if end.passed() => return Ok(Below::Runs),
                CheckState::Done(end) => {
                    if required && failed.is_none() {
                        failed = Some((end, child.web_url));
                    }
                    continue;
                }
                CheckState::Pending | CheckState::Running | CheckState::Missing => {}
            }
            let unread = |error: &GitLabError| format!("pipeline {name}: {}", failure(error));
            let project = if project_id == root_id {
                root.clone()
            } else {
                let found = self
                    .client
                    .project_by_id(project_id, self.cancellation)
                    .await
                    .map_err(|error| unread(&error))?;
                project(&found.path_with_namespace).map_err(|error| error.to_string())?
            };
            let jobs = self
                .client
                .pipeline_jobs(&project, child.id, false, self.cancellation)
                .await
                .map_err(|error| unread(&error))?;
            let bridges = self
                .client
                .pipeline_bridges(&project, child.id, self.cancellation)
                .await
                .map_err(|error| unread(&error))?;
            notes.extend(
                bridges
                    .iter()
                    .filter(|bridge| bridge.status == GitLabCiStatus::Success)
                    .filter_map(independent_note),
            );
            notes.extend(bridges.iter().filter_map(statusless_note));
            let jobs = jobs
                .into_iter()
                .map(|job| (job.status, job.allow_failure, None));
            let bridges = bridges.into_iter().map(|bridge| {
                (
                    bridge.status,
                    bridge.allow_failure,
                    bridge.downstream_pipeline,
                )
            });
            for (status, allow_failure, below) in jobs.chain(bridges) {
                if status == GitLabCiStatus::Created {
                    continue;
                }
                match (
                    gating_state(ci_state(&status, allow_failure), !allow_failure),
                    below,
                ) {
                    (CheckState::Running, Some(below)) => {
                        next.push((below, required && !allow_failure));
                    }
                    (CheckState::Pending | CheckState::Running | CheckState::Missing, _) => {
                        return Ok(Below::Runs);
                    }
                    (CheckState::WaitingApproval, _) => held = true,
                    (CheckState::Done(end), below) => {
                        if required && !allow_failure && !end.passed() && listed.is_none() {
                            let url = below.and_then(|below| below.web_url);
                            listed = Some((end, url.or_else(|| child.web_url.clone())));
                        }
                    }
                }
            }
        }
        Ok(if held {
            Below::Held(failed.or(listed))
        } else {
            failed.map_or(Below::Runs, Below::Failed)
        })
    }

    async fn durations(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
    ) -> Result<BTreeMap<String, u64>, Failure> {
        let head = self
            .client
            .branch(project, branch, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .commit
            .id;
        let checks = self.pipeline_checks(project, &head).await?;
        Ok(checks
            .iter()
            .filter_map(|check| {
                Some((
                    check.label(),
                    u64::try_from(check.completed? - check.started?).ok()?,
                ))
            })
            .collect())
    }

    async fn merge_change(
        &self,
        reference: &str,
        head: &str,
        auto: bool,
        squash: Option<bool>,
    ) -> Result<MergeResult, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let options = GitLabMergeOptions {
            sha: head.to_owned(),
            squash,
            should_remove_source_branch: None,
            auto_merge: auto,
        };
        match self
            .client
            .merge_merge_request(&project, iid, &options, self.cancellation)
            .await
        {
            Ok(request)
                if request.state == GitLabState::Merged && request.sha.as_deref() == Some(head) =>
            {
                Ok(match self.landed_revision(&project, &request).await {
                    Some(commit) => MergeResult::Merged {
                        commit,
                        squash_commit: request.squash_commit_sha,
                    },
                    None => MergeResult::Unknown("GitLab names no merged revision".to_owned()),
                })
            }
            // An open MR may be set to auto-merge, or not merged at all.
            Ok(_) => Ok(MergeResult::Unknown(
                "GitLab's answer doesn't show the MR merged at that head".to_owned(),
            )),
            Err(error) => match error.kind() {
                // A 408 is a timeout: GitLab may have taken the request.
                _ if error.status() == Some(408) => Ok(MergeResult::Unknown(error.to_string())),
                GitLabErrorKind::HeadMismatch => Ok(MergeResult::HeadMoved),
                GitLabErrorKind::NotMergeable
                | GitLabErrorKind::MergeFailed
                | GitLabErrorKind::Rejected
                | GitLabErrorKind::Conflict
                | GitLabErrorKind::NotFoundOrNoAccess => {
                    Ok(MergeResult::Refused(error.to_string()))
                }
                _ => Err(failure(&error)),
            },
        }
    }

    /// The commit a merged MR landed as: its merge commit, else its squash
    /// commit, else, in a fast-forward project, its own head, once the target
    /// branch holds it: a merge commit's target holds it too. An id that is no
    /// full commit id names no revision, and nothing else is taken for it.
    async fn landed_revision(
        &self,
        project: &GitLabProjectPath,
        request: &GitLabMergeRequest,
    ) -> Option<String> {
        let named = request.merge_commit_sha.as_ref();
        if let Some(commit) = named.or(request.squash_commit_sha.as_ref()) {
            return is_full_sha(commit).then(|| commit.clone());
        }
        let head = request.sha.as_deref().filter(|sha| is_full_sha(sha))?;
        let settings = self.client.project(project, self.cancellation).await.ok()?;
        if settings.merge_method != GitLabMergeMethod::FastForward {
            return None;
        }
        let target = &request.target_branch;
        let tip = self.client.branch(project, target, self.cancellation).await;
        let tip = tip.ok()?.commit.id;
        let base = self
            .client
            .merge_base(project, &tip, head, self.cancellation);
        (base.await.ok()?.as_deref() == Some(head)).then(|| head.to_owned())
    }

    async fn update(
        &self,
        reference: &str,
        head: &str,
        may_rebase: bool,
    ) -> Result<UpdateResult, Failure> {
        if !may_rebase {
            return Ok(UpdateResult::Unavailable);
        }
        let (project, iid) = issue_parts(reference)?;
        let request = self
            .client
            .merge_request(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if request.detailed_merge_status != GitLabDetailedMergeStatus::NeedRebase {
            // A stale base the forge would merge anyway is merged in, never rebased.
            return Ok(UpdateResult::Unavailable);
        }
        self.client
            .rebase_merge_request(&project, iid, false, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let poll = GitLabPoll {
            interval: Duration::from_secs(5),
            attempts: 24,
        };
        let outcome = self
            .client
            .wait_for_rebase(&project, iid, head, None, poll, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(match outcome {
            GitLabRebaseOutcome::Rebased { head } => UpdateResult::Updated(head),
            GitLabRebaseOutcome::Failed { .. } => UpdateResult::Conflict,
            GitLabRebaseOutcome::StillRunning => UpdateResult::Timeout,
        })
    }

    async fn rebase_change(
        &self,
        reference: &str,
        head: &str,
        wait: RebaseWait,
    ) -> Result<RebaseResult, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let path = &project;
        let read = move || async move {
            self.client
                .merge_request_with(path, iid, false, self.cancellation)
                .await
                .map_err(|error| failure(&error))
        };
        let before = read().await?;
        // A push since `head` would be checked and rebased in its place, and
        // then offered as the rebase's own head.
        if let Some(sha) = before.sha.as_deref().filter(|sha| *sha != head) {
            return Err(Failure::new(
                FailureKind::Conflict,
                format!("{reference}'s head moved to {sha} before the rebase was asked for"),
            ));
        }
        let tip = self
            .client
            .branch(&project, &before.target_branch, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .commit
            .id;
        let base = self
            .client
            .merge_base(&project, &tip, head, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if base.as_deref() == Some(tip.as_str()) {
            return Ok(RebaseResult::Current(head.to_owned()));
        }
        let mut watch = RebaseWatch::new(head, before.merge_error.as_deref());
        if let Err(error) = self
            .client
            .rebase_merge_request(&project, iid, false, self.cancellation)
            .await
        {
            // A rebase already running, or one that already moved the head,
            // is waited for; any other refusal is an error.
            let now = read().await?;
            let busy = now.rebase_in_progress == Some(true)
                || now.sha.as_deref().is_some_and(|sha| sha != head);
            if !busy {
                return Err(failure(&error));
            }
        }
        let mut last = before;
        for _ in 0..wait.polls() {
            if wait.poll_seconds > 0 {
                tokio::time::sleep(Duration::from_secs(wait.poll_seconds)).await;
            }
            last = read().await?;
            if let Some(result) = watch.poll(&last) {
                return Ok(result);
            }
        }
        Ok(watch.at_limit(&last))
    }
}

/// Whether `branch` is protected, and the protections of a
/// `protected_branches` answer that cover it.
#[must_use]
pub fn branch_protections(rows: &[Value], branch: &str) -> (bool, Vec<Protection>) {
    let flag = |row: &Value, key: &str| row.get(key).and_then(Value::as_bool) == Some(true);
    let covering: Vec<Protection> = rows
        .iter()
        .filter_map(|row| {
            let name = row.get("name")?.as_str()?;
            branch_matches(name, branch).then(|| Protection {
                name: name.to_owned(),
                wildcard: name.contains('*'),
                inherited: flag(row, "inherited"),
                code_owners: flag(row, "code_owner_approval_required"),
            })
        })
        .collect();
    (!covering.is_empty(), covering)
}

fn required_of(row: &Value) -> Option<u32> {
    u32::try_from(row.get("approvals_required")?.as_u64()?).ok()
}

/// The names of an approval rule row's `protected_branches`.
fn branch_names(row: &Value) -> Vec<String> {
    row.get("protected_branches")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|branch| branch.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

/// A project's approval rules from its `approval_rules` answer; `None` when
/// a rule has no name or required count.
#[must_use]
pub fn project_rules(rows: &[Value]) -> Option<Vec<ProjectRule>> {
    let flag = |row: &Value, key: &str| row.get(key).and_then(Value::as_bool) == Some(true);
    rows.iter()
        .map(|row| {
            Some(ProjectRule {
                name: row.get("name")?.as_str()?.to_owned(),
                kind: RuleKind::parse(row.get("rule_type").and_then(Value::as_str).unwrap_or("")),
                required: required_of(row)?,
                branches: branch_names(row),
                all_protected: flag(row, "applies_to_all_protected_branches"),
                hidden_groups: flag(row, "contains_hidden_groups"),
            })
        })
        .collect()
}

/// The rules of an MR's `approval_state` answer; `None` with no rules
/// array, or a rule with no Boolean `approved`. A security policy's rule
/// (`report_approver`) carries its report type.
#[must_use]
pub fn approval_state_rules(state: &Value) -> Option<Vec<MrRule>> {
    state
        .get("rules")?
        .as_array()?
        .iter()
        .map(|row| {
            let kind = row.get("rule_type").and_then(Value::as_str).unwrap_or("");
            Some(MrRule {
                name: row.get("name")?.as_str()?.to_owned(),
                kind: RuleKind::parse(kind),
                required: required_of(row)?,
                approved: row.get("approved")?.as_bool()?,
                hidden_groups: row.get("contains_hidden_groups").and_then(Value::as_bool)
                    == Some(true),
                policy: (kind == "report_approver").then(|| {
                    row.get("report_type")
                        .and_then(Value::as_str)
                        .unwrap_or(kind)
                        .to_owned()
                }),
            })
        })
        .collect()
}

/// Map a merge request to the run's view.
#[must_use]
pub fn change_view(reference: &str, request: &GitLabMergeRequest) -> ChangeRequest {
    // `locked` is a merge GitLab is still carrying out: the MR is open, its
    // status still being worked out.
    let state = match request.state {
        GitLabState::Merged => ChangeState::Merged,
        GitLabState::Closed => ChangeState::Closed,
        _ => ChangeState::Open,
    };
    ChangeRequest {
        reference: reference.to_owned(),
        state,
        head: request.sha.clone().unwrap_or_default(),
        branch: request.source_branch.clone(),
        base: request.target_branch.clone(),
        base_commit: request.base_sha().map(str::to_owned),
        draft: request.draft,
        merge_commit: request
            .merge_commit_sha
            .clone()
            .or_else(|| request.squash_commit_sha.clone()),
        squash_commit: request.squash_commit_sha.clone(),
        url: request.web_url.clone(),
        global_id: Some(larch_core::gitlab::merge_request_global_id(request.id)),
        mergeable: mergeability(&request.detailed_merge_status),
        stale_base: false,
        behind: false,
        queue: false,
        merge_base: request.base_sha().map(str::to_owned),
        merge_base_head: request
            .diff_refs
            .as_ref()
            .and_then(|refs| refs.head_sha.clone()),
        title: request.title.clone(),
        description: request.description.clone().unwrap_or_default(),
        squash: request.squash,
        squash_on_merge: request.squash_on_merge,
        checking: request.detailed_merge_status.class()
            == larch_core::gitlab::GitLabMergeStatusClass::Transient
            || request.state == GitLabState::Locked,
        not_ready: request.detailed_merge_status == GitLabDetailedMergeStatus::DraftStatus,
        source_project: None,
    }
}

/// The commit ids of a GitLab compare: no commits list, or a commit with no
/// id, fails the call.
///
/// # Errors
/// Says what the answer lacks.
pub fn compare_commits(compare: GitLabCompare) -> Result<Vec<String>, Failure> {
    let commits = compare.commits.ok_or_else(|| {
        Failure::new(
            FailureKind::Other,
            "the GitLab compare sent no commits list",
        )
    })?;
    commits
        .into_iter()
        .map(|commit| {
            if commit.id.is_empty() {
                Err(Failure::new(
                    FailureKind::Other,
                    "a GitLab compare commit has no id",
                ))
            } else {
                Ok(commit.id)
            }
        })
        .collect()
}

/// The bytes of a repository file read: base64 or plain text.
///
/// # Errors
/// Content that does not decode.
pub fn file_content(file: &larch_core::gitlab::GitLabRepositoryFile) -> Result<Vec<u8>, Failure> {
    if file.encoding.as_deref() != Some("base64") {
        return Ok(file.content.clone().into_bytes());
    }
    base64_content(&file.content)
        .ok_or_else(|| Failure::new(FailureKind::Other, "a GitLab file's content is not base64"))
}

/// A comment's public form, the one the GitHub adapter sends. Redaction that
/// can't be proved refuses the post, naming no text.
fn public_comment(body: &str) -> Result<String, Failure> {
    redact_issue_text_outbound(body)
        .map_err(|error| Failure::new(FailureKind::Rejected, error.to_string()))
}

/// The merge methods a project's merge method allows.
#[must_use]
pub fn project_methods(method: &GitLabMergeMethod) -> Vec<MergeMethod> {
    match method {
        GitLabMergeMethod::FastForward => vec![MergeMethod::Rebase],
        _ => vec![MergeMethod::Merge],
    }
}

/// The reads of an approval requirement (#9197).
impl GitLabRunForge<'_> {
    async fn value(&self, segments: &[&str]) -> Result<Value, Failure> {
        self.client
            .get_json(segments, &[], self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn rows(&self, segments: &[&str]) -> Result<Vec<Value>, Failure> {
        self.client
            .get_paged(segments, &[], self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    /// The run's account's access level on `path`, inherited membership
    /// counted; 0 for no member.
    async fn access_number(&self, path: &GitLabProjectPath) -> Result<u32, Failure> {
        let me = self.current_user().await?;
        let user = me
            .id
            .parse::<u64>()
            .map_err(|_| other(format!("`{}` is no GitLab user id", me.id)))?;
        let member = self
            .client
            .member(path, user, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(member.map_or(0, |member| u32::from(member.access_level.0)))
    }

    /// Whether a `CODEOWNERS` file is at the top of `branch`, in `docs/`,
    /// or in `.gitlab/`.
    async fn codeowners(&self, path: &GitLabProjectPath, branch: &str) -> Result<bool, Failure> {
        for file in ["CODEOWNERS", "docs/CODEOWNERS", ".gitlab/CODEOWNERS"] {
            if self
                .client
                .repository_file_exists(path, file, branch, self.cancellation)
                .await
                .map_err(|error| failure(&error))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// What a live or left lift of the project whose answer is `settings`
    /// means for an approval read (rule 14); `None` with no lift watch.
    fn live_lift(&self, settings: Option<&Value>) -> Option<LiveLift> {
        let watch = self.lift_watch.as_ref()?;
        let id = settings?.get("id")?.as_u64()?;
        watch.read(self.client.origin.host_str().unwrap_or_default(), id)
    }

    /// What the target branch `branch` of `project_path` holds for a lift,
    /// with a live lift's recorded values put back in place of the lifted
    /// ones (rule 14).
    async fn approval_branch(
        &self,
        project_path: &str,
        branch: &str,
    ) -> Result<BranchRead, Failure> {
        let path = project(project_path)?;
        let keep = tried(self.read_poll, || {
            self.raw_file(project_path, approvals::KEEP_FILE, branch)
        })
        .await
        .map(|file| file.map(|bytes| approvals::keep_reason(&bytes)));
        let access = tried(self.read_poll, || self.access_number(&path)).await;
        let settings_at = ["projects", path.as_str()];
        let protections_at = ["projects", path.as_str(), "protected_branches"];
        let rules_at = ["projects", path.as_str(), "approval_rules"];
        let settings = tried(self.read_poll, || self.value(&settings_at)).await;
        let protections = tried(self.read_poll, || self.rows(&protections_at))
            .await
            .map(|rows| branch_protections(&rows, branch));
        let rules = tried(self.read_poll, || self.rows(&rules_at))
            .await
            .and_then(|rows| project_rules(&rows));
        let setting = |key: &str| settings.as_ref().map(|settings| settings.get(key).cloned());
        let mut gitlab = GitLabBranch {
            branch: branch.to_owned(),
            keep,
            access,
            protected: protections.as_ref().map(|(protected, _)| *protected),
            rules,
            protections: protections.map(|(_, covering)| covering),
            codeowners: Some(false),
            approvals_before_merge: setting("approvals_before_merge").map(|value| {
                value
                    .and_then(|value| value.as_u64())
                    .map_or(0, |count| u32::try_from(count).unwrap_or(u32::MAX))
            }),
            merge_trains: setting("merge_trains_enabled")
                .map(|value| value.and_then(|value| value.as_bool()) == Some(true)),
        };
        let live = self.live_lift(settings.as_ref());
        let applies = match &live {
            Some(LiveLift::Lifted(state)) => live::unlift_branch(&mut gitlab, state),
            _ => false,
        };
        // Read after the put-back: a lifted code-owner setting reads off.
        let owners = gitlab
            .protections
            .as_ref()
            .is_some_and(|covering| covering.iter().any(|protection| protection.code_owners));
        if owners {
            gitlab.codeowners = tried(self.read_poll, || self.codeowners(&path, branch)).await;
        }
        Ok(BranchRead {
            branch: gitlab,
            settings,
            live,
            applies,
        })
    }

    /// The MR `iid` of `path` as read, read again while its merge status
    /// is still being worked out, with that status and whether an approval
    /// is owed; on a stale `not_approved` with no approval owed, rechecked
    /// once and read again.
    async fn approval_mr(
        &self,
        path: &GitLabProjectPath,
        iid: u64,
        change: &str,
    ) -> Result<(GitLabMergeRequest, Option<MergeStatus>, Option<bool>), Failure> {
        let read = || async {
            self.client
                .merge_request(path, iid, self.cancellation)
                .await
                .map_err(|error| failure(&error))
        };
        let settle =
            |request: &GitLabMergeRequest| approval_merge_status(&request.detailed_merge_status);
        let (mut request, mut merge) = settled_read(self.read_poll, read, settle)
            .await
            .ok_or_else(|| other(format!("{change} could not be read")))?;
        let owed = tried(self.read_poll, || self.approval_owed(change)).await;
        if request.detailed_merge_status == GitLabDetailedMergeStatus::NotApproved
            && owed == Some(false)
        {
            self.recheck_mergeability(change).await?;
            (request, merge) = settled_read(self.read_poll, read, settle)
                .await
                .ok_or_else(|| other(format!("{change} could not be read")))?;
        }
        Ok((request, merge, owed))
    }

    /// The required pipeline's status at `head` when it has not succeeded:
    /// `None` when it succeeded, `missing` when the MR has none, and
    /// `unresolved` when whose it is cannot be told.
    async fn required_pipeline(
        &self,
        home: &GitLabProjectPath,
        request: &GitLabMergeRequest,
        head: &str,
    ) -> Result<Option<String>, Failure> {
        Ok(match self.head_read(home, request, head).await? {
            HeadRead::Absent => Some("missing".to_owned()),
            HeadRead::NoHead | HeadRead::Unresolved => Some("unresolved".to_owned()),
            HeadRead::Known(_, pipeline) => (pipeline.status != GitLabCiStatus::Success)
                .then(|| pipeline.status.as_wire().to_owned()),
        })
    }

    /// What the MR `change` at `head`, or a branch alone, owes before it
    /// may merge, read from the MR's own target branch.
    async fn requirement(&self, target: ApprovalTarget<'_>) -> Result<Requirement, Failure> {
        let (change, head) = match target {
            ApprovalTarget::Branch {
                project, branch, ..
            } => {
                let read = self.approval_branch(project, branch).await?;
                if let Some(LiveLift::Left(file)) = read.live {
                    return Ok(left_lifted(&file));
                }
                return Ok(approvals::gitlab(&read.branch, None));
            }
            ApprovalTarget::Change { change, head, .. } => (change, head),
        };
        let (path, iid) = issue_parts(change)?;
        let (request, mut merge, owed) = self.approval_mr(&path, iid, change).await?;
        if merge == Some(MergeStatus::Clear)
            && request.detailed_merge_status != GitLabDetailedMergeStatus::Mergeable
        {
            // A status whose gate is read on its own hides the checks GitLab
            // runs after it, a conflict and a rebase among them: they are
            // read where all are run.
            merge = tried(self.read_poll, || async {
                let checks = self
                    .client
                    .merge_request_mergeability_checks(&path, iid, self.cancellation)
                    .await
                    .map_err(|error| failure(&error))?;
                checked_merge_status(&checks)
            })
            .await;
        }
        let BranchRead {
            branch,
            settings,
            live,
            applies,
        } = self
            .approval_branch(path.as_str(), &request.target_branch)
            .await?;
        let live = match live {
            Some(LiveLift::Left(file)) => return Ok(left_lifted(&file)),
            Some(LiveLift::Lifted(state)) => Some(state),
            None => None,
        };
        let iid_text = iid.to_string();
        let mr = [
            "projects",
            path.as_str(),
            "merge_requests",
            iid_text.as_str(),
        ];
        let state_at = [&mr[..], &["approval_state"]].concat();
        let reviewers_at = [&mr[..], &["reviewers"]].concat();
        let state = tried(self.read_poll, || self.value(&state_at)).await;
        let reviewers = tried(self.read_poll, || self.rows(&reviewers_at)).await;
        let raw = tried(self.read_poll, || self.value(&mr)).await;
        let requires_pipeline = settings.as_ref().map(|settings| {
            settings
                .get("only_allow_merge_if_pipeline_succeeds")
                .and_then(Value::as_bool)
                == Some(true)
        });
        let pipeline = match requires_pipeline {
            None => None,
            Some(false) => Some(None),
            Some(true) => {
                tried(self.read_poll, || {
                    self.required_pipeline(&path, &request, head)
                })
                .await
            }
        };
        let status = &request.detailed_merge_status;
        let mut lab = GitLabChange {
            pr: PrState {
                open: change_view(change, &request).state == ChangeState::Open,
                draft: request.draft || *status == GitLabDetailedMergeStatus::DraftStatus,
                head: request.sha.clone().unwrap_or_default(),
                merge,
            },
            overwritten: state
                .as_ref()
                .and_then(|state| state.get("approval_rules_overwritten"))
                .and_then(Value::as_bool),
            mr_rules: state.as_ref().and_then(approval_state_rules),
            changes_requested: reviewers.map(|rows| {
                rows.iter().any(|row| {
                    row.get("state").and_then(Value::as_str) == Some("requested_changes")
                })
            }),
            blocking_threads: raw
                .as_ref()
                .and_then(|raw| raw.get("blocking_discussions_resolved"))
                .and_then(Value::as_bool)
                .map(|resolved| !resolved),
            pipeline,
            approval_owed: owed,
        };
        if let Some(state) = &live {
            live::unlift_change(&mut lab, state, iid, applies);
        }
        Ok(approvals::gitlab(&branch, Some((&lab, head))))
    }
}

/// What [`GitLabRunForge::approval_branch`] read: the branch, the project's
/// answer (for its pipeline rule), the live or left lift, and whether a
/// recorded value put back applies to the branch.
struct BranchRead {
    branch: GitLabBranch,
    settings: Option<Value>,
    live: Option<LiveLift>,
    applies: bool,
}

/// The requirement while a lift's state file is left unrestored.
fn left_lifted(file: &std::path::Path) -> Requirement {
    Requirement::Kept(Kept::LeftLifted(file.display().to_string()))
}

/// The `RunForge` operations, boxed by `impl_run_forge!`.
impl GitLabRunForge<'_> {
    async fn read_epic(&self, epic: &str) -> Result<EpicView, Failure> {
        let (group, iid) = epic_parts(epic)?;
        let item = GitLabEpicForge::new(self.client)
            .read_epic(
                &EpicRef::GitLab {
                    group: group.clone(),
                    iid,
                },
                self.cancellation,
            )
            .await
            .map_err(other)?;
        Ok(EpicView {
            reference: epic.to_owned(),
            title: item.title,
            body: item.body,
            open: item.state == larch_core::epic_forge::ItemState::Open,
            url: format!("{}/groups/{group}/-/epics/{iid}", self.origin()),
        })
    }

    async fn write_epic_body(&self, epic: &str, before: &str, after: &str) -> Result<(), Failure> {
        let (group, iid) = epic_parts(epic)?;
        let snapshot = self
            .owner()
            .read_snapshot(&group, iid, self.cancellation)
            .await
            .map_err(other)?;
        let request = larch_core::implement_epic::forge::body_write(&snapshot, before, after)?;
        larch_core::implement_epic::forge::body_write_outcome(self.owner().apply(
            self.cancellation,
            &AUTHORIZATION,
            &request,
        ))
        .await
    }

    async fn epic_children(&self, epic: &str) -> Result<Vec<Issue>, Failure> {
        let (group, iid) = epic_parts(epic)?;
        let children = GitLabEpicForge::new(self.client)
            .list_children(&EpicRef::GitLab { group, iid }, self.cancellation)
            .await
            .map_err(other)?;
        let mut issues = Vec::new();
        for leaf in children.leaves {
            issues.push(self.read_issue(&leaf.reference.to_string()).await?);
        }
        Ok(issues)
    }

    async fn add_child(&self, epic: &str, issue: &str) -> Result<(), Failure> {
        let (group, iid) = epic_parts(epic)?;
        let (project, child) = issue_parts(issue)?;
        GitLabEpicForge::new(self.client)
            .add_child(
                &EpicRef::GitLab { group, iid },
                &EpicChildRef::GitLab {
                    project,
                    iid: child,
                },
                self.cancellation,
            )
            .await
            .map(|_| ())
            .map_err(other)
    }

    async fn remove_child(&self, _epic: &str, issue: &str) -> Result<(), Failure> {
        let (project, iid) = issue_parts(issue)?;
        let id = self
            .client
            .issue_work_item_id(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut update = GitLabWorkItemUpdate::new(id);
        update.parent = Some(None);
        self.client
            .update_work_item(&update, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn close_epic(&self, epic: &str) -> Result<(), Failure> {
        let (group, iid) = epic_parts(epic)?;
        GitLabEpicForge::new(self.client)
            .close_epic(&EpicRef::GitLab { group, iid }, self.cancellation)
            .await
            .map(|_| ())
            .map_err(other)
    }

    async fn set_status(&self, issue: &str, status: ChildStatus) -> Result<(), Failure> {
        self.status(issue, status).await
    }

    async fn closed_by(&self, issue: &str) -> Result<Option<Closer>, Failure> {
        let (project, iid) = issue_parts(issue)?;
        let closer = GitLabEpicForge::new(self.client)
            .closed_by(
                &EpicChildRef::GitLab {
                    project: project.clone(),
                    iid,
                },
                self.cancellation,
            )
            .await
            .map_err(other)?;
        match closer.map(Closer::from) {
            Some(Closer::Other(_)) => {
                let login = self
                    .client
                    .issue_state_events(&project, iid, self.cancellation)
                    .await
                    .ok()
                    .and_then(|events| closer_username(&events));
                Ok(Some(Closer::Other(login)))
            }
            other => Ok(other),
        }
    }

    async fn create_issue(
        &self,
        project_path: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<String, Failure> {
        let request = GitLabIssueCreateRequest {
            project: project(project_path)?,
            title: title.to_owned(),
            body: body.to_owned(),
            labels: labels.to_vec(),
            assign_authenticated_user: false,
        };
        let created = self
            .owner()
            .create(self.cancellation, &AUTHORIZATION, &request)
            .await
            .map_err(|error| other(error.message()))?;
        Ok(format!("{project_path}#{}", created.number))
    }

    async fn find_open_issue(
        &self,
        project_path: &str,
        title: &str,
    ) -> Result<Option<String>, Failure> {
        let page = self
            .client
            .newest_open_issues(&project(project_path)?, 100, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(page
            .issues
            .iter()
            .find(|issue| issue.title == title)
            .map(|issue| format!("{project_path}#{}", issue.iid)))
    }

    /// One walk of the project's open issues, refused when it was cut.
    async fn walked_open_issues(&self, project_path: &str) -> Result<Vec<GitLabIssue>, Failure> {
        let page = self
            .client
            .all_open_issues(&project(project_path)?, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if page.truncated {
            return Err(other(format!(
                "{project_path} has more open issues than the {} read",
                page.issues.len()
            )));
        }
        Ok(page.issues)
    }

    async fn open_issues(&self, project_path: &str) -> Result<Vec<Issue>, Failure> {
        let issues = self.walked_open_issues(project_path).await?;
        // One that leaves the list during the walk moves a later row onto a
        // page already read, unseen. The second read shows that it left.
        let again: BTreeSet<_> = self
            .walked_open_issues(project_path)
            .await?
            .iter()
            .map(|issue| issue.iid)
            .collect();
        if let Some(gone) = issues.iter().find(|issue| !again.contains(&issue.iid)) {
            return Err(other(format!(
                "{project_path}#{} left the open issues of {project_path} while they were read: run it again",
                gone.iid
            )));
        }
        // An issue filed during the walk moves the rows, so one can come twice.
        let mut seen = BTreeSet::new();
        Ok(issues
            .into_iter()
            .filter(|issue| seen.insert(issue.iid))
            .map(|issue| Issue {
                reference: format!("{project_path}#{}", issue.iid),
                title: issue.title,
                body: issue.description.unwrap_or_default(),
                open: issue.state != GitLabState::Closed,
                status: None,
                labels: issue.labels,
                url: issue.web_url,
                author: issue.author.as_ref().map(account),
                resolution: None,
            })
            .collect())
    }

    async fn parent_of(&self, issue: &str, epic: &str) -> Result<Parent, Failure> {
        let (project, iid) = issue_parts(issue)?;
        let item = self
            .client
            .work_item(&namespace(&project)?, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if !item.has_hierarchy_widget {
            return Err(other(format!(
                "GitLab gave no hierarchy of {issue}, so its parent is unknown"
            )));
        }
        Ok(match item.parent {
            None => Parent::None,
            Some(parent) if parent == self.epic_id(epic).await? => Parent::This,
            Some(_) => Parent::Other,
        })
    }

    async fn comments(&self, target: &str) -> Result<Vec<Comment>, Failure> {
        self.notes(target).await
    }

    async fn post_comment(&self, target: &str, body: &str) -> Result<String, Failure> {
        let body = &public_comment(body)?;
        if target.contains('&') {
            let id = self.epic_id(target).await?;
            return self
                .client
                .create_work_item_note(id, body, self.cancellation)
                .await
                .map_err(|error| failure(&error));
        }
        let (project, iid) = issue_parts(target)?;
        let note = if target.contains('!') {
            self.client
                .create_merge_request_note(&project, iid, body, self.cancellation)
                .await
        } else {
            self.client
                .create_issue_note(&project, iid, body, self.cancellation)
                .await
        }
        .map_err(|error| match error.kind() {
            // Refused for now: no note was made.
            GitLabErrorKind::RateLimited => Failure::new(FailureKind::Rejected, error.to_string()),
            // Also GitLab's word for a request that timed out.
            GitLabErrorKind::Rejected if error.status() == Some(408) => {
                Failure::new(FailureKind::Timeout, error.to_string())
            }
            _ => failure(&error),
        })?;
        Ok(note.id.to_string())
    }

    async fn edit_comment(&self, target: &str, id: &str, body: &str) -> Result<(), Failure> {
        let body = &public_comment(body)?;
        if target.contains('&') {
            return self
                .client
                .update_work_item_note(id, body, self.cancellation)
                .await
                .map_err(|error| failure(&error));
        }
        if target.contains('!') {
            return Err(other("merge request notes are never edited"));
        }
        let (project, iid) = issue_parts(target)?;
        let note = id.parse::<u64>().map_err(other)?;
        self.client
            .update_issue_note(&project, iid, note, body, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn read_comment(&self, target: &str, id: &str) -> Result<Option<Comment>, Failure> {
        let wanted = comment_number(id).ok_or_else(|| other(format!("`{id}` is no note id")))?;
        Ok(self
            .notes(target)
            .await?
            .into_iter()
            .find(|note| comment_number(&note.id).as_deref() == Some(wanted.as_str())))
    }

    async fn delete_comment(&self, target: &str, id: &str) -> Result<(), Failure> {
        if !target.contains('&') {
            return Err(other("only an epic's notes are deleted"));
        }
        let global = if id.starts_with("gid://gitlab/") {
            id.to_owned()
        } else {
            let number =
                comment_number(id).ok_or_else(|| other(format!("`{id}` is no note id")))?;
            format!("gid://gitlab/Note/{number}")
        };
        self.client
            .destroy_work_item_note(&global, self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn read_change(&self, change: &str) -> Result<ChangeRequest, Failure> {
        self.change(change).await
    }

    async fn find_change(
        &self,
        project_path: &str,
        branch: &str,
    ) -> Result<Option<ChangeRequest>, Failure> {
        let requests = self
            .client
            .open_merge_requests_from(&project(project_path)?, branch, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let Some(request) = requests.first() else {
            return Ok(None);
        };
        let mut view = change_view(&format!("{project_path}!{}", request.iid), request);
        view.source_project = self.source_project(&project(project_path)?, request).await;
        Ok(Some(view))
    }

    async fn changes_from(&self, project_path: &str, branch: &str) -> Result<Vec<String>, Failure> {
        let requests = self
            .client
            .open_merge_requests_from(&project(project_path)?, branch, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(requests
            .iter()
            .map(|request| format!("{project_path}!{}", request.iid))
            .collect())
    }

    async fn create_change(
        &self,
        project_path: &str,
        branch: &str,
        title: &str,
        body: &str,
        draft: bool,
        labels: &[String],
    ) -> Result<ChangeRequest, Failure> {
        let path = project(project_path)?;
        let settings = self
            .client
            .project(&path, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let request = GitLabMergeRequestCreate {
            source_branch: branch.to_owned(),
            target_branch: settings.default_branch.unwrap_or_else(|| "main".to_owned()),
            title: if draft {
                format!("Draft: {title}")
            } else {
                title.to_owned()
            },
            description: Some(body.to_owned()),
            labels: labels.to_vec(),
            squash: None,
            remove_source_branch: None,
        };
        let created = self
            .client
            .create_merge_request(&path, &request, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut view = change_view(&format!("{project_path}!{}", created.iid), &created);
        view.source_project = self.source_project(&path, &created).await;
        Ok(view)
    }

    async fn diff(&self, project_path: &str, base: &str, head: &str) -> Result<Change, Failure> {
        let compare = self
            .client
            .compare(&project(project_path)?, base, head, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(compare
            .diffs
            .iter()
            .flatten()
            .map(|diff| (diff.new_path.clone(), parse_patch(&diff.diff)))
            .collect())
    }

    async fn merge_base(
        &self,
        project_path: &str,
        left: &str,
        right: &str,
    ) -> Result<Option<String>, Failure> {
        self.client
            .merge_base(&project(project_path)?, left, right, self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn raw_file(
        &self,
        project_path: &str,
        path: &str,
        git_ref: &str,
    ) -> Result<Option<Vec<u8>>, Failure> {
        self.client
            .repository_file(&project(project_path)?, path, git_ref, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .as_ref()
            .map(file_content)
            .transpose()
    }

    async fn checks(&self, project_path: &str, sha: &str) -> Result<Vec<Check>, Failure> {
        async move { self.pipeline_checks(&project(project_path)?, sha).await }.await
    }

    /// A pipeline id an earlier read gave is read again by its id, so a
    /// newer pipeline on the same commit and branch is never read in its
    /// place.
    async fn default_ci(
        &self,
        project_path: &str,
        commit: &str,
        branch: &str,
        pipeline: Option<&str>,
    ) -> Result<Option<DefaultCi>, Failure> {
        let project = project(project_path)?;
        let chosen = match pipeline {
            Some(id) => Some(
                self.client
                    .pipeline(
                        &project,
                        id.parse::<u64>().map_err(other)?,
                        self.cancellation,
                    )
                    .await
                    .map_err(|error| failure(&error))?,
            ),
            None => {
                self.default_branch_pipeline(&project, commit, branch)
                    .await?
            }
        };
        let Some(pipeline) = chosen else {
            return Ok(None);
        };
        let (checks, retries) = self.default_branch_checks(&project, pipeline.id).await?;
        Ok(Some(DefaultCi {
            pipeline: pipeline.id.to_string(),
            status: pipeline.status.as_wire().to_owned(),
            url: self.pipeline_url(&project, &pipeline),
            checks,
            retries,
            ..DefaultCi::default()
        }))
    }

    async fn landed_files(
        &self,
        project_path: &str,
        commit: &str,
        branch: &str,
    ) -> Result<Vec<ChangedFile>, Failure> {
        let project = project(project_path)?;
        let requests = self
            .client
            .commit_merge_requests(&project, commit, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let merged: Vec<(u64, Vec<String>)> = requests
            .into_iter()
            .filter(|request| {
                request.state == GitLabState::Merged && request.target_branch == branch
            })
            .map(|request| {
                let commits = [
                    request.merge_commit_sha,
                    request.squash_commit_sha,
                    request.sha,
                ];
                (request.iid, commits.into_iter().flatten().collect())
            })
            .collect();
        let diffs = match landed_change(&merged, commit) {
            Some(iid) => {
                self.client
                    .merge_request_diffs(&project, iid, self.cancellation)
                    .await
            }
            None => {
                self.client
                    .commit_diff(&project, commit, self.cancellation)
                    .await
            }
        }
        .map_err(|error| failure(&error))?;
        Ok(diffs.into_iter().map(changed_file).collect())
    }

    async fn checkout_error(
        &self,
        project_path: &str,
        job: &str,
    ) -> Result<Option<String>, Failure> {
        let job = job.parse::<u64>().map_err(other)?;
        match self
            .client
            .job_trace(&project(project_path)?, job, self.cancellation)
            .await
        {
            Ok(trace) => Ok(gitlab_checkout_error(&trace)),
            Err(error) if trace_refused(&error) => Ok(None),
            Err(error) => Err(failure(&error)),
        }
    }

    async fn gating_ci(&self, change: &str, head: &str) -> Result<Gate, Failure> {
        self.gate(change, head).await
    }

    /// GitLab's CI configuration decides ([`Self::ci_configured`]).
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls each operation as a method.
    fn ci_evidence(&self, _change: &str) -> std::future::Ready<Result<Evidence, Failure>> {
        std::future::ready(Err(Failure::new(
            FailureKind::Rejected,
            "GitLab's CI configuration decides whether a head has CI",
        )))
    }

    async fn ci_configured(&self, project_path: &str, sha: &str) -> Result<bool, Failure> {
        self.client
            .ci_configured_at(&project(project_path)?, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn ci_pipelines(&self, change: &str) -> Result<Vec<Pipeline>, Failure> {
        let (home, iid) = issue_parts(change)?;
        let pipelines = self
            .client
            .merge_request_pipelines(&home, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(pipelines
            .iter()
            .map(|pipeline| Pipeline {
                id: pipeline.id.to_string(),
                sha: pipeline.sha.clone(),
                git_ref: pipeline.git_ref.clone().unwrap_or_default(),
                created: pipeline.created_at.as_deref().and_then(parse_utc),
                url: self.pipeline_url(&home, pipeline),
            })
            .collect())
    }

    async fn start_ci(&self, change: &str) -> Result<StartResult, Failure> {
        let (home, iid) = issue_parts(change)?;
        match self
            .client
            .create_merge_request_pipeline(&home, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
        {
            GitLabPipelineStart::Created(pipeline) => Ok(StartResult::Started {
                id: pipeline.id.to_string(),
                url: self.pipeline_url(&home, &pipeline),
            }),
            GitLabPipelineStart::Refused(message) => Ok(StartResult::Refused(message)),
        }
    }

    async fn retry_job(&self, project_path: &str, job: &str) -> Result<Option<String>, Failure> {
        let job = job.parse::<u64>().map_err(other)?;
        self.client
            .retry_job(&project(project_path)?, job, self.cancellation)
            .await
            .map(|retried| Some(retried.id.to_string()))
            .map_err(|error| failure(&error))
    }

    async fn base_durations(
        &self,
        project_path: &str,
        branch: &str,
    ) -> Result<BTreeMap<String, u64>, Failure> {
        async move { self.durations(&project(project_path)?, branch).await }.await
    }

    async fn settings(&self, project_path: &str) -> Result<RepoSettings, Failure> {
        let settings = self
            .client
            .project(&project(project_path)?, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(RepoSettings {
            default_branch: settings
                .default_branch
                .clone()
                .unwrap_or_else(|| "main".to_owned()),
            methods: project_methods(&settings.merge_method),
            merge_without_checks: !settings.only_allow_merge_if_pipeline_succeeds,
            clone_url: format!("{}/{project_path}.git", self.origin()),
            squash: squash_policy(settings.squash_option.as_ref()),
        })
    }

    async fn requires_checks(&self, project_path: &str) -> Result<bool, Failure> {
        Ok(!self.settings(project_path).await?.merge_without_checks)
    }

    async fn update_branch(
        &self,
        change: &str,
        head: &str,
        may_rebase: bool,
    ) -> Result<UpdateResult, Failure> {
        self.update(change, head, may_rebase).await
    }

    async fn mark_ready(&self, change: &str) -> Result<(), Failure> {
        let (project, iid) = issue_parts(change)?;
        self.client
            .set_merge_request_draft(&project, iid, false, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn merge(
        &self,
        change: &str,
        head: &str,
        _method: MergeMethod,
        squash: Option<bool>,
    ) -> Result<MergeResult, Failure> {
        self.merge_change(change, head, false, squash).await
    }

    async fn set_squash(&self, change: &str, on: bool) -> Result<(), Failure> {
        let (project, iid) = issue_parts(change)?;
        self.client
            .set_merge_request_squash(&project, iid, on, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn rebase(
        &self,
        change: &str,
        head: &str,
        wait: RebaseWait,
    ) -> Result<RebaseResult, Failure> {
        self.rebase_change(change, head, wait).await
    }

    async fn recheck_mergeability(&self, change: &str) -> Result<(), Failure> {
        let (project, iid) = issue_parts(change)?;
        // GitLab may ignore the request; the next read says what came of it.
        let _ = self
            .client
            .merge_request_with(&project, iid, true, self.cancellation)
            .await;
        Ok(())
    }

    async fn approvals_state(&self, change: &str) -> Result<Approvals, Failure> {
        let (project, iid) = issue_parts(change)?;
        match self
            .client
            .merge_request_approvals(&project, iid, self.cancellation)
            .await
        {
            Err(error) if error.kind() != GitLabErrorKind::NotFoundOrNoAccess => {
                Err(failure(&error))
            }
            answer => Ok(approvals(answer.as_ref())),
        }
    }

    /// What `target` owes before it may merge (#9197): the keep file, the
    /// run's account's access, the project's approval rules, protections,
    /// `CODEOWNERS`, legacy approvals and merge trains on the MR's own target
    /// branch, and for an MR its state, approval state, reviewers, threads,
    /// required pipeline, and [`Self::approval_owed`].
    async fn approval_requirement(
        &self,
        target: ApprovalTarget<'_>,
    ) -> Result<Requirement, Failure> {
        self.requirement(target).await
    }

    /// GitLab's lift of its approval settings (#9198): the binding
    /// [`binding::merge_lifting_approval`] over this forge's lift primitives,
    /// with the wall clock and HUP, INT and TERM caught for the lift.
    async fn merge_lifting_approval(
        &self,
        request: LiftRequest<'_>,
    ) -> Result<LiftReport, Failure> {
        let Some(stops) = Stops::catch() else {
            return Ok(LiftReport::none("the stop signals can't be caught"));
        };
        let signalled = || stops.seen();
        let start = process_start(std::process::id());
        let run = LiftRun {
            forge: self,
            lift: self,
            settings: request.settings,
            pid: std::process::id(),
            start: start.as_deref(),
            holds: &lift_holder,
            clock: &LiftWallClock,
            signalled: &signalled,
        };
        Ok(binding::merge_lifting_approval(&run, &request).await)
    }

    /// Restore what earlier lifts left in the project
    /// ([`binding::recover`]). A stop signal doesn't cut a restore short.
    async fn recover_approvals(
        &self,
        change: &str,
        settings: &LiftSettings,
    ) -> Result<Recovery, Failure> {
        let start = process_start(std::process::id());
        let run = LiftRun {
            forge: self,
            lift: self,
            settings,
            pid: std::process::id(),
            start: start.as_deref(),
            holds: &lift_holder,
            clock: &LiftWallClock,
            signalled: &|| false,
        };
        Ok(binding::recover(&run, change).await)
    }

    /// Whether an approval is still owed: the merge request's
    /// `approvals_left` above 0. A missing approvals endpoint (a paid
    /// feature) owes nothing, as in [`Self::approvals_state`]; any other
    /// failed read is an error.
    async fn approval_owed(&self, change: &str) -> Result<bool, Failure> {
        Ok(self
            .approvals_state(change)
            .await?
            .left
            .is_some_and(|left| left > 0))
    }

    async fn source_clone(&self, change: &str) -> Result<SourceClone, Failure> {
        let (project, iid) = issue_parts(change)?;
        let request = self
            .client
            .merge_request(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let source = match request.source_project_id {
            Some(id) => self.client.project_by_id(id, self.cancellation).await,
            None => self.client.project(&project, self.cancellation).await,
        }
        .map_err(|error| failure(&error))?;
        let clone_url = source
            .http_url_to_repo
            .clone()
            .unwrap_or_else(|| format!("{}/{}.git", self.origin(), source.path_with_namespace));
        // The default-branch guard needs the real name, never a guess.
        let default_branch = source
            .default_branch
            .filter(|branch| !branch.is_empty())
            .ok_or_else(|| {
                Failure::new(
                    FailureKind::Other,
                    format!("{} names no default branch", source.path_with_namespace),
                )
            })?;
        Ok(SourceClone {
            clone_url,
            default_branch,
        })
    }

    async fn enqueue(&self, change: &str, head: &str) -> Result<MergeResult, Failure> {
        self.merge_change(change, head, true, None).await
    }

    async fn queued(&self, change: &str) -> Result<bool, Failure> {
        let (_, iid) = issue_parts(change)?;
        Ok(self.lift_read_auto_merge(change, iid).await?.set)
    }

    async fn close_change(&self, change: &str) -> Result<(), Failure> {
        let (project, iid) = issue_parts(change)?;
        self.client
            .close_merge_request(&project, iid, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn branch(&self, project_path: &str, name: &str) -> Result<Option<Branch>, Failure> {
        let path = project(project_path)?;
        match self.client.branch(&path, name, self.cancellation).await {
            Ok(branch) => {
                let settings = self
                    .client
                    .project(&path, self.cancellation)
                    .await
                    .map_err(|error| failure(&error))?;
                let untold = |what: &str| {
                    Failure::new(
                        FailureKind::Other,
                        format!("the answer for `{name}` in {project_path} does not say {what}"),
                    )
                };
                let default = settings.default_branch.filter(|name| !name.is_empty());
                Ok(Some(Branch {
                    head: branch.commit.id,
                    protected: branch
                        .protected
                        .ok_or_else(|| untold("whether it is protected"))?,
                    default: default.ok_or_else(|| untold("which branch is the default"))? == name,
                }))
            }
            Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
            Err(error) => Err(failure(&error)),
        }
    }

    async fn open_changes(&self, project_path: &str, name: &str) -> Result<OpenChanges, Failure> {
        let path = project(project_path)?;
        let home = self
            .client
            .project(&path, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let onto = self
            .client
            .open_merge_requests_onto(&path, name, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut open = OpenChanges {
            from: Vec::new(),
            onto: onto
                .iter()
                .map(|request| format!("{project_path}!{}", request.iid))
                .collect(),
            exists: None,
        };
        for request in self
            .client
            .open_merge_requests_of_source(home.id, name, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
        {
            let target = if request.project_id == home.id {
                project_path.to_owned()
            } else {
                self.client
                    .project_by_id(request.project_id, self.cancellation)
                    .await
                    .map_err(|error| failure(&error))?
                    .path_with_namespace
            };
            open.from.push(format!("{target}!{}", request.iid));
        }
        Ok(open)
    }

    /// GitLab deletes a branch wherever it points: the caller's own read just
    /// before is the only check of `_tip`.
    async fn delete_branch(
        &self,
        project_path: &str,
        name: &str,
        _tip: &str,
    ) -> Result<(), Failure> {
        self.client
            .delete_branch(&project(project_path)?, name, self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn commit_tags(&self, project_path: &str, sha: &str) -> Result<Vec<String>, Failure> {
        self.client
            .commit_tags(&project(project_path)?, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))
    }

    async fn commit_changes(&self, project_path: &str, sha: &str) -> Result<Vec<String>, Failure> {
        Ok(self
            .client
            .commit_merge_requests(&project(project_path)?, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .into_iter()
            .map(|request| format!("{project_path}!{}", request.iid))
            .collect())
    }

    async fn commit(&self, project_path: &str, sha: &str) -> Result<Commit, Failure> {
        let commit = self
            .client
            .commit(&project(project_path)?, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        commit_view(commit.id, commit.parent_ids)
    }

    async fn commits_between(
        &self,
        project_path: &str,
        from: &str,
        to: &str,
    ) -> Result<Vec<String>, Failure> {
        let compare = self
            .client
            .compare(&project(project_path)?, from, to, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        compare_commits(compare)
    }

    async fn current_user(&self) -> Result<Account, Failure> {
        cached_account(&self.account, async {
            let user = self
                .client
                .current_user(self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            if user.username.is_empty() {
                return Err(other("GET /user named no account"));
            }
            Ok(account(&user))
        })
        .await
    }

    async fn access_level(
        &self,
        project_path: &str,
        account: &Account,
    ) -> Result<AccessTier, Failure> {
        let user = account
            .id
            .parse::<u64>()
            .map_err(|_| other(format!("`{}` is no GitLab user id", account.id)))?;
        let member = self
            .client
            .member(&project(project_path)?, user, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(member.map_or(AccessTier::None, |member| access_tier(member.access_level)))
    }

    async fn list_audit_items(
        &self,
        destination: &str,
        title_prefix: &str,
        after: Option<&str>,
        rows: usize,
    ) -> Result<AuditPage, Failure> {
        let group = GitLabNamespacePath::parse(destination).map_err(other)?;
        let (rows, next) = self
            .client
            .newest_group_epics(&group, after, rows, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(AuditPage {
            items: rows
                .iter()
                .filter_map(|row| audit_item(&group, row))
                .filter(|item| item.title.starts_with(title_prefix))
                .collect(),
            next,
        })
    }

    async fn create_audit_item(
        &self,
        destination: &str,
        title: &str,
        body: &str,
    ) -> Result<(String, String), Failure> {
        let group = GitLabNamespacePath::parse(destination).map_err(other)?;
        let title = redact_issue_text_outbound(title).map_err(other)?;
        let body = redact_issue_text_outbound(body).map_err(other)?;
        let epic = self
            .client
            .create_group_epic(&group, &title, &body, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok((
            format!("{group}&{}", epic.iid),
            format!("{}/groups/{group}/-/epics/{}", self.origin(), epic.iid),
        ))
    }

    async fn comment_writers(
        &self,
        _item: &str,
        comment: &str,
    ) -> Result<(Account, Vec<Account>), Failure> {
        let note = self
            .client
            .note_edit(comment, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        // Only an explicit null says the note was never edited.
        if note.get("lastEditedAt") != Some(&Value::Null) {
            return Err(Failure::new(
                FailureKind::Other,
                "GitLab keeps only the last editor of an edited note",
            ));
        }
        let author = note.get("author").and_then(raw_account);
        Ok((
            author.ok_or_else(|| Failure::new(FailureKind::Other, "a note names no author"))?,
            Vec::new(),
        ))
    }

    async fn destination_access(
        &self,
        destination: &str,
        account: &Account,
    ) -> Result<AccessTier, Failure> {
        let user = account
            .id
            .parse::<u64>()
            .map_err(|_| other(format!("`{}` is no GitLab user id", account.id)))?;
        let group = GitLabNamespacePath::parse(destination).map_err(other)?;
        let member = self
            .client
            .group_member(&group, user, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(member.map_or(AccessTier::None, |member| access_tier(member.access_level)))
    }

    /// The editors of an epic's description. The history is checked against
    /// the last edit GitLab records: one the history misses is an error.
    async fn epic_editors(&self, epic: &str) -> Result<Vec<Account>, Failure> {
        let id = self.epic_id(epic).await?;
        let notes = self
            .client
            .work_item_history(id, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let editors = description_editors(&notes)?;
        let last = self
            .client
            .work_item_last_edit(id, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let known = last.get("lastEditedAt") == Some(&Value::Null)
            || last
                .get("lastEditedBy")
                .and_then(raw_account)
                .is_some_and(|editor| editors.contains(&editor));
        if known {
            Ok(editors)
        } else {
            Err(Failure::new(
                FailureKind::Other,
                format!("the history of {epic} misses its last edit"),
            ))
        }
    }

    async fn issue_text(&self, issue: &str) -> Result<IssueText, Failure> {
        let (project, iid) = issue_parts(issue)?;
        let (body, author, description) = self
            .client
            .work_item_text(&namespace(&project)?, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let editor = match (
            description.get("lastEditedAt"),
            description.get("lastEditedBy"),
        ) {
            (Some(Value::Null), Some(Value::Null)) => LastEditor::Never,
            (Some(_), Some(user)) => {
                raw_account(user).map_or(LastEditor::Unnamed, LastEditor::Account)
            }
            _ => return Err(other("GitLab does not say whether the issue was edited")),
        };
        Ok(IssueText {
            body,
            author: raw_account(&author),
            editor,
        })
    }

    async fn issue_editors(&self, issue: &str) -> Result<Vec<Account>, Failure> {
        if issue.contains('&') {
            return self.epic_editors(issue).await;
        }
        let (project, iid) = issue_parts(issue)?;
        let notes = self
            .client
            .issue_note_rows(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        description_editors(&notes)
    }

    async fn change_size(&self, change: &str) -> Result<Option<ChangeSize>, Failure> {
        let (project, iid) = issue_parts(change)?;
        Ok(self
            .client
            .merge_request_diff_stats(&project, iid, self.cancellation)
            .await
            .ok()
            .flatten()
            .map(|(additions, deletions)| ChangeSize {
                additions,
                deletions,
            }))
    }

    async fn issue_closure(&self, issue: &str) -> Result<IssueClosure, Failure> {
        let (project, iid) = issue_parts(issue)?;
        let item = self
            .client
            .work_item(&namespace(&project)?, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        work_item_closure(&item)
    }

    async fn repo_archived(&self, project_path: &str) -> Result<Option<bool>, Failure> {
        let path = project(project_path)?;
        let answer = self.value(&["projects", path.as_str()]).await?;
        Ok(answer.get("archived").and_then(Value::as_bool))
    }

    async fn first_parent_commits(
        &self,
        project_path: &str,
        branch: &str,
        since: i64,
        until: i64,
        _page_limit: usize,
    ) -> Result<Vec<BranchCommit>, Failure> {
        let mut commits = self
            .client
            .first_parent_commits(
                &project(project_path)?,
                branch,
                &utc_seconds(since),
                &utc_seconds(until),
                self.cancellation,
            )
            .await
            .map_err(|error| failure(&error))?
            .into_iter()
            .map(branch_commit)
            .collect::<Result<Vec<_>, _>>()?;
        commits.reverse();
        Ok(commits)
    }

    /// Every page of the commit's diff is read. A list that GitLab itself cut
    /// at its own limit on a very large diff is not detected: `whole` is true.
    async fn read_commit(&self, project_path: &str, sha: &str) -> Result<CommitRead, Failure> {
        let project = project(project_path)?;
        let commit = self
            .client
            .commit(&project, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))
            .and_then(branch_commit)?;
        // By its id: a branch may move between the two reads.
        let diffs = self
            .client
            .commit_diff(&project, &commit.sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut files = Vec::new();
        for diff in diffs {
            if diff.old_path != diff.new_path {
                files.push(diff.old_path);
            }
            files.push(diff.new_path);
        }
        Ok(CommitRead {
            commit,
            files,
            whole: true,
        })
    }
}

larch_core::impl_run_forge!(GitLabRunForge<'_>, ForgeKind::GitLab);

mod lift;

pub use lift::LiftWallClock;

#[cfg(test)]
mod pipeline_gate;
#[cfg(test)]
mod tests;
