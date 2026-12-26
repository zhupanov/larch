//! GitLab resource DTOs and open enums.
//!
//! Every GitLab enum keeps an unknown wire value as `Other(String)`: GitLab adds
//! values, and an unknown value must never be a parse error.

use super::reference::{GitLabLabelId, GitLabStatusId, GitLabWorkItemId};
use serde::Deserialize;

macro_rules! open_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Eq, Hash, PartialEq)]
        pub enum $name {
            $($variant,)+
            /// A value this larch version does not know.
            Other(String),
        }

        impl $name {
            /// Map a wire value, keeping an unknown one as `Other`.
            #[must_use]
            pub fn from_wire(value: &str) -> Self {
                match value {
                    $($wire => Self::$variant,)+
                    other => Self::Other(other.to_owned()),
                }
            }

            /// Return the wire spelling.
            #[must_use]
            pub fn as_wire(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)+
                    Self::Other(value) => value,
                }
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer).map(|value| Self::from_wire(&value))
            }
        }
    };
}

open_enum!(
    /// REST issue, merge request, and resource-state-event state.
    GitLabState {
        Opened => "opened",
        Closed => "closed",
        Merged => "merged",
        Locked => "locked",
        Reopened => "reopened",
    }
);

open_enum!(
    /// GraphQL work item state.
    GitLabWorkItemState {
        Open => "OPEN",
        Closed => "CLOSED",
    }
);

open_enum!(
    /// A merge request's `detailed_merge_status`.
    GitLabDetailedMergeStatus {
        Checking => "checking",
        Unchecked => "unchecked",
        Preparing => "preparing",
        ApprovalsSyncing => "approvals_syncing",
        Mergeable => "mergeable",
        NeedRebase => "need_rebase",
        Conflict => "conflict",
        CiMustPass => "ci_must_pass",
        CiStillRunning => "ci_still_running",
        NotApproved => "not_approved",
        RequestedChanges => "requested_changes",
        DiscussionsNotResolved => "discussions_not_resolved",
        DraftStatus => "draft_status",
        NotOpen => "not_open",
        MergeTime => "merge_time",
        MergeRequestBlocked => "merge_request_blocked",
        CommitsStatus => "commits_status",
        StatusChecksMustPass => "status_checks_must_pass",
        SecurityPolicyPipelineCheck => "security_policy_pipeline_check",
        SecurityPolicyViolations => "security_policy_violations",
        JiraAssociationMissing => "jira_association_missing",
        LockedPaths => "locked_paths",
        LockedLfsFiles => "locked_lfs_files",
        TitleRegex => "title_regex",
    }
);

/// How larch treats a `detailed_merge_status`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabMergeStatusClass {
    /// GitLab is still computing the status: poll again.
    Transient,
    /// The merge request can merge now.
    Mergeable,
    /// A known blocker someone must act on.
    Actionable,
    /// An unknown value. It counts as not mergeable.
    Unknown,
}

impl GitLabDetailedMergeStatus {
    #[must_use]
    pub const fn class(&self) -> GitLabMergeStatusClass {
        match self {
            Self::Checking | Self::Unchecked | Self::Preparing | Self::ApprovalsSyncing => {
                GitLabMergeStatusClass::Transient
            }
            Self::Mergeable => GitLabMergeStatusClass::Mergeable,
            Self::Other(_) => GitLabMergeStatusClass::Unknown,
            _ => GitLabMergeStatusClass::Actionable,
        }
    }
}

open_enum!(
    /// Pipeline and job status.
    GitLabCiStatus {
        Created => "created",
        WaitingForResource => "waiting_for_resource",
        Preparing => "preparing",
        WaitingForCallback => "waiting_for_callback",
        Pending => "pending",
        Running => "running",
        Success => "success",
        Failed => "failed",
        Canceling => "canceling",
        Canceled => "canceled",
        Skipped => "skipped",
        Manual => "manual",
        Scheduled => "scheduled",
    }
);

impl GitLabCiStatus {
    /// Return whether the status is final: success, failed, canceled, or skipped.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Success | Self::Failed | Self::Canceled | Self::Skipped
        )
    }

    /// Return whether the pipeline or job waits for a person (`manual`).
    #[must_use]
    pub const fn waits_for_person(&self) -> bool {
        matches!(self, Self::Manual)
    }
}

open_enum!(
    /// A failed job's `failure_reason`. The REST docs do not enumerate it.
    GitLabFailureReason {
        RunnerSystemFailure => "runner_system_failure",
        StuckOrTimeoutFailure => "stuck_or_timeout_failure",
        ApiFailure => "api_failure",
        SchedulerFailure => "scheduler_failure",
        DataIntegrityFailure => "data_integrity_failure",
        UnmetPrerequisites => "unmet_prerequisites",
        RunnerUnsupported => "runner_unsupported",
        ScriptFailure => "script_failure",
    }
);

/// Whether a job failure is the infrastructure's or the code's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabFailureClass {
    Infrastructure,
    Code,
}

/// Classify a job failure. Only larch's fixed infrastructure set counts as
/// infrastructure; any other value, or none, counts as code.
#[must_use]
pub const fn classify_failure_reason(reason: Option<&GitLabFailureReason>) -> GitLabFailureClass {
    match reason {
        Some(
            GitLabFailureReason::RunnerSystemFailure
            | GitLabFailureReason::StuckOrTimeoutFailure
            | GitLabFailureReason::ApiFailure
            | GitLabFailureReason::SchedulerFailure
            | GitLabFailureReason::DataIntegrityFailure
            | GitLabFailureReason::UnmetPrerequisites
            | GitLabFailureReason::RunnerUnsupported,
        ) => GitLabFailureClass::Infrastructure,
        _ => GitLabFailureClass::Code,
    }
}

open_enum!(
    /// A work item's type name.
    GitLabWorkItemType {
        Epic => "Epic",
        Issue => "Issue",
        Task => "Task",
    }
);

open_enum!(
    /// A project's `merge_method`.
    GitLabMergeMethod {
        Merge => "merge",
        RebaseMerge => "rebase_merge",
        FastForward => "ff",
    }
);

open_enum!(
    /// A project's `squash_option`.
    GitLabSquashOption {
        Never => "never",
        Always => "always",
        DefaultOn => "default_on",
        DefaultOff => "default_off",
    }
);

open_enum!(
    /// An issue link's type.
    GitLabIssueLinkType {
        RelatesTo => "relates_to",
        Blocks => "blocks",
        IsBlockedBy => "is_blocked_by",
    }
);

/// A member's numeric access level. Custom roles keep their base level.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(transparent)]
pub struct GitLabAccessLevel(pub u16);

impl GitLabAccessLevel {
    pub const MINIMAL_ACCESS: Self = Self(5);
    pub const GUEST: Self = Self(10);
    pub const PLANNER: Self = Self(15);
    pub const REPORTER: Self = Self(20);
    pub const SECURITY_MANAGER: Self = Self(25);
    pub const DEVELOPER: Self = Self(30);
    pub const MAINTAINER: Self = Self(40);
    pub const OWNER: Self = Self(50);

    /// Developer or higher can push and merge to an unprotected branch.
    /// A protected target branch's own access levels decide instead.
    #[must_use]
    pub const fn can_push_and_merge_unprotected(self) -> bool {
        self.0 >= Self::DEVELOPER.0
    }
}

/// `GET user`, and the author or approver of a note or merge request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabUser {
    pub id: u64,
    pub username: String,
}

/// `GET projects/:id/members/all/:user_id`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabMember {
    pub id: u64,
    pub username: String,
    pub access_level: GitLabAccessLevel,
}

/// `GET projects/:id`, limited to the merge and CI settings larch reads.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabProject {
    pub id: u64,
    pub path_with_namespace: String,
    #[serde(default)]
    pub default_branch: Option<String>,
    pub merge_method: GitLabMergeMethod,
    #[serde(default)]
    pub squash_option: Option<GitLabSquashOption>,
    /// The project's HTTPS clone URL.
    #[serde(default)]
    pub http_url_to_repo: Option<String>,
    #[serde(default)]
    pub only_allow_merge_if_pipeline_succeeds: bool,
    #[serde(default)]
    pub only_allow_merge_if_all_discussions_are_resolved: bool,
    /// Empty or absent means `.gitlab-ci.yml`.
    #[serde(default)]
    pub ci_config_path: Option<String>,
    #[serde(default)]
    pub auto_devops_enabled: bool,
    /// The namespace that owns the project: a group, or a user's personal namespace.
    #[serde(default)]
    pub namespace: Option<GitLabProjectNamespace>,
    /// `public`, `internal`, or `private`.
    #[serde(default)]
    pub visibility: Option<String>,
    /// Who can see the project's issues: `enabled`, `private`, or `disabled`.
    #[serde(default)]
    pub issues_access_level: Option<String>,
}

open_enum!(
    /// A namespace's `kind`.
    GitLabNamespaceKind {
        Group => "group",
        User => "user",
    }
);

/// The `namespace` of `GET projects/:id`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabProjectNamespace {
    pub full_path: String,
    pub kind: GitLabNamespaceKind,
}

/// A REST issue. Its `id` is global and not a GraphQL id; address it by `iid`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabIssue {
    pub id: u64,
    pub iid: u64,
    pub project_id: u64,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub state: GitLabState,
    #[serde(default)]
    pub labels: Vec<String>,
    pub web_url: String,
    /// The author, which GitLab always reports on a REST issue.
    #[serde(default)]
    pub author: Option<GitLabUser>,
    #[serde(default)]
    pub assignees: Vec<GitLabUser>,
    /// When the issue was closed, for a closed issue.
    #[serde(default)]
    pub closed_at: Option<String>,
    /// The RFC 3339 time of the issue's last change.
    #[serde(default)]
    pub updated_at: String,
    /// Whether only project members with at least the Planner role can see it.
    #[serde(default)]
    pub confidential: bool,
}

/// An issue or merge request note (comment).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabNote {
    pub id: u64,
    pub body: String,
    pub author: GitLabUser,
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub created_at: String,
}

/// A merge request named by a resource state event.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabResourceId {
    pub id: u64,
}

/// `GET projects/:id/issues/:iid/resource_state_events`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabStateEvent {
    pub id: u64,
    pub state: GitLabState,
    #[serde(default)]
    pub user: Option<GitLabUser>,
    #[serde(default)]
    pub source_commit: Option<String>,
    #[serde(default)]
    pub source_merge_request_id: Option<u64>,
    #[serde(default)]
    pub source_merge_request: Option<GitLabResourceId>,
}

/// What closed an issue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabCloser {
    /// A merge request's merge, by its GraphQL global id.
    MergeRequest { global_id: String },
    /// A commit pushed to the default branch.
    Commit { sha: String },
    /// A person closed it.
    Person,
}

impl GitLabStateEvent {
    /// Return what closed the issue, or `None` when this event is not a close.
    #[must_use]
    pub fn closer(&self) -> Option<GitLabCloser> {
        if self.state != GitLabState::Closed {
            return None;
        }
        let merge_request = self
            .source_merge_request_id
            .or_else(|| self.source_merge_request.map(|source| source.id));
        Some(match (merge_request, self.source_commit.as_deref()) {
            (Some(id), _) => GitLabCloser::MergeRequest {
                global_id: super::reference::merge_request_global_id(id),
            },
            (None, Some(sha)) if !sha.is_empty() => GitLabCloser::Commit {
                sha: sha.to_owned(),
            },
            (None, _) => GitLabCloser::Person,
        })
    }
}

/// An issue linked to another, as `GET .../links` lists it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabLinkedIssue {
    pub id: u64,
    pub iid: u64,
    pub project_id: u64,
    pub issue_link_id: u64,
    pub link_type: GitLabIssueLinkType,
}

/// A pipeline: a merge request's `head_pipeline`, or a `pipelines?sha=` row.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabPipeline {
    pub id: u64,
    /// Empty when GitLab gives no SHA.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub sha: String,
    #[serde(rename = "ref", default)]
    pub git_ref: Option<String>,
    pub status: GitLabCiStatus,
    #[serde(default)]
    pub created_at: Option<String>,
    /// The project the pipeline runs in, when GitLab names one.
    #[serde(default)]
    pub project_id: Option<u64>,
    /// The jobs' running time in whole seconds, the queue left out.
    #[serde(default, deserialize_with = "whole_seconds")]
    pub duration: Option<u64>,
    #[serde(default)]
    pub web_url: Option<String>,
    /// What started the pipeline, such as `push` or `merge_request_event`.
    #[serde(default)]
    pub source: Option<String>,
    /// Whether the pipeline runs for a tag; GitLab gives it on a single
    /// pipeline's read, not always in a list.
    #[serde(default)]
    pub tag: Option<bool>,
}

fn null_as_empty<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// Seconds GitLab may give as an integer or a fraction; a negative or
/// non-finite value is none.
fn whole_seconds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let Some(number) = Option::<serde_json::Number>::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(number.as_u64().or_else(|| {
        let seconds = number.as_f64()?.trunc();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // Checked finite, non-negative and within u64 just before.
        (seconds.is_finite() && (0.0..1.8e19).contains(&seconds)).then_some(seconds as u64)
    }))
}

/// A commit of `GET projects/:id/repository/commits`, the list or one by its
/// id.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct GitLabCommit {
    pub id: String,
    #[serde(default)]
    pub parent_ids: Option<Vec<String>>,
    /// The committer's RFC 3339 time.
    #[serde(default)]
    pub committed_date: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// One merge request of `GET projects/:id/repository/commits/:sha/merge_requests`:
/// the fields that tell which one landed the commit.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabCommitMergeRequest {
    pub iid: u64,
    pub state: GitLabState,
    pub target_branch: String,
    /// The head commit.
    #[serde(default)]
    pub sha: Option<String>,
    #[serde(default)]
    pub merge_commit_sha: Option<String>,
    #[serde(default)]
    pub squash_commit_sha: Option<String>,
}

/// A merge request's `diff_refs`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct GitLabDiffRefs {
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub start_sha: Option<String>,
}

/// `GET projects/:id/merge_requests/:iid`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabMergeRequest {
    pub id: u64,
    pub iid: u64,
    pub project_id: u64,
    /// The project the source branch lives in; another one for a fork.
    #[serde(default)]
    pub source_project_id: Option<u64>,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub state: GitLabState,
    #[serde(default)]
    pub draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    /// The head commit.
    #[serde(default)]
    pub sha: Option<String>,
    #[serde(default)]
    pub diff_refs: Option<GitLabDiffRefs>,
    pub detailed_merge_status: GitLabDetailedMergeStatus,
    #[serde(default)]
    pub head_pipeline: Option<GitLabPipeline>,
    #[serde(default)]
    pub merge_commit_sha: Option<String>,
    #[serde(default)]
    pub squash_commit_sha: Option<String>,
    #[serde(default)]
    pub merge_error: Option<String>,
    pub web_url: String,
    /// The merge request's own squash flag.
    #[serde(default)]
    pub squash: Option<bool>,
    /// Whether GitLab will squash it on merge; newer versions only.
    #[serde(default)]
    pub squash_on_merge: Option<bool>,
    /// Given only when asked with `include_rebase_in_progress=true`.
    #[serde(default)]
    pub rebase_in_progress: Option<bool>,
}

impl GitLabMergeRequest {
    /// Return `diff_refs.base_sha`.
    #[must_use]
    pub fn base_sha(&self) -> Option<&str> {
        self.diff_refs.as_ref()?.base_sha.as_deref()
    }
}

/// `GET .../merge_requests/:iid/versions`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabMergeRequestVersion {
    pub id: u64,
    pub head_commit_sha: String,
    #[serde(default)]
    pub base_commit_sha: Option<String>,
    pub created_at: String,
}

/// One approver row of `GET .../approvals`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabApprover {
    pub user: GitLabUser,
}

/// `GET .../merge_requests/:iid/approvals`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabApprovals {
    #[serde(default)]
    pub approvals_left: u32,
    /// Whether the approval rules are met; absent on some versions.
    #[serde(default)]
    pub approved: Option<bool>,
    #[serde(default)]
    pub approved_by: Vec<GitLabApprover>,
}

/// One file diff from `.../diffs` or `repository/compare`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // mirrors GitLab's diff flags
pub struct GitLabDiff {
    pub old_path: String,
    pub new_path: String,
    #[serde(default)]
    pub new_file: bool,
    #[serde(default)]
    pub renamed_file: bool,
    #[serde(default)]
    pub deleted_file: bool,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub a_mode: Option<String>,
    #[serde(default)]
    pub b_mode: Option<String>,
    /// GitLab shows no patch for a file this large.
    #[serde(default)]
    pub too_large: bool,
    /// GitLab collapsed the file's long diff and sent no patch.
    #[serde(default)]
    pub collapsed: bool,
}

/// `GET projects/:id/repository/compare`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabCompare {
    /// Absent when GitLab sent no diffs at all.
    #[serde(default)]
    pub diffs: Option<Vec<GitLabDiff>>,
    /// The comparison timed out and its diffs are partial.
    #[serde(default)]
    pub compare_timeout: bool,
    /// The commits of `to` not in its merge base with `from`; absent when
    /// GitLab sent no list.
    #[serde(default)]
    pub commits: Option<Vec<GitLabCommit>>,
}

/// `GET projects/:id/repository/files/:path?ref=`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabRepositoryFile {
    #[serde(default)]
    pub blob_id: Option<String>,
    #[serde(default)]
    pub encoding: Option<String>,
    #[serde(default)]
    pub content: String,
}

/// A CI job.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabJob {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub stage: Option<String>,
    pub status: GitLabCiStatus,
    #[serde(default)]
    pub failure_reason: Option<GitLabFailureReason>,
    #[serde(default)]
    pub allow_failure: bool,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub web_url: Option<String>,
}

/// A bridge (trigger) job and the child pipeline it started.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabBridge {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub stage: Option<String>,
    pub status: GitLabCiStatus,
    #[serde(default)]
    pub failure_reason: Option<GitLabFailureReason>,
    #[serde(default)]
    pub allow_failure: bool,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub downstream_pipeline: Option<GitLabDownstreamPipeline>,
}

/// The child pipeline a bridge started.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabDownstreamPipeline {
    pub id: u64,
    /// The project it runs in, which its id alone does not tell.
    #[serde(default)]
    pub project_id: Option<u64>,
    /// Empty when GitLab gives no SHA.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub sha: String,
    /// `None` when GitLab gives no status.
    #[serde(default)]
    pub status: Option<GitLabCiStatus>,
    #[serde(default)]
    pub web_url: Option<String>,
}

/// A commit named by a branch.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabCommitId {
    pub id: String,
}

/// `GET projects/:id/repository/branches/:branch`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabBranch {
    pub name: String,
    /// `None` when the answer does not say.
    #[serde(default)]
    pub protected: Option<bool>,
    pub commit: GitLabCommitId,
}

/// One entry of a protected branch's push or merge access levels.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabBranchAccess {
    #[serde(default)]
    pub access_level: Option<GitLabAccessLevel>,
    #[serde(default)]
    pub user_id: Option<u64>,
    #[serde(default)]
    pub group_id: Option<u64>,
}

/// `GET projects/:id/protected_branches/:name`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabProtectedBranch {
    pub name: String,
    #[serde(default)]
    pub push_access_levels: Vec<GitLabBranchAccess>,
    #[serde(default)]
    pub merge_access_levels: Vec<GitLabBranchAccess>,
}

/// One row of `repository/commits/:sha/refs`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct GitLabCommitRef {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
}

/// A work item status, as the top-level group lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabStatus {
    pub id: GitLabStatusId,
    pub name: String,
}

/// A label on a work item, from its labels widget.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabLabel {
    pub id: GitLabLabelId,
    pub title: String,
}

/// A work item (epic, issue, task). Widgets are detected, never assumed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabWorkItem {
    pub id: GitLabWorkItemId,
    pub iid: u64,
    pub title: String,
    pub state: GitLabWorkItemState,
    /// The RFC 3339 time of the item's last change, as GitLab reports it.
    pub updated_at: String,
    /// The RFC 3339 time a closed item was closed.
    pub closed_at: Option<String>,
    /// Whether only members with at least the Planner role can see it.
    pub confidential: bool,
    pub work_item_type: GitLabWorkItemType,
    /// The full reference, such as `group/project#3` or `group&5`.
    pub reference: Option<String>,
    /// `None` when the item has no description widget.
    pub description: Option<String>,
    /// Whether the item has the status widget. Without it, fall back to labels.
    pub has_status_widget: bool,
    pub status: Option<GitLabStatus>,
    /// Whether the item has the hierarchy widget.
    pub has_hierarchy_widget: bool,
    pub parent: Option<GitLabWorkItemId>,
    /// `None` when the item has no labels widget.
    pub labels: Option<Vec<GitLabLabel>>,
    /// Why the widgets GitLab returned cannot prove what the item holds, when
    /// one is incomplete or repeated. A read that decides no write ignores it.
    pub evidence_gap: Option<&'static str>,
}

/// One child from a work item's hierarchy widget: an issue in any project
/// under the group, or a child epic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabWorkItemChild {
    pub id: GitLabWorkItemId,
    pub iid: u64,
    pub state: GitLabWorkItemState,
    pub reference: String,
    pub work_item_type: GitLabWorkItemType,
    pub has_status_widget: bool,
    pub status: Option<GitLabStatus>,
}

/// One link from a work item's linked items widget, as seen from that item:
/// `is_blocked_by` names an item that blocks it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabLinkedWorkItem {
    pub link_type: GitLabIssueLinkType,
    /// `None` when GitLab hides the linked item from the caller.
    pub work_item: Option<GitLabWorkItemChild>,
}

/// What a group may hold, as GitLab reports the group's available features.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GitLabEpicCapabilities {
    /// The group can hold epics.
    pub epics: bool,
    /// Work items in the group can block one another.
    pub blocking_links: bool,
}

/// `stateEvent` of a work item update.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabStateEventInput {
    Close,
    Reopen,
}

/// A `workItemUpdate` request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabWorkItemUpdate {
    pub id: GitLabWorkItemId,
    pub title: Option<String>,
    pub description: Option<String>,
    pub state_event: Option<GitLabStateEventInput>,
    /// `Some(None)` detaches the item from its parent.
    pub parent: Option<Option<GitLabWorkItemId>>,
    pub status: Option<GitLabStatusId>,
    /// Labels to add and remove through the labels widget. Other labels stay.
    pub add_labels: Vec<GitLabLabelId>,
    pub remove_labels: Vec<GitLabLabelId>,
}

impl GitLabWorkItemUpdate {
    /// An update that changes nothing yet.
    #[must_use]
    pub const fn new(id: GitLabWorkItemId) -> Self {
        Self {
            id,
            title: None,
            description: None,
            state_event: None,
            parent: None,
            status: None,
            add_labels: Vec::new(),
            remove_labels: Vec::new(),
        }
    }

    /// Return why the update cannot be sent, if it cannot.
    ///
    /// A status write can itself close or reopen the item, so a status and a
    /// `stateEvent` are never sent together.
    #[must_use]
    pub fn invalid_reason(&self) -> Option<&'static str> {
        if self.state_event.is_some() && self.status.is_some() {
            return Some("a work item update must not send both stateEvent and a status");
        }
        if let Some(title) = &self.title
            && title.trim().is_empty()
        {
            return Some("a work item title must not be empty");
        }
        if self.title.is_none()
            && self.description.is_none()
            && self.state_event.is_none()
            && self.parent.is_none()
            && self.status.is_none()
            && self.add_labels.is_empty()
            && self.remove_labels.is_empty()
        {
            return Some("a work item update must change at least one field");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_enums_keep_unknown_values() {
        let status: GitLabDetailedMergeStatus =
            serde_json::from_str("\"brand_new_status\"").expect("unknown value parses");
        assert_eq!(
            status,
            GitLabDetailedMergeStatus::Other("brand_new_status".to_owned())
        );
        assert_eq!(status.as_wire(), "brand_new_status");
        assert_eq!(status.class(), GitLabMergeStatusClass::Unknown);
        assert_eq!(GitLabCiStatus::from_wire("success").as_wire(), "success");
        assert_eq!(
            GitLabWorkItemType::from_wire("Objective"),
            GitLabWorkItemType::Other("Objective".to_owned())
        );
        assert_eq!(
            GitLabMergeMethod::from_wire("ff"),
            GitLabMergeMethod::FastForward
        );
        assert_eq!(
            GitLabSquashOption::from_wire("default_on").as_wire(),
            "default_on"
        );
        assert_eq!(GitLabIssueLinkType::Blocks.as_wire(), "blocks");
        assert_eq!(
            GitLabWorkItemState::from_wire("OPEN"),
            GitLabWorkItemState::Open
        );
        assert_eq!(GitLabState::Reopened.as_wire(), "reopened");
    }

    #[test]
    fn merge_status_classes_follow_the_documented_sets() {
        for transient in ["checking", "unchecked", "preparing", "approvals_syncing"] {
            assert_eq!(
                GitLabDetailedMergeStatus::from_wire(transient).class(),
                GitLabMergeStatusClass::Transient
            );
        }
        assert_eq!(
            GitLabDetailedMergeStatus::Mergeable.class(),
            GitLabMergeStatusClass::Mergeable
        );
        for actionable in [
            "need_rebase",
            "conflict",
            "ci_must_pass",
            "ci_still_running",
            "not_approved",
            "requested_changes",
            "discussions_not_resolved",
            "draft_status",
            "not_open",
            "merge_time",
            "merge_request_blocked",
            "commits_status",
            "status_checks_must_pass",
            "security_policy_pipeline_check",
            "security_policy_violations",
            "jira_association_missing",
            "locked_paths",
            "locked_lfs_files",
            "title_regex",
        ] {
            let status = GitLabDetailedMergeStatus::from_wire(actionable);
            assert_eq!(status.as_wire(), actionable);
            assert_eq!(
                status.class(),
                GitLabMergeStatusClass::Actionable,
                "{actionable}"
            );
        }
    }

    #[test]
    fn ci_statuses_and_failure_reasons_classify() {
        for terminal in ["success", "failed", "canceled", "skipped"] {
            assert!(GitLabCiStatus::from_wire(terminal).is_terminal());
        }
        for waiting in [
            "created",
            "waiting_for_resource",
            "preparing",
            "waiting_for_callback",
            "pending",
            "running",
            "canceling",
            "manual",
            "scheduled",
            "new_status",
        ] {
            assert!(
                !GitLabCiStatus::from_wire(waiting).is_terminal(),
                "{waiting}"
            );
        }
        assert!(GitLabCiStatus::Manual.waits_for_person());
        assert!(!GitLabCiStatus::Running.waits_for_person());
        for infrastructure in [
            "runner_system_failure",
            "stuck_or_timeout_failure",
            "api_failure",
            "scheduler_failure",
            "data_integrity_failure",
            "unmet_prerequisites",
            "runner_unsupported",
        ] {
            assert_eq!(
                classify_failure_reason(Some(&GitLabFailureReason::from_wire(infrastructure))),
                GitLabFailureClass::Infrastructure
            );
        }
        assert_eq!(
            classify_failure_reason(Some(&GitLabFailureReason::ScriptFailure)),
            GitLabFailureClass::Code
        );
        assert_eq!(
            classify_failure_reason(Some(&GitLabFailureReason::from_wire("unknown_failure"))),
            GitLabFailureClass::Code
        );
        assert_eq!(classify_failure_reason(None), GitLabFailureClass::Code);
    }

    #[test]
    fn state_events_name_what_closed_an_issue() {
        let event = |json: &str| -> GitLabStateEvent { serde_json::from_str(json).expect("event") };
        assert_eq!(
            event(r#"{"id":1,"state":"closed","source_merge_request_id":77}"#).closer(),
            Some(GitLabCloser::MergeRequest {
                global_id: "gid://gitlab/MergeRequest/77".to_owned()
            })
        );
        assert_eq!(
            event(r#"{"id":2,"state":"closed","source_merge_request":{"id":78}}"#).closer(),
            Some(GitLabCloser::MergeRequest {
                global_id: "gid://gitlab/MergeRequest/78".to_owned()
            })
        );
        assert_eq!(
            event(r#"{"id":3,"state":"closed","source_commit":"abc123"}"#).closer(),
            Some(GitLabCloser::Commit {
                sha: "abc123".to_owned()
            })
        );
        assert_eq!(
            event(r#"{"id":4,"state":"closed","source_commit":"","user":{"id":1,"username":"a"}}"#)
                .closer(),
            Some(GitLabCloser::Person)
        );
        assert_eq!(event(r#"{"id":5,"state":"reopened"}"#).closer(), None);
    }

    #[test]
    fn access_levels_and_work_item_updates_validate() {
        assert!(GitLabAccessLevel::DEVELOPER.can_push_and_merge_unprotected());
        assert!(GitLabAccessLevel::OWNER.can_push_and_merge_unprotected());
        assert!(!GitLabAccessLevel::REPORTER.can_push_and_merge_unprotected());
        assert!(GitLabAccessLevel::MINIMAL_ACCESS < GitLabAccessLevel::GUEST);
        assert!(GitLabAccessLevel::PLANNER < GitLabAccessLevel::SECURITY_MANAGER);
        assert!(GitLabAccessLevel::SECURITY_MANAGER < GitLabAccessLevel::MAINTAINER);

        let id = GitLabWorkItemId::parse("gid://gitlab/WorkItem/9").expect("id");
        let empty = GitLabWorkItemUpdate::new(id);
        assert!(empty.invalid_reason().is_some());
        let mut both = GitLabWorkItemUpdate::new(id);
        both.state_event = Some(GitLabStateEventInput::Close);
        both.status = Some(GitLabStatusId::parse("gid://gitlab/Status/1").expect("status"));
        assert!(
            both.invalid_reason()
                .expect("contradiction")
                .contains("stateEvent")
        );
        let mut detach = GitLabWorkItemUpdate::new(id);
        detach.parent = Some(None);
        assert_eq!(detach.invalid_reason(), None);

        let merge_request: GitLabMergeRequest = serde_json::from_str(
            r#"{"id":1,"iid":2,"project_id":3,"title":"t","state":"opened","source_branch":"a",
                "target_branch":"main","sha":"h","diff_refs":{"base_sha":"b"},
                "detailed_merge_status":"mergeable","web_url":"https://x/y"}"#,
        )
        .expect("merge request");
        assert_eq!(merge_request.base_sha(), Some("b"));
    }
}
