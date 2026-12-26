//! The GitHub binding of `/implement-epic`'s `RunForge` (#9096).
//!
//! Issue titles, bodies, comments, and creation go through the issue-mutation
//! owner; everything else is a bounded REST or GraphQL exchange on the shared
//! authenticated client. A child's status is its title prefix: `[IMPLEMENTING]`
//! while in progress, `[DONE]` once closed as completed.

use super::{
    BodyError, GitHubEpicForge, IssueMutationOwner, LiveMutationRequest, OctocrabGitHubService,
    collect_capped_response,
};
use crate::approval_lift::{Stops, lift_holder, process_start};
use crate::github_actions::encode_path_segment;
use larch_core::{
    CreatedIssue, DONE_PREFIX, GitHubActionsError, GitHubActionsErrorKind, GitHubCloseReason,
    GitHubRepositoryRef, GitHubService, IMPLEMENTING_PREFIX, IssueCreateRequest,
    IssueMutationField, IssueMutationRequest, ProcessCancellation,
    epic_forge::EpicForge,
    forge::{EpicChildRef, Forge, LIST_PAGE_SIZES, smaller_page_size},
    implement_epic::{
        approvals::{
            self, ClassicProtection, GitHubBranch, GitHubChange, MergeStatus, PrState, Ruleset,
        },
        ci::{
            ChangedFile, Check, CheckState, Conclusion, Optional, Producer, RequiredCheck,
            github_action_build, github_cancelled_needs, github_checkout_error,
            github_checkout_step, github_default_infra, github_gate_step, github_infra,
            github_reported_needs, github_time_limit, inherit_infra, landed_change, mark_required,
            missing_check, require, unexplained, wall_seconds,
        },
        ci_absence::Evidence,
        first_parents::FirstParents,
        forge::{
            AccessTier, Account, ApprovalTarget, Approvals, AuditItem, AuditPage, Branch,
            BranchCommit, ChangeRequest, ChangeSize, ChangeState, Closer, Comment, Commit,
            CommitRead, DefaultCi, EpicView, Failure, FailureKind, ForgeKind, Gate, Issue,
            IssueClosure, IssueText, LastEditor, LiftReport, LiftRequest, MergeResult,
            Mergeability, OpenChanges, Parent, Pipeline, RebaseResult, RebaseWait, Recovery,
            RepoSettings, Requirement, Resolution, Review, ReviewKind, SourceClone, SquashPolicy,
            StartResult, UpdateResult, base64_content, cached_account, is_github_login,
        },
        identity::{TreeJudge, no_judge},
        landing::{Change, parse_patch},
        lift::{self, LiftPlace, LiftSettings},
        ops::ChildStatus,
        settings::MergeMethod,
        table::project_of,
        timeline::is_full_sha,
    },
    strip_lifecycle_prefix,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::{Ready, ready},
    sync::OnceLock,
    time::Duration,
};

mod absence;
mod ci_pages;
use ci_pages::{
    CiList, EntryCheck, annotation_entry, check_run_entry, default_run_entry, first_entries,
    job_entry, later_run_entry, run_entry, status_entry,
};
mod producers;
use producers::{ACTIONS_APP, JudgedRuns, classic_checks, other_checks, ruleset_checks, unnamed};
mod workflow_runs;
use workflow_runs::{
    RunChecks, newer_push, newest_runs, only_pull, run_check, run_id, unlisted_head, unlisted_heads,
};

/// What the edit history of an issue or a comment is read from.
macro_rules! edit_fields {
    () => {
        "author{login ... on User{databaseId} ... on Bot{databaseId}} createdAt userContentEdits(first:100,after:$c){pageInfo{hasNextPage endCursor} nodes{editedAt editor{login ... on User{databaseId} ... on Bot{databaseId}}}}"
    };
}

/// Pages read from a paginated list.
const PAGES: usize = 10;

/// Most pages of 100 of a project's open issues and PRs, which must be read
/// whole: GitLab's own bound, 5,000 rows.
const OPEN_ISSUE_PAGES: usize = 50;
/// The most files GitHub lists of one commit.
const COMMIT_FILES: usize = 3000;
/// The id of git's empty tree.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// The host lifts name GitHub by in their lock and count files.
const GITHUB_HOST: &str = "github.com";
/// The most sub-issues a GitHub issue may have.
pub const SUB_ISSUE_LIMIT: u64 = 100;

/// Trees read for one file, by tree-ish.
type Trees = BTreeMap<String, Value>;

/// The GitHub run forge.
pub struct GitHubRunForge<'a> {
    service: &'a OctocrabGitHubService,
    cancellation: &'a dyn ProcessCancellation,
    /// The run's account, read once.
    account: OnceLock<Account>,
    /// The wait between two tries of an approval read.
    read_poll: Duration,
    /// Compares two heads on complete trees.
    trees: TreeJudge,
}

/// The operator invoked `/implement-epic`; being given the epic is approval
/// of its plan, so its writes run in operator mode.
const AUTHORIZATION: LiveMutationRequest<'static> = LiveMutationRequest {
    context_file: None,
    operator_mode: true,
    run_id: "",
    trusted_root: None,
    test_deny: false,
};

enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

fn failure(kind: FailureKind, detail: impl Into<String>) -> Failure {
    Failure::new(kind, detail)
}

/// A 2xx answer's body, else its failure.
fn success(status: u16, value: Value, route: &str) -> Result<Value, Failure> {
    if (200..300).contains(&status) {
        Ok(value)
    } else {
        Err(status_failure(status, &value, route))
    }
}

fn status_failure(status: u16, body: &Value, route: &str) -> Failure {
    let message = body.get("message").and_then(Value::as_str).unwrap_or("");
    let kind = match status {
        401 | 403 => FailureKind::Denied,
        404 => FailureKind::NotFound,
        409 => FailureKind::Conflict,
        422 | 405 => FailureKind::Rejected,
        _ => FailureKind::Other,
    };
    failure(kind, format!("{route} returned {status}: {message}"))
}

/// An issue comment as read, with nothing read about its author's access.
fn comment_view(comment: &Value) -> Comment {
    Comment {
        id: comment
            .get("id")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .to_string(),
        author: comment
            .pointer("/user/login")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        author_id: comment
            .get("user")
            .and_then(account)
            .map_or_else(String::new, |author| author.id),
        trusted: false,
        body: text(comment, "body"),
        created_at: text(comment, "created_at"),
        // An issue's comments route holds people's comments only; its
        // events are another route.
        system: false,
    }
}

/// Split `owner/repo#n` into a repository and a number.
fn parts(reference: &str) -> Result<(GitHubRepositoryRef, u64), Failure> {
    match EpicChildRef::parse(reference, &Forge::GitHub) {
        Ok(EpicChildRef::GitHub { repository, number }) => Ok((repository, number)),
        _ => Err(failure(
            FailureKind::Rejected,
            format!("`{reference}` is no GitHub reference"),
        )),
    }
}

fn repository(project: &str) -> Result<GitHubRepositoryRef, Failure> {
    let (owner, name) = project.split_once('/').ok_or_else(|| {
        failure(
            FailureKind::Rejected,
            format!("`{project}` is no repository"),
        )
    })?;
    GitHubRepositoryRef::new(owner, name)
        .map_err(|error| failure(FailureKind::Rejected, error.to_string()))
}

fn route(repository: &GitHubRepositoryRef, rest: &str) -> String {
    format!("/repos/{}/{}/{rest}", repository.owner(), repository.name())
}

/// The file of the workflow of `run`, without the ref it was read at. One of
/// another repository's has that before it.
fn run_file(run: &Value) -> String {
    let path = text(run, "path");
    path.split('@').next().unwrap_or_default().to_owned()
}

/// The bytes of a blob's answer.
fn blob_content(blob: &Value) -> Result<Vec<u8>, Failure> {
    let content = text(blob, "content");
    if text(blob, "encoding") != "base64" {
        return Ok(content.into_bytes());
    }
    base64_content(&content)
        .ok_or_else(|| failure(FailureKind::Other, "a GitHub blob is not base64"))
}

/// A ref name as a URL path: each part percent-encoded, `/` kept (#9755).
fn ref_path(name: &str) -> String {
    name.split('/')
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// The path of the compare of two refs or commits.
fn compare_path(base: &str, head: &str) -> String {
    format!("compare/{}...{}", ref_path(base), ref_path(head))
}

/// The list of `project`'s open PRs from its own `branch`.
fn pulls_from(project: &str, branch: &str) -> String {
    let owner = project.split('/').next().unwrap_or("");
    format!(
        "/repos/{project}/pulls?state=open&head={owner}:{}",
        encode_path_segment(branch)
    )
}

/// The PRs of one page of a commit's pull requests, as references in their
/// base repository: an answer that is no list, or an entry with no number,
/// fails.
fn commit_pulls(project: &str, value: &Value) -> Result<Vec<String>, Failure> {
    let list = value.as_array().ok_or_else(|| {
        failure(
            FailureKind::Other,
            "a commit's pull requests answer is no list",
        )
    })?;
    list.iter()
        .map(|pull| {
            let number = pull.get("number").and_then(Value::as_u64).ok_or_else(|| {
                failure(FailureKind::Other, "a commit's pull request has no number")
            })?;
            let repository = pull
                .pointer("/base/repo/full_name")
                .and_then(Value::as_str)
                .unwrap_or(project);
            Ok(format!("{repository}#{number}"))
        })
        .collect()
}

/// A commit answer: exactly one object with its `sha`, and its parents' ids.
/// One with no list of parents fails, since it would read as a root.
fn commit_view(value: &Value) -> Result<Commit, Failure> {
    let object = value
        .as_object()
        .ok_or_else(|| failure(FailureKind::Other, "a commit answer is no object"))?;
    let id = object
        .get("sha")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| failure(FailureKind::Other, "a commit answer has no sha"))?;
    let parents = object
        .get("parents")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            failure(
                FailureKind::Other,
                format!("commit {id} has no list of parents"),
            )
        })?
        .iter()
        .map(|parent| {
            parent
                .get("sha")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| failure(FailureKind::Other, "a commit's parent has no sha"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Commit {
        id: id.to_owned(),
        parents,
    })
}

/// The id of a commit answer's tree, empty where it has none.
fn tree(value: &Value) -> String {
    value
        .pointer("/commit/tree/sha")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// One row of a commits list: a row with no sha, no committer time, or a
/// parent with no sha fails. So does one with no list of parents, which would
/// read as a root and end the walk early.
fn branch_commit(value: &Value) -> Result<BranchCommit, Failure> {
    let Commit { id, parents } = commit_view(value)?;
    let time = value
        .pointer("/commit/committer")
        .and_then(|committer| time(committer, "date"))
        .ok_or_else(|| {
            failure(
                FailureKind::Other,
                format!("commit {id} has no committer time"),
            )
        })?;
    Ok(BranchCommit {
        sha: id,
        time,
        parents,
        message: value
            .pointer("/commit/message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

/// Whether a REST issue is open, and how it was closed. A closed issue with
/// no `state_reason`, or another one, was closed as nothing GitHub names.
#[must_use]
pub fn issue_closure(value: &Value) -> IssueClosure {
    let open = text(value, "state") == "open";
    IssueClosure {
        open,
        closed_at: time(value, "closed_at").filter(|_| !open),
        closed_as: match text(value, "state_reason").as_str() {
            _ if open => None,
            "completed" => Some(Resolution::Completed),
            "not_planned" => Some(Resolution::NotPlanned),
            "duplicate" => Some(Resolution::Duplicate),
            _ => None,
        },
    }
}

/// One page of a comparison's commits, and its `total_commits`: an answer
/// that is no object, has no commits list, or has an entry with no sha fails.
fn compare_commits(value: &Value) -> Result<(Vec<String>, Option<usize>), Failure> {
    let object = value
        .as_object()
        .ok_or_else(|| failure(FailureKind::Other, "a comparison answer is no object"))?;
    let commits = object
        .get("commits")
        .and_then(Value::as_array)
        .ok_or_else(|| failure(FailureKind::Other, "a comparison has no commits list"))?;
    let ids = commits
        .iter()
        .map(|commit| {
            commit
                .get("sha")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| failure(FailureKind::Other, "a comparison's commit has no sha"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let total = object
        .get("total_commits")
        .and_then(Value::as_u64)
        .and_then(|total| usize::try_from(total).ok());
    Ok((ids, total))
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn time(value: &Value, key: &str) -> Option<i64> {
    larch_core::implement_epic::parse_utc(value.get(key)?.as_str()?)
}

/// A child's status from its title and state.
#[must_use]
pub fn title_status(title: &str, open: bool) -> Option<ChildStatus> {
    if !open {
        return None;
    }
    if title.starts_with(IMPLEMENTING_PREFIX) {
        Some(ChildStatus::InProgress)
    } else if title.starts_with(DONE_PREFIX) {
        None
    } else {
        Some(ChildStatus::ToDo)
    }
}

/// The title a status wants.
#[must_use]
pub fn status_title(title: &str, status: ChildStatus) -> String {
    let bare = strip_lifecycle_prefix(title);
    match status {
        ChildStatus::InProgress => format!("{IMPLEMENTING_PREFIX}{bare}"),
        ChildStatus::Done => format!("{DONE_PREFIX}{bare}"),
        ChildStatus::ToDo | ChildStatus::NotPlanned => bare.to_owned(),
    }
}

/// What a REST issue came to: a closed one by its `state_reason` (none is
/// completed), an open one by the Done title prefix.
#[must_use]
pub fn issue_resolution(title: &str, open: bool, reason: Option<&str>) -> Option<Resolution> {
    if open {
        return title
            .starts_with(DONE_PREFIX)
            .then_some(Resolution::Completed);
    }
    Some(match reason {
        None | Some("completed") => Resolution::Completed,
        Some("not_planned") => Resolution::NotPlanned,
        Some("duplicate") => Resolution::Duplicate,
        Some(_) => Resolution::Other,
    })
}

/// A refused sub-issue add, typed as the child limit when the parent, read
/// after the refusal, already has [`SUB_ISSUE_LIMIT`] sub-issues. GitHub's
/// refusal is a plain 422, so the parent's `sub_issues_summary` tells it.
#[must_use]
pub fn child_limit(refusal: Failure, parent: &Value) -> Failure {
    let total = parent
        .pointer("/sub_issues_summary/total")
        .and_then(Value::as_u64);
    if refusal.kind == FailureKind::Rejected && total.is_some_and(|total| total >= SUB_ISSUE_LIMIT)
    {
        Failure::new(FailureKind::ChildLimit, refusal.detail)
    } else {
        refusal
    }
}

/// A refused job rerun, typed as still running when GitHub's 403 says the
/// workflow run that holds the job is already running.
#[must_use]
fn still_running(refusal: Failure) -> Failure {
    if refusal.kind == FailureKind::Denied
        && refusal
            .detail
            .to_ascii_lowercase()
            .contains("already running")
    {
        Failure::new(FailureKind::StillRunning, refusal.detail)
    } else {
        refusal
    }
}

/// A refused sub-issue add, typed as another parent when GitHub's refusal
/// (`body`) says a sub-issue may only have one parent, in its message or in
/// one of its errors' messages.
#[must_use]
pub fn other_parent(refusal: Failure, body: &Value) -> Failure {
    let says = |value: &Value| {
        value
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|message| {
                message
                    .to_ascii_lowercase()
                    .contains("only have one parent")
            })
    };
    let errors = body.get("errors").and_then(Value::as_array);
    if refusal.kind == FailureKind::Rejected
        && (says(body) || errors.is_some_and(|errors| errors.iter().any(says)))
    {
        Failure::new(FailureKind::OtherParent, refusal.detail)
    } else {
        refusal
    }
}

/// The login of the actor of the last `closed` event, from an issue's
/// events oldest first.
#[must_use]
pub fn closer_login(events: &[Value]) -> Option<String> {
    events
        .iter()
        .rev()
        .find(|event| text(event, "event") == "closed")
        .and_then(|event| event.pointer("/actor/login"))
        .and_then(Value::as_str)
        .filter(|login| !login.is_empty())
        .map(str::to_owned)
}

/// Map one REST issue to the run's view.
#[must_use]
pub fn issue_view(value: &Value) -> Issue {
    let repository_url = text(value, "repository_url");
    let project = repository_url.rsplitn(3, '/').take(2).collect::<Vec<_>>();
    let reference = match project.as_slice() {
        [name, owner] => format!(
            "{owner}/{name}#{}",
            value.get("number").and_then(Value::as_u64).unwrap_or(0)
        ),
        _ => String::new(),
    };
    let open = text(value, "state") == "open";
    let title = text(value, "title");
    Issue {
        author: value.get("user").and_then(account),
        reference,
        status: title_status(&title, open),
        resolution: issue_resolution(
            &title,
            open,
            value.get("state_reason").and_then(Value::as_str),
        ),
        title,
        body: text(value, "body"),
        open,
        labels: value
            .get("labels")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |labels| {
                labels.iter().map(|label| text(label, "name")).collect()
            }),
        url: text(value, "html_url"),
    }
}

/// An account from a REST user object (`id`, `login`) or a GraphQL actor
/// (`databaseId`, `login`). `None` when the forge names no one: a null or
/// incomplete user, or the `ghost` that stands for a deleted account.
#[must_use]
pub fn account(user: &Value) -> Option<Account> {
    let login = user.get("login").and_then(Value::as_str)?;
    let id = user
        .get("id")
        .or_else(|| user.get("databaseId"))
        .and_then(Value::as_u64)?;
    (!login.is_empty() && login != "ghost").then(|| Account {
        id: id.to_string(),
        login: login.to_owned(),
    })
}

/// One row of a repository's issues list as an audit item; `None` for a pull
/// request.
fn audit_item(row: &Value) -> Option<AuditItem> {
    if row.get("pull_request").is_some() {
        return None;
    }
    let issue = issue_view(row);
    Some(AuditItem {
        reference: issue.reference,
        title: issue.title,
        open: issue.open,
        url: issue.url,
        body: issue.body,
        author: issue.author,
    })
}

/// The tier of a `collaborators/{login}/permission` answer: the higher of
/// its `role_name` and the user's permission flags. The top-level
/// `permission` field is not read: it reports the `maintain` role as `write`.
#[must_use]
pub fn permission_tier(answer: &Value) -> AccessTier {
    let role = match text(answer, "role_name").as_str() {
        "admin" => AccessTier::Admin,
        "maintain" => AccessTier::Maintain,
        "write" => AccessTier::Write,
        "triage" | "read" => AccessTier::Read,
        _ => AccessTier::None,
    };
    let flag = |name: &str| {
        answer
            .pointer(&format!("/user/permissions/{name}"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let flags = if flag("admin") {
        AccessTier::Admin
    } else if flag("maintain") {
        AccessTier::Maintain
    } else if flag("push") {
        AccessTier::Write
    } else if flag("triage") || flag("pull") {
        AccessTier::Read
    } else {
        AccessTier::None
    };
    role.max(flags)
}

/// The distinct editors of an issue's `userContentEdits` nodes, oldest edit
/// first, each once.
///
/// GitHub also keeps the issue's original body as a node, edited at the
/// issue's `created` time by its `author`. That one node is no edit, so it is
/// skipped, but only when GitHub names both accounts and they match; any
/// other node of that time is an edit.
///
/// # Errors
/// An edit whose editor GitHub does not name: the caller could never show
/// that editor to be trusted.
pub fn content_editors(
    author: Option<&Account>,
    created: &str,
    nodes: &[Value],
) -> Result<Vec<Account>, Failure> {
    let mut nodes = nodes.iter().collect::<Vec<_>>();
    if let Some(original) = nodes.iter().position(|node| {
        author.is_some()
            && text(node, "editedAt") == created
            && node.get("editor").and_then(account).as_ref() == author
    }) {
        nodes.remove(original);
    }
    nodes.sort_by_key(|node| text(node, "editedAt"));
    let mut editors: Vec<Account> = Vec::new();
    for node in nodes {
        let editor = node.get("editor").and_then(account).ok_or_else(|| {
            failure(
                FailureKind::Other,
                "an edit of the issue names no editor GitHub still knows",
            )
        })?;
        if !editors.contains(&editor) {
            editors.push(editor);
        }
    }
    Ok(editors)
}

/// The repository a PR's branch lives in; `None` when its fork was deleted.
#[must_use]
pub fn source_project(pull: &Value) -> Option<String> {
    pull.pointer("/head/repo/full_name")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A PR's size from its REST answer; `None` when either figure is missing.
#[must_use]
pub fn change_size_of(pull: &Value) -> Option<ChangeSize> {
    Some(ChangeSize {
        additions: pull.get("additions")?.as_u64()?,
        deletions: pull.get("deletions")?.as_u64()?,
    })
}

/// An issue's text from its GraphQL answer.
///
/// # Errors
/// An answer without the issue, its body, or whether it was edited.
pub fn issue_text_of(data: &Value) -> Result<IssueText, Failure> {
    let issue = data
        .pointer("/repository/issue")
        .filter(|issue| issue.is_object())
        .ok_or_else(|| failure(FailureKind::NotFound, "GitHub returned no such issue"))?;
    let body = issue
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| failure(FailureKind::Other, "the issue has no body"))?;
    let named = |key: &str| issue.get(key).and_then(account);
    // A deleted editor is null as well: only the edit's time tells the two
    // apart.
    let editor = match (issue.get("lastEditedAt"), issue.get("editor")) {
        (Some(Value::Null), Some(Value::Null)) => LastEditor::Never,
        (Some(_), Some(_)) => named("editor").map_or(LastEditor::Unnamed, LastEditor::Account),
        _ => {
            return Err(failure(
                FailureKind::Other,
                "GitHub does not say whether the issue was edited",
            ));
        }
    };
    Ok(IssueText {
        body: body.to_owned(),
        author: named("author"),
        editor,
    })
}

/// Map a PR's `mergeable_state`, review decision, and whether a review
/// thread is unresolved. An open thread is never an approval owed. A PR that
/// is behind and also owes a review reads as owing it: the change's own
/// `behind` says the rest. A blocked PR with no review decision stays pending, as in protocol 1.
#[must_use]
pub fn mergeability(state: &str, review_decision: &str, open_thread: bool) -> Mergeability {
    match (state, review_decision) {
        ("clean" | "has_hooks" | "unstable", _) => Mergeability::Clean,
        ("dirty", _) => Mergeability::Conflict,
        ("blocked" | "behind", "REVIEW_REQUIRED") => Mergeability::ReviewRequired(Review::new(
            if open_thread {
                ReviewKind::Thread
            } else {
                ReviewKind::Approval
            },
            "a review is required",
        )),
        ("blocked" | "behind", "CHANGES_REQUESTED") => {
            Mergeability::ReviewRequired(Review::new(ReviewKind::Changes, "changes were requested"))
        }
        ("behind", _) => Mergeability::Behind,
        _ => Mergeability::Pending,
    }
}

/// Whether a PR's review decision still owes a person's review: none
/// (no review is required) or `APPROVED` owes nothing; `REVIEW_REQUIRED`,
/// `CHANGES_REQUESTED` and any other decision do.
#[must_use]
pub fn review_owed(decision: Option<&str>) -> bool {
    !matches!(decision, None | Some("APPROVED"))
}

/// Whether a PR's GraphQL answer has an unresolved review thread.
#[must_use]
pub fn open_thread(data: &Value) -> bool {
    data.pointer("/repository/pullRequest/reviewThreads/nodes")
        .and_then(Value::as_array)
        .is_some_and(|threads| {
            threads
                .iter()
                .any(|thread| thread.get("isResolved").and_then(Value::as_bool) == Some(false))
        })
}

/// A repository's squash policy: GitHub squashes only when the merge's
/// method is squash.
#[must_use]
pub const fn squash_policy(squash: bool, merge: bool, rebase: bool) -> SquashPolicy {
    match (squash, merge || rebase) {
        (false, _) => SquashPolicy::Never,
        (true, false) => SquashPolicy::Always,
        (true, true) => SquashPolicy::DefaultOff,
    }
}

/// Refuse a squash flag the method contradicts; a PR has no flag of its own.
///
/// # Errors
/// A rejection for `Some(false)` with squash or `Some(true)` with another method.
pub fn check_squash(method: MergeMethod, squash: Option<bool>) -> Result<(), Failure> {
    match (method, squash) {
        (MergeMethod::Squash, Some(false)) => Err(failure(
            FailureKind::Rejected,
            "a squash merge cannot keep its commits",
        )),
        (MergeMethod::Merge | MergeMethod::Rebase, Some(true)) => Err(failure(
            FailureKind::Rejected,
            format!("a {} merge cannot squash", method.as_str()),
        )),
        _ => Ok(()),
    }
}

/// The source project of a PR's REST answer: `head.repo`.
///
/// # Errors
/// Not found when the head repository is gone; an error when it names no
/// default branch, which the default-branch guard needs.
pub fn source_clone(pull: &Value) -> Result<SourceClone, Failure> {
    let repo = pull
        .pointer("/head/repo")
        .filter(|repo| repo.is_object())
        .ok_or_else(|| failure(FailureKind::NotFound, "the PR's head repository is gone"))?;
    let default_branch = text(repo, "default_branch");
    if default_branch.is_empty() {
        return Err(failure(
            FailureKind::Other,
            "the PR's head repository names no default branch",
        ));
    }
    Ok(SourceClone {
        clone_url: text(repo, "clone_url"),
        default_branch,
    })
}

/// The failed steps and failure messages of a failed `job` whose failed step
/// is a gate's ([`github_gate_step`]), of all its `annotations`.
fn gate_report(job: &Value, annotations: &[Value]) -> Option<(Vec<String>, Vec<String>)> {
    let steps: Vec<String> = job
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|step| text(step, "conclusion") == "failure")
        .map(|step| text(step, "name"))
        .collect();
    if !steps.iter().any(|step| github_gate_step(step)) {
        return None;
    }
    let messages = annotations
        .iter()
        .filter(|annotation| text(annotation, "annotation_level") == "failure")
        .map(|annotation| text(annotation, "message"))
        .collect();
    Some((steps, messages))
}

/// The step that stopped a job: the first of its `steps` that did not pass.
fn stopped_step(steps: &[Value]) -> Option<usize> {
    steps.iter().position(|step| {
        matches!(
            text(step, "conclusion").as_str(),
            "failure" | "cancelled" | "timed_out"
        )
    })
}

/// The checkout step a `cancelled` job was stopped in ([`stopped_step`]),
/// itself `cancelled`.
fn cancelled_checkout(job: &Value) -> Option<usize> {
    if text(job, "conclusion") != "cancelled" {
        return None;
    }
    let steps = job.get("steps").and_then(Value::as_array)?;
    let stopped = stopped_step(steps)?;
    let step = &steps[stopped];
    (text(step, "conclusion") == "cancelled" && github_checkout_step(&text(step, "name")))
        .then_some(stopped)
}

/// Map one Actions job to a check, classifying an infrastructure failure.
#[must_use]
pub fn job_check(workflow: &str, job: &Value, messages: &[String]) -> Check {
    job_check_by(workflow, job, messages, false)
}

/// Map one job of the default branch's own run to a check (protocol 2's
/// `post-merge`, rule 3): a failure is infrastructure only by
/// [`github_default_infra`], so a lost runner or a `timed_out` job is not.
#[must_use]
pub fn default_job_check(workflow: &str, job: &Value, messages: &[String]) -> Check {
    job_check_by(workflow, job, messages, true)
}

/// Whether a workflow run is the default branch's own (protocol 2's
/// `post-merge`, rule 2): pushed to `branch`, never a pull request's run.
#[must_use]
pub fn default_branch_run(run: &Value, branch: &str) -> bool {
    text(run, "head_branch") == branch && text(run, "event") == "push"
}

/// The job a rerun of `old` started (protocol 2's `post-merge`, rule 3): of
/// the run's latest `jobs`, the one of the same name from a later attempt.
#[must_use]
pub fn rerun_job(old: &Value, jobs: &[Value]) -> Option<String> {
    let attempt = |job: &Value| job.get("run_attempt").and_then(Value::as_u64).unwrap_or(0);
    jobs.iter()
        .find(|job| text(job, "name") == text(old, "name") && attempt(job) > attempt(old))
        .and_then(|job| job.get("id").and_then(Value::as_u64))
        .map(|id| id.to_string())
}

/// A merged pull request into `branch` with the commits that may be the
/// one it landed: its merge (or squash) commit and its head.
#[must_use]
pub fn merged_pull(pull: &Value, branch: &str) -> Option<(u64, Vec<String>)> {
    let merged = pull.get("merged_at").is_some_and(|at| !at.is_null());
    let base = pull.pointer("/base/ref").and_then(Value::as_str) == Some(branch);
    let number = pull.get("number").and_then(Value::as_u64)?;
    (merged && base).then(|| {
        let commits = [pull.get("merge_commit_sha"), pull.pointer("/head/sha")]
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        (number, commits)
    })
}

/// One file of a pull request's or a commit's file list as a changed file
/// (protocol 2's `post-merge`, rule 6). GitHub gives no file modes, and no
/// patch for a binary or too large file.
#[must_use]
pub fn changed_file(file: &Value) -> ChangedFile {
    ChangedFile {
        path: text(file, "filename"),
        old_mode: None,
        new_mode: None,
        patch: file.get("patch").and_then(Value::as_str).map(str::to_owned),
        renamed: text(file, "status") == "renamed",
    }
}

/// The retries a workflow run already lists: its `run_attempt` less one.
#[must_use]
pub fn run_retries(run: &Value) -> u32 {
    run.get("run_attempt")
        .and_then(Value::as_u64)
        .and_then(|attempt| u32::try_from(attempt.saturating_sub(1)).ok())
        .unwrap_or(0)
}

fn job_check_by(workflow: &str, job: &Value, messages: &[String], default_branch: bool) -> Check {
    let conclusion = job
        .get("conclusion")
        .and_then(Value::as_str)
        .and_then(Conclusion::parse);
    let state = match (text(job, "status").as_str(), conclusion) {
        ("completed", Some(conclusion)) => CheckState::Done(conclusion),
        ("waiting", _) => CheckState::WaitingApproval,
        ("queued" | "pending" | "requested", _) => CheckState::Pending,
        _ => CheckState::Running,
    };
    let steps = job
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // A checkout the job's own time limit stopped counts as a failed one. Any
    // other cancelled job is judged without its messages.
    let limited = cancelled_checkout(job).filter(|_| github_time_limit(messages));
    let messages: &[String] = if conclusion == Some(Conclusion::Cancelled) && limited.is_none() {
        &[]
    } else {
        messages
    };
    // In a cancelled job only the step that stopped it can be the failed one,
    // never a cleanup that failed after a cancelled step.
    let failed = limited.or_else(|| {
        let failure = |step: &Value| text(step, "conclusion") == "failure";
        if conclusion == Some(Conclusion::Cancelled) {
            stopped_step(&steps).filter(|&index| failure(&steps[index]))
        } else {
            steps.iter().position(failure)
        }
    });
    let failed_name = failed.map(|index| text(&steps[index], "name"));
    // GitHub builds container action images right after `Set up job`, ahead
    // of every workflow step. Only a `Build ...` step in that leading block
    // is GitHub's; one after it, checkout included, is a step of the job's own.
    let lead = steps
        .iter()
        .take_while(|step| {
            let name = text(step, "name");
            name.trim().eq_ignore_ascii_case("set up job") || github_action_build(&name)
        })
        .count();
    let ran_before = failed.is_some_and(|index| {
        if failed_name.as_deref().is_some_and(github_action_build) {
            return index >= lead;
        }
        steps[..index].iter().skip(lead).any(|step| {
            let name = text(step, "name").trim().to_ascii_lowercase();
            text(step, "conclusion") == "success"
                && name != "set up job"
                && !github_checkout_step(&name)
                && !name.ends_with("checkout timing")
        })
    });
    let failure = matches!(state, CheckState::Done(conclusion) if !conclusion.passed());
    let reason = failure
        .then(|| github_infra(failed_name.as_deref(), ran_before, messages))
        .flatten()
        .map(str::to_owned);
    // On the default branch the failure reason is kept apart from whether
    // the stricter rule lets the job be retried.
    let (infra, cause) = if default_branch {
        let retryable = failure
            .then(|| {
                github_default_infra(
                    failed_name.as_deref(),
                    ran_before,
                    messages,
                    conclusion == Some(Conclusion::TimedOut),
                )
            })
            .flatten()
            .map(str::to_owned);
        let cause = if retryable.is_some() { None } else { reason };
        (retryable, cause)
    } else {
        (reason, None)
    };
    Check {
        job: job
            .get("id")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .to_string(),
        workflow: workflow.to_owned(),
        name: text(job, "name"),
        state,
        required: false,
        started: time(job, "started_at"),
        completed: time(job, "completed_at"),
        url: text(job, "html_url"),
        infra,
        cause,
        producer: Producer::App(ACTIONS_APP),
        optional: Optional::No,
    }
}

/// A job log GitHub refuses to give: not found, gone (expired), or
/// forbidden. Any other failed download is asked again.
#[must_use]
pub fn job_log_refused(error: &GitHubActionsError) -> bool {
    matches!(
        error.kind(),
        GitHubActionsErrorKind::Response | GitHubActionsErrorKind::Authorization
    ) && ["HTTP 403", "HTTP 404", "HTTP 410"]
        .iter()
        .any(|status| error.to_string().contains(status))
}

/// Map one commit status to a check.
#[must_use]
pub fn status_check(status: &Value) -> Check {
    let state = match text(status, "state").as_str() {
        "success" => CheckState::Done(Conclusion::Success),
        "failure" | "error" => CheckState::Done(Conclusion::Failure),
        _ => CheckState::Pending,
    };
    Check {
        // By its context: a provider that posts it again posts a new id.
        job: format!("status-{}", text(status, "context")),
        workflow: "status".to_owned(),
        name: text(status, "context"),
        state,
        required: false,
        started: time(status, "created_at"),
        completed: time(status, "updated_at"),
        url: text(status, "target_url"),
        infra: None,
        cause: None,
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

/// Classic branch protection from a `branches/{branch}/protection` answer,
/// with `login` the run's account; `None` when the answer says nothing of
/// whether admins are enforced, or a required check in it can't be read.
#[must_use]
pub fn classic_protection(value: &Value, login: &str) -> Option<ClassicProtection> {
    let enforce_admins = value.pointer("/enforce_admins/enabled")?.as_bool()?;
    let flag = |pointer: &str| value.pointer(pointer).and_then(Value::as_bool) == Some(true);
    let reviews = value
        .pointer("/required_pull_request_reviews/required_approving_review_count")
        .and_then(Value::as_u64)
        .map_or(0, |count| u32::try_from(count).unwrap_or(u32::MAX));
    let bypass = value
        .pointer("/required_pull_request_reviews/bypass_pull_request_allowances/users")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|user| !login.is_empty() && text(user, "login") == login);
    let checks = classic_checks(value.get("required_status_checks"))?;
    let gates = [
        "required_signatures",
        "lock_branch",
        approvals::LINEAR_HISTORY,
    ]
    .into_iter()
    .filter(|name| flag(&format!("/{name}/enabled")))
    .map(str::to_owned)
    .collect();
    Some(ClassicProtection {
        reviews,
        last_push: flag("/required_pull_request_reviews/require_last_push_approval"),
        code_owners: flag("/required_pull_request_reviews/require_code_owner_reviews"),
        enforce_admins,
        bypass,
        conversations: flag("/required_conversation_resolution/enabled"),
        checks,
        strict: flag("/required_status_checks/strict"),
        gates,
    })
}

/// Classic protection's "Require deployments to succeed", by the name the
/// ruleset rule has.
const REQUIRED_DEPLOYMENTS: &str = "required_deployments";

/// Whether a branch's classic protection requires deployments to succeed,
/// from a GraphQL answer to `ref { branchProtectionRule { requiresDeployments } }`:
/// the REST protection never says.
///
/// # Errors
/// An answer with no rule for the branch or no Boolean
/// `requiresDeployments`.
pub fn requires_deployments(data: &Value) -> Result<bool, Failure> {
    data.pointer("/repository/ref/branchProtectionRule/requiresDeployments")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            failure(
                FailureKind::Other,
                "the answer says nothing of required deployments",
            )
        })
}

/// Ruleset rule types that never gate a PR's merge into an existing
/// branch: they govern creating, deleting or force-pushing the branch, or
/// only request a review.
const UNGATED_RULES: [&str; 4] = [
    "creation",
    "deletion",
    "non_fast_forward",
    "copilot_code_review",
];

/// The rulesets of a `rules/branches/{branch}` answer, each once in the
/// order its first rule comes, named and judged for bypass by `details`
/// (each ruleset's own answer, by id). A rule of a type not read here, and
/// not in [`UNGATED_RULES`], is one of the ruleset's gates, unknown types
/// included. `None` when a rule names no ruleset, a ruleset has no answer or a
/// required check can't be read.
#[must_use]
pub fn branch_rulesets(rules: &[Value], details: &BTreeMap<u64, Value>) -> Option<Vec<Ruleset>> {
    let mut rulesets: Vec<(u64, Ruleset)> = Vec::new();
    for rule in rules {
        let id = rule.get("ruleset_id")?.as_u64()?;
        let index = if let Some(index) = rulesets.iter().position(|(seen, _)| *seen == id) {
            index
        } else {
            let detail = details.get(&id)?;
            let can_bypass = matches!(
                text(detail, "current_user_can_bypass").as_str(),
                "always" | "pull_requests_only"
            );
            rulesets.push((
                id,
                Ruleset {
                    name: text(detail, "name"),
                    can_bypass,
                    ..Ruleset::default()
                },
            ));
            rulesets.len() - 1
        };
        let ruleset = &mut rulesets[index].1;
        let flag = |name: &str| {
            rule.pointer(&format!("/parameters/{name}"))
                .and_then(Value::as_bool)
                == Some(true)
        };
        match text(rule, "type").as_str() {
            "pull_request" => {
                ruleset.pull_request = true;
                ruleset.reviews = rule
                    .pointer("/parameters/required_approving_review_count")
                    .and_then(Value::as_u64)
                    .map_or(0, |count| u32::try_from(count).unwrap_or(u32::MAX));
                ruleset.code_owners = flag("require_code_owner_review");
                ruleset.conversations = flag("required_review_thread_resolution");
                // A method larch does not know counts as not allowed.
                ruleset.merge_methods = rule
                    .pointer(&format!("/parameters/{}", approvals::ALLOWED_MERGE_METHODS))
                    .and_then(Value::as_array)
                    .map(|methods| {
                        methods
                            .iter()
                            .filter_map(|method| method.as_str().and_then(MergeMethod::parse))
                            .collect()
                    });
            }
            "merge_queue" => ruleset.merge_queue = true,
            "required_status_checks" => {
                ruleset.checks.extend(ruleset_checks(rule)?);
                ruleset.strict |= flag("strict_required_status_checks_policy");
            }
            kind if UNGATED_RULES.contains(&kind) => {}
            kind => {
                if !ruleset.gates.iter().any(|gate| gate == kind) {
                    ruleset.gates.push(kind.to_owned());
                }
            }
        }
    }
    Some(rulesets.into_iter().map(|(_, ruleset)| ruleset).collect())
}

/// A PR's merge status from its REST answer's `mergeable_state`, as the
/// approval requirement reads it: `None` while GitHub is still working it
/// out (`unknown`, or no state). `blocked` is clear here: what blocks it
/// (reviews, threads, required checks, a queue) is read on its own. A
/// state this larch version does not know is another gate.
#[must_use]
pub fn pr_merge_status(value: &Value) -> Option<MergeStatus> {
    match text(value, "mergeable_state").as_str() {
        "" | "unknown" => None,
        "dirty" => Some(MergeStatus::Conflict),
        "behind" => Some(MergeStatus::Behind),
        "clean" | "has_hooks" | "unstable" | "blocked" | "draft" => Some(MergeStatus::Clear),
        other => Some(MergeStatus::Other(other.to_owned())),
    }
}

/// Whether a branch has a merge queue, from a GraphQL answer to
/// `repository { mergeQueue(branch:) }`.
///
/// # Errors
/// An answer that names no repository or says nothing of the queue.
pub fn branch_queue(data: &Value) -> Result<bool, Failure> {
    match data.pointer("/repository/mergeQueue") {
        Some(Value::Null) => Ok(false),
        Some(queue) if queue.is_object() => Ok(true),
        _ => Err(failure(
            FailureKind::Other,
            "the answer says nothing of a merge queue",
        )),
    }
}

/// A PR's review decision and whether a review thread is open, from its
/// GraphQL answer: `None` for the threads when none of the first 100 is open
/// and more are listed.
///
/// # Errors
/// An answer that names no PR.
pub fn review_state(data: &Value) -> Result<(Option<String>, Option<bool>), Failure> {
    let pull = data
        .pointer("/repository/pullRequest")
        .filter(|pull| pull.is_object())
        .ok_or_else(|| failure(FailureKind::NotFound, "the answer names no PR"))?;
    let decision = pull
        .get("reviewDecision")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let more = pull.pointer("/reviewThreads/pageInfo/hasNextPage") != Some(&Value::Bool(false));
    let open = if open_thread(data) {
        Some(true)
    } else {
        (!more).then_some(false)
    };
    Ok((decision, open))
}

impl<'a> GitHubRunForge<'a> {
    #[must_use]
    pub const fn new(
        service: &'a OctocrabGitHubService,
        cancellation: &'a dyn ProcessCancellation,
    ) -> Self {
        Self {
            service,
            cancellation,
            account: OnceLock::new(),
            read_poll: Duration::from_secs(approvals::POLL_SECONDS),
            trees: no_judge,
        }
    }

    /// The same forge, comparing heads on complete trees with `trees`.
    #[must_use]
    pub fn with_trees(mut self, trees: TreeJudge) -> Self {
        self.trees = trees;
        self
    }

    async fn exchange(
        &self,
        method: Method,
        route: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), Failure> {
        self.exchange_capped(method, route, body)
            .await?
            .ok_or_else(|| failure(FailureKind::Other, "response too large"))
    }

    /// [`Self::exchange`], with `None` for an answer past the response cap. A
    /// body that cannot be read is a failure that names the route.
    async fn exchange_capped(
        &self,
        method: Method,
        route: &str,
        body: Option<&Value>,
    ) -> Result<Option<(u16, Value)>, Failure> {
        let client = &self.service.client;
        let limit = self.service.policy.limits().body_bytes();
        let request = async {
            let response = match method {
                Method::Get => client._get(route).await,
                Method::Post => client._post(route, body).await,
                Method::Put => client._put(route, body).await,
                Method::Patch => client._patch(route, body).await,
                Method::Delete => client._delete(route, body).await,
            }
            .map_err(|error| error.to_string())?;
            let status = response.status().as_u16();
            match collect_capped_response(response, limit).await {
                Ok(bytes) => Ok(Some((status, bytes))),
                Err(BodyError::TooLarge) => Ok(None),
                Err(BodyError::Read) => {
                    Err(format!("{route}: the response body could not be read"))
                }
            }
        };
        let Some((status, bytes)) = self
            .service
            .guard_operation(self.cancellation, request)
            .await
            .map_err(|_| failure(FailureKind::Timeout, route))?
            .map_err(|error| failure(FailureKind::Other, error))?
        else {
            return Ok(None);
        };
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        Ok(Some((status, value)))
    }

    async fn json(
        &self,
        method: Method,
        route: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failure> {
        let (status, value) = self.exchange(method, route, body).await?;
        success(status, value, route)
    }

    async fn get(&self, route: &str) -> Result<Value, Failure> {
        self.json(Method::Get, route, None).await
    }

    /// Read every page of a list route, at most `PAGES` pages of 100.
    async fn pages(&self, route: &str, key: Option<&str>) -> Result<Vec<Value>, Failure> {
        Ok(self.paged(route, key, false, PAGES).await?.0)
    }

    /// [`Self::pages`], refusing a list the page limit would cut, one whose
    /// last page read, page `PAGES`, is full, and an answer that is no list.
    async fn pages_complete(&self, route: &str, key: Option<&str>) -> Result<Vec<Value>, Failure> {
        self.pages_whole(route, key, PAGES).await
    }

    /// [`Self::pages_complete`] of at most `limit` pages.
    async fn pages_whole(
        &self,
        route: &str,
        key: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Value>, Failure> {
        let (items, cut) = self.paged(route, key, true, limit).await?;
        if cut {
            return Err(failure(
                FailureKind::Other,
                format!("{route} holds more than {} rows", limit * 100),
            ));
        }
        Ok(items)
    }

    /// Every entry of a list CI is judged by: the rows under `key`, each
    /// judged by `usable`, or a failure that says why the list is not known
    /// to be whole and readable ([`CiList::take`]).
    async fn ci_rows(
        &self,
        route: &str,
        key: &'static str,
        usable: EntryCheck,
    ) -> Result<Vec<Value>, Failure> {
        let mut list = CiList::new(key, usable);
        self.walk(route, PAGES, |paged, page, size| {
            let whole = list
                .take(page, size)
                .map_err(|why| failure(FailureKind::Other, format!("{paged}: {why}")))?;
            Ok((!whole).then_some(list.rows.len()))
        })
        .await?;
        Ok(list.rows)
    }

    /// The rows of up to `limit` pages of 100, and whether the last was full.
    /// An answer that holds no list is a failure when `strict`, else an empty
    /// page.
    async fn paged(
        &self,
        route: &str,
        key: Option<&str>,
        strict: bool,
        limit: usize,
    ) -> Result<(Vec<Value>, bool), Failure> {
        let mut items = Vec::new();
        let cut = self
            .walk(route, limit, |paged, page, size| {
                let list = key.map_or(page, |key| page.get(key).unwrap_or(&Value::Null));
                if strict && !list.is_array() {
                    return Err(failure(
                        FailureKind::Other,
                        format!("{paged}: the answer is no list"),
                    ));
                }
                let batch = list.as_array().cloned().unwrap_or_default();
                let full = batch.len() == size;
                items.extend(batch);
                Ok(full.then_some(items.len()))
            })
            .await?;
        Ok((items, cut))
    }

    /// Hand each page of a list route, its own route and its size to `take`,
    /// up to `limit` pages of 100. `take` answers the rows held so far, or
    /// `None` to end there. Whether the limit ended the walk. A page past the
    /// response cap is asked again in smaller pages ([`LIST_PAGE_SIZES`]),
    /// down to one row a page.
    async fn walk(
        &self,
        route: &str,
        limit: usize,
        mut take: impl FnMut(&str, &Value, usize) -> Result<Option<usize>, Failure> + Send,
    ) -> Result<bool, Failure> {
        let separator = if route.contains('?') { '&' } else { '?' };
        let (mut read, mut size) = (0, LIST_PAGE_SIZES[0]);
        while read < limit * LIST_PAGE_SIZES[0] {
            let page = read / size + 1;
            let paged = format!("{route}{separator}per_page={size}&page={page}");
            let Some((status, value)) = self.exchange_capped(Method::Get, &paged, None).await?
            else {
                size = smaller_page_size(size).ok_or_else(|| {
                    failure(
                        FailureKind::Other,
                        format!(
                            "{route}: row {} alone passes the {}-byte response cap",
                            read + 1,
                            self.service.policy.limits().body_bytes()
                        ),
                    )
                })?;
                continue;
            };
            let value = success(status, value, &paged)?;
            let Some(rows) = take(&paged, &value, size)? else {
                return Ok(false);
            };
            read = rows;
        }
        Ok(true)
    }

    async fn graphql(&self, query: &str, variables: Value) -> Result<Value, Failure> {
        let body = json!({"query": query, "variables": variables});
        let value = self.json(Method::Post, "/graphql", Some(&body)).await?;
        if let Some(errors) = value.get("errors") {
            return Err(failure(FailureKind::Rejected, errors.to_string()));
        }
        Ok(value.get("data").cloned().unwrap_or(Value::Null))
    }

    const fn owner(&self) -> IssueMutationOwner<'a> {
        IssueMutationOwner::new(self.service)
    }

    /// An issue's REST answer. GitHub answers 410 for a deleted issue, which is
    /// not found; a 410 of any other route stays an unnamed failure.
    async fn issue_answer(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
    ) -> Result<Value, Failure> {
        let route = route(repository, &format!("issues/{number}"));
        let (status, value) = self.exchange(Method::Get, &route, None).await?;
        success(status, value, &route).map_err(|refusal| match status {
            410 => failure(FailureKind::NotFound, refusal.detail),
            _ => refusal,
        })
    }

    async fn read_issue(&self, reference: &str) -> Result<Issue, Failure> {
        let (repository, number) = parts(reference)?;
        let value = self.issue_answer(&repository, number).await?;
        Ok(issue_view(&value))
    }

    async fn write_title(&self, reference: &str, title: &str) -> Result<(), Failure> {
        let (repository, number) = parts(reference)?;
        let snapshot = self
            .owner()
            .read_snapshot(&repository, number, self.cancellation)
            .await
            .map_err(|error| failure(FailureKind::Other, error.to_string()))?;
        if snapshot.title == title {
            return Ok(());
        }
        let request = IssueMutationRequest {
            repository,
            issue: number,
            expected_updated_at: snapshot.updated_at,
            expected_state: snapshot.state,
            fields: BTreeSet::from([IssueMutationField::Title]),
            title: Some(title.to_owned()),
            body: None,
            labels: None,
            marker: None,
            lease: None,
        };
        self.owner()
            .apply(self.cancellation, &AUTHORIZATION, &request)
            .await
            .map(|_| ())
            .map_err(|error| failure(FailureKind::Rejected, error.to_string()))
    }

    async fn set_open(
        &self,
        reference: &str,
        open: bool,
        reason: GitHubCloseReason,
    ) -> Result<(), Failure> {
        let (repository, number) = parts(reference)?;
        let current = self.read_issue(reference).await?;
        if current.open == open {
            return Ok(());
        }
        if open {
            let body = json!({"state": "open"});
            self.json(
                Method::Patch,
                &route(&repository, &format!("issues/{number}")),
                Some(&body),
            )
            .await?;
            return Ok(());
        }
        self.service
            .close_issue(&repository, number, reason, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(FailureKind::Rejected, error.to_string()))
    }

    async fn issue_id(&self, reference: &str) -> Result<u64, Failure> {
        let (repository, number) = parts(reference)?;
        let value = self
            .get(&route(&repository, &format!("issues/{number}")))
            .await?;
        value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| failure(FailureKind::Other, "the issue has no id"))
    }

    async fn change(&self, reference: &str) -> Result<(ChangeRequest, Value), Failure> {
        let (repository, number) = parts(reference)?;
        let value = self
            .get(&route(&repository, &format!("pulls/{number}")))
            .await?;
        let query = "query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){pullRequest(number:$n){reviewDecision isMergeQueueEnabled reviewThreads(first:100){nodes{isResolved}}}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "n": number});
        // A failed read fails the call: the merge queue and the review
        // decision are never guessed.
        let extra = self
            .graphql(query, variables)
            .await
            .map_err(Failure::of_related)?;
        let review = extra
            .pointer("/repository/pullRequest/reviewDecision")
            .and_then(Value::as_str)
            .unwrap_or("");
        let queue = extra
            .pointer("/repository/pullRequest/isMergeQueueEnabled")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                failure(
                    FailureKind::Other,
                    "the PR's answer says nothing of a merge queue",
                )
            })?;
        let (state, head) = state_and_head(&value)?;
        let base = value
            .pointer("/base/ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        // For an open PR, a failed compare fails the call, as does one that
        // says nothing of how far behind the head is: a stale base is never
        // guessed fresh. A merged or closed PR is not compared: its base
        // branch may be gone, and being behind matters only while it is open.
        let (behind, merge_base) = if state == ChangeState::Open {
            let compare = self
                .get(&route(&repository, &compare_path(&base, &head)))
                .await
                .map_err(Failure::of_related)?;
            let behind = compare
                .get("behind_by")
                .and_then(Value::as_u64)
                .ok_or_else(|| failure(FailureKind::Other, "the compare names no behind_by"))?
                > 0;
            // The compare is of `head` itself, so its merge base is that head's.
            let merge_base = compare
                .pointer("/merge_base_commit/sha")
                .and_then(Value::as_str)
                .map(str::to_owned);
            (behind, merge_base)
        } else {
            (false, None)
        };
        let merge_base_head = merge_base.as_ref().map(|_| head.clone());
        let status = text(&value, "mergeable_state");
        let mut mergeable = mergeability(&status, review, open_thread(&extra));
        // Only the compare says a clean PR is behind: it reads as one GitHub
        // says is behind, so as owing the review it still owes.
        if behind && mergeable == Mergeability::Clean {
            mergeable = mergeability("behind", review, open_thread(&extra));
        }
        let stale_base = behind && status != "behind";
        Ok((
            ChangeRequest {
                reference: reference.to_owned(),
                state,
                branch: value
                    .pointer("/head/ref")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                head,
                base,
                base_commit: value
                    .pointer("/base/sha")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
                merge_commit: (state == ChangeState::Merged)
                    .then(|| text(&value, "merge_commit_sha")),
                squash_commit: None,
                url: text(&value, "html_url"),
                global_id: None,
                mergeable,
                stale_base,
                behind,
                queue,
                merge_base,
                merge_base_head,
                title: text(&value, "title"),
                description: text(&value, "body"),
                squash: None,
                squash_on_merge: None,
                checking: false,
                not_ready: false,
                source_project: source_project(&value),
            },
            value,
        ))
    }

    async fn repo(&self, project: &str) -> Result<(GitHubRepositoryRef, Value), Failure> {
        let repository = repository(project)?;
        let value = self.get(&format!("/repos/{project}")).await?;
        Ok((repository, value))
    }

    /// The id of the job a rerun of `job` started: the old job's run read
    /// again for its latest jobs ([`rerun_job`]).
    async fn rerun_job_id(&self, project: &str, job: &str) -> Result<Option<String>, Failure> {
        let old = self
            .get(&format!("/repos/{project}/actions/jobs/{job}"))
            .await?;
        let run = old.get("run_id").and_then(Value::as_u64).unwrap_or(0);
        let jobs = self
            .pages(
                &format!("/repos/{project}/actions/runs/{run}/jobs"),
                Some("jobs"),
            )
            .await?;
        Ok(rerun_job(&old, &jobs))
    }

    /// Every check at `sha`, each with its producer where `required` binds
    /// its context to an app.
    async fn produced_checks(
        &self,
        project: &str,
        sha: &str,
        required: &[RequiredCheck],
    ) -> Result<Vec<Check>, Failure> {
        let repository = repository(project)?;
        let mut checks = self.observed(&repository, sha, None).await?.checks;
        self.name_producers(&repository, sha, &mut checks, required)
            .await?;
        Ok(checks)
    }

    async fn all_checks(&self, project: &str, sha: &str) -> Result<Vec<Check>, Failure> {
        let (repository, value) = self.repo(project).await?;
        let mut checks = self.observed(&repository, sha, None).await?.checks;
        let base = text(&value, "default_branch");
        let required = self.required_checks(&repository, &base).await?;
        mark_required(&mut checks, &required.checks);
        Ok(checks)
    }

    /// The default branch's own CI on `sha` (protocol 2's `post-merge`,
    /// rule 2): the jobs of the commit's runs pushed to the default branch,
    /// classified by the default-branch rule, plus the commit's statuses;
    /// each job label's retries the runs already list; and, apart, what a
    /// newer push cancelled.
    ///
    /// # Errors
    /// A failed read.
    pub async fn default_branch_checks(
        &self,
        project: &str,
        sha: &str,
    ) -> Result<DefaultCi, Failure> {
        let (repository, value) = self.repo(project).await?;
        let base = text(&value, "default_branch");
        // No run would be found to be the default branch's own.
        if base.is_empty() {
            return Err(failure(
                FailureKind::Other,
                format!("/repos/{project} names no default branch"),
            ));
        }
        let mut read = self.observed(&repository, sha, Some(&base)).await?;
        let required = self.required_checks(&repository, &base).await?;
        // No PR is left to ask about, and nothing privileged follows: the
        // branch's summary will do, but something must show it.
        let shown = match (required.refused, required.outlined) {
            (false, _) => Optional::Proven,
            (true, true) => Optional::Ordinary,
            (true, false) => Optional::No,
        };
        mark_required(&mut read.checks, &required.checks);
        for check in unnamed(&mut read.checks, &required.checks) {
            check.optional = shown;
        }
        Ok(read)
    }

    /// Every check at `sha`: the jobs of the judged workflow runs, the check
    /// runs of every other app, and the commit statuses. With a `default`
    /// branch only its own runs are judged, by its rule.
    async fn observed(
        &self,
        repository: &GitHubRepositoryRef,
        sha: &str,
        default: Option<&str>,
    ) -> Result<DefaultCi, Failure> {
        let default_branch = default.is_some();
        let usable = if default_branch {
            default_run_entry
        } else {
            run_entry
        };
        // Read before the runs, so an Actions check no judged job accounts
        // for is not one GitHub started between the two reads.
        let check_runs = self
            .ci_rows(
                &route(
                    repository,
                    &format!("commits/{sha}/check-runs?filter=latest"),
                ),
                "check_runs",
                check_run_entry,
            )
            .await?;
        let mut judged = JudgedRuns::default();
        let mut runs = self
            .ci_rows(
                &route(repository, &format!("actions/runs?head_sha={sha}")),
                "workflow_runs",
                usable,
            )
            .await?;
        if let Some(base) = default {
            runs.retain(|run| {
                let own = default_branch_run(run, base);
                if !own {
                    judged.discard(run);
                }
                own
            });
        }
        self.name_pulls(repository, &mut runs).await;
        let mut read = DefaultCi {
            workflows: runs.iter().map(run_file).collect(),
            ..DefaultCi::default()
        };
        let mut groups = Vec::new();
        let (newest, replaced) = newest_runs(runs);
        read.replaced = replaced.iter().filter_map(run_id).collect();
        for run in &replaced {
            judged.discard(run);
        }
        for run in newest {
            let group = self.run_checks(repository, run, default_branch).await?;
            judged.judge(&group);
            if default_branch {
                for check in &group.checks {
                    let entry = read.retries.entry(check.label()).or_insert(0);
                    *entry = (*entry).max(run_retries(&group.run));
                }
            }
            groups.push(group);
        }
        let mut others = other_checks(&check_runs, &judged);
        let statuses = self
            .ci_rows(
                &route(repository, &format!("commits/{sha}/status")),
                "statuses",
                status_entry,
            )
            .await?;
        others.extend(statuses.iter().map(status_check));
        // A failure of the code's own decides without the newer push.
        let decided =
            groups.iter().any(RunChecks::failed_itself) || others.iter().any(Check::failed);
        for mut group in groups {
            if let Some(base) = default
                && !decided
                && group.may_be_superseded()
                && self.superseded(repository, &group.run, base).await?
            {
                read.superseded.extend(group.supersede());
                let left = group.checks.iter().map(|check| check.job.clone());
                read.no_rerun.extend(left);
            }
            if let Some(id) = run_id(&group.run) {
                let jobs = group.checks.iter().map(|check| check.job.clone());
                read.runs.extend(jobs.map(|job| (job, id.clone())));
            }
            read.checks.extend(group.checks);
        }
        read.checks.extend(others);
        Ok(read)
    }

    /// The jobs of one workflow run as checks, and the run itself where they
    /// don't show its state.
    async fn run_checks(
        &self,
        repository: &GitHubRepositoryRef,
        run: Value,
        default_branch: bool,
    ) -> Result<RunChecks, Failure> {
        let workflow = text(&run, "name");
        let mut checks = Vec::new();
        let mut cancelled = BTreeSet::new();
        let mut gates = BTreeMap::new();
        for job in self.run_jobs(repository, &run).await? {
            let failed = text(&job, "conclusion") == "failure";
            let annotations = if failed || cancelled_checkout(&job).is_some() {
                self.annotations(repository, &job).await?
            } else {
                Vec::new()
            };
            let messages: Vec<String> = annotations
                .iter()
                .map(|annotation| text(annotation, "message"))
                .collect();
            let check = if default_branch {
                default_job_check(&workflow, &job, &messages)
            } else {
                job_check(&workflow, &job, &messages)
            };
            if failed
                && check.infra.is_none()
                && let Some((steps, messages)) = gate_report(&job, &annotations)
            {
                if let Some(needs) = github_reported_needs(&steps, &messages) {
                    gates.insert(check.job.clone(), needs);
                }
                if github_cancelled_needs(&steps, &messages) {
                    cancelled.insert(check.job.clone());
                }
            }
            checks.push(check);
        }
        inherit_infra(&mut checks, &gates);
        let own = run_check(&workflow, &run);
        if text(&run, "status") == "waiting" {
            let waits = |check: &Check| check.state == CheckState::WaitingApproval;
            if !checks.iter().any(waits) {
                let approval = json!({"id": run.get("id"), "name": "approval", "status": "waiting", "html_url": text(&run, "html_url")});
                checks.push(Check {
                    producer: Producer::Run,
                    ..job_check(&workflow, &approval, &[])
                });
            }
        } else if let Some(own) = &own
            && unexplained(&checks, own.state)
        {
            checks.push(own.clone());
        }
        cancelled.extend(
            checks
                .iter()
                .filter(|check| check.state == CheckState::Done(Conclusion::Cancelled))
                .map(|check| check.job.clone()),
        );
        Ok(RunChecks {
            run,
            checks,
            cancelled,
            own,
        })
    }

    /// The jobs of the latest attempt of a workflow `run`.
    async fn run_jobs(
        &self,
        repository: &GitHubRepositoryRef,
        run: &Value,
    ) -> Result<Vec<Value>, Failure> {
        let id = run.get("id").and_then(Value::as_u64).unwrap_or(0);
        let jobs = route(repository, &format!("actions/runs/{id}/jobs"));
        self.ci_rows(&jobs, "jobs", job_entry).await
    }

    /// Name the pull request of the runs that list none, where telling them
    /// apart needs it ([`unlisted_heads`]) and only one has their head. After
    /// a failed read they stay as they are, each judged for itself.
    async fn name_pulls(&self, repository: &GitHubRepositoryRef, runs: &mut [Value]) {
        for head in unlisted_heads(runs) {
            let pulls = route(
                repository,
                &format!("pulls?state=all&head={}", encode_path_segment(&head.1)),
            );
            let Some(number) = self
                .get(&pulls)
                .await
                .ok()
                .and_then(|pulls| only_pull(&pulls, head.0))
            else {
                continue;
            };
            for run in runs.iter_mut() {
                if unlisted_head(run).as_ref() == Some(&head) {
                    run["pull_requests"] = json!([{"number": number}]);
                }
            }
        }
    }

    /// Whether a later push to the default branch `base` started `run`'s
    /// workflow again. A `run` without what places it among them, or an
    /// answer that is not the newest runs, whole and usable, is a failed read,
    /// never a "no".
    async fn superseded(
        &self,
        repository: &GitHubRepositoryRef,
        run: &Value,
        base: &str,
    ) -> Result<bool, Failure> {
        const NEWEST: usize = 20;
        later_run_entry(run).map_err(|field| {
            let id = run_id(run).unwrap_or_default();
            let why = format!("the cancelled run {id} has no usable `{field}`");
            failure(FailureKind::Other, why)
        })?;
        let workflow = run.get("workflow_id").and_then(Value::as_u64).unwrap_or(0);
        let newest = route(
            repository,
            &format!(
                "actions/workflows/{workflow}/runs?branch={}&event=push&per_page={NEWEST}",
                encode_path_segment(base)
            ),
        );
        let answer = self.get(&newest).await?;
        let runs = first_entries(&answer, "workflow_runs", later_run_entry, NEWEST)
            .map_err(|why| failure(FailureKind::Other, format!("{newest}: {why}")))?;
        Ok(runs.iter().any(|newer| newer_push(run, newer, base)))
    }

    /// Every annotation of a failed `job`. A refused read is the forge's
    /// answer that there is none to see; any other failed read, or one that
    /// is no list, is cut short or holds an unusable entry, is a failure.
    async fn annotations(
        &self,
        repository: &GitHubRepositoryRef,
        job: &Value,
    ) -> Result<Vec<Value>, Failure> {
        let id = job.get("id").and_then(Value::as_u64).unwrap_or(0);
        let annotations = route(repository, &format!("check-runs/{id}/annotations"));
        let read = match self.pages_complete(&annotations, None).await {
            Err(error) if matches!(error.kind, FailureKind::Denied | FailureKind::NotFound) => {
                return Ok(Vec::new());
            }
            read => read?,
        };
        read.iter()
            .try_for_each(annotation_entry)
            .map_err(|field| {
                let why = format!("{annotations}: an annotation has no usable `{field}`");
                failure(FailureKind::Other, why)
            })?;
        Ok(read)
    }

    async fn durations(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<BTreeMap<String, u64>, Failure> {
        let repository = repository(project)?;
        let runs = self
            .get(&route(
                &repository,
                &format!(
                    "actions/runs?branch={}&status=success&per_page=20",
                    encode_path_segment(branch)
                ),
            ))
            .await?;
        let mut seen = BTreeSet::new();
        let mut durations = BTreeMap::new();
        for run in runs
            .get("workflow_runs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let workflow = text(run, "name");
            if !seen.insert(workflow.clone()) {
                continue;
            }
            let id = run.get("id").and_then(Value::as_u64).unwrap_or(0);
            for job in self
                .pages(
                    &route(&repository, &format!("actions/runs/{id}/jobs")),
                    Some("jobs"),
                )
                .await?
            {
                let check = job_check(&workflow, &job, &[]);
                if let (Some(started), Some(completed)) = (check.started, check.completed) {
                    durations.insert(
                        check.label(),
                        u64::try_from(completed - started).unwrap_or(0),
                    );
                }
            }
        }
        Ok(durations)
    }

    async fn merge_change(
        &self,
        reference: &str,
        head: &str,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> Result<MergeResult, Failure> {
        check_squash(method, squash)?;
        let (repository, number) = parts(reference)?;
        let body = json!({"sha": head, "merge_method": method.as_str()});
        let (status, value) = self
            .exchange(
                Method::Put,
                &route(&repository, &format!("pulls/{number}/merge")),
                Some(&body),
            )
            .await?;
        if matches!(status, 401 | 403) {
            return Err(status_failure(status, &value, "merge"));
        }
        Ok(merge_result(status, &value))
    }

    async fn update(&self, reference: &str, head: &str) -> Result<UpdateResult, Failure> {
        let (repository, number) = parts(reference)?;
        let body = json!({"expected_head_sha": head});
        let (status, value) = self
            .exchange(
                Method::Put,
                &route(&repository, &format!("pulls/{number}/update-branch")),
                Some(&body),
            )
            .await?;
        match status {
            202 => {
                for _ in 0..12 {
                    let (change, _) = self.change(reference).await?;
                    if change.head != head {
                        return Ok(UpdateResult::Updated(change.head));
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                Ok(UpdateResult::Timeout)
            }
            422 if text(&value, "message")
                .to_ascii_lowercase()
                .contains("conflict") =>
            {
                Ok(UpdateResult::Conflict)
            }
            // The PR's record can lag behind its branch, so the branch's own
            // ref says where it is.
            422 if text(&value, "message")
                .to_ascii_lowercase()
                .contains("expected head sha") =>
            {
                Ok(match self.branch_head(&repository, number).await {
                    Ok(at) if at == head => UpdateResult::Refused(format!(
                        "GitHub refused its update as not at {head}, where its branch is: ask again"
                    )),
                    Ok(at) => UpdateResult::HeadMoved(at),
                    Err(error) => UpdateResult::Refused(format!(
                        "GitHub refused its update as not at {head}, and its branch can't be read: {error}"
                    )),
                })
            }
            404 | 405 => Ok(UpdateResult::Unavailable),
            _ => Err(status_failure(status, &value, "update-branch")),
        }
    }

    /// Where a PR's branch is by its own ref, in its source project (the
    /// fork, for a fork PR).
    async fn branch_head(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
    ) -> Result<String, Failure> {
        let pull = self
            .get(&route(repository, &format!("pulls/{number}")))
            .await?;
        let part = |pointer: &str| {
            pull.pointer(pointer)
                .and_then(Value::as_str)
                .ok_or_else(|| failure(FailureKind::Other, format!("the PR names no {pointer}")))
        };
        let (project, branch) = (part("/head/repo/full_name")?, part("/head/ref")?);
        let branch = ref_path(branch);
        self.get(&format!("/repos/{project}/git/ref/heads/{branch}"))
            .await?
            .pointer("/object/sha")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| failure(FailureKind::Other, "the branch's ref names no commit"))
    }
}

/// The state and head a PR's REST answer shows. One with no known state, one
/// that contradicts itself (open and merged) or one with no full head is a
/// failed read, never a closed or merged PR.
fn state_and_head(value: &Value) -> Result<(ChangeState, String), Failure> {
    let state = match (
        text(value, "state").as_str(),
        value.get("merged").and_then(Value::as_bool),
    ) {
        ("closed", Some(true)) => ChangeState::Merged,
        ("open", None | Some(false)) => ChangeState::Open,
        ("closed", Some(false)) => ChangeState::Closed,
        _ => {
            let why = "the PR's answer shows no known state";
            return Err(failure(FailureKind::Other, why));
        }
    };
    let head = value.pointer("/head/sha").and_then(Value::as_str);
    let head = head
        .filter(|sha| is_full_sha(sha))
        .ok_or_else(|| failure(FailureKind::Other, "the PR's answer names no full head"))?;
    Ok((state, head.to_owned()))
}

/// Map an enqueue's GraphQL answer. It is refused, or denied, only when every
/// error is the mutation's own, its type says so and the mutation returned
/// nothing; GitHub's timeouts and partial answers leave the outcome open.
///
/// # Errors
/// A missing right.
pub fn enqueue_result(answer: &Value) -> Result<MergeResult, Failure> {
    let empty = Vec::new();
    let errors = match answer.get("errors") {
        None | Some(Value::Null) => &empty,
        Some(Value::Array(errors)) => errors,
        Some(other) => return Ok(MergeResult::Unknown(other.to_string())),
    };
    if errors.is_empty() {
        let entry = answer.pointer("/data/enqueuePullRequest/mergeQueueEntry");
        return Ok(if entry.is_some_and(Value::is_object) {
            MergeResult::Queued
        } else {
            MergeResult::Unknown("GitHub's answer names no queue entry".to_owned())
        });
    }
    let detail = Value::from(errors.clone()).to_string();
    let returned = answer.pointer("/data/enqueuePullRequest");
    if returned.is_some_and(|data| !data.is_null()) {
        return Ok(MergeResult::Unknown(detail));
    }
    let mut denied = false;
    for error in errors {
        let kind = text(error, "type");
        let own = error.get("path") == Some(&json!(["enqueuePullRequest"]));
        match kind.as_str() {
            "UNPROCESSABLE" | "NOT_FOUND" if own => {}
            "FORBIDDEN" | "INSUFFICIENT_SCOPES" if own => denied = true,
            _ => return Ok(MergeResult::Unknown(detail)),
        }
    }
    if denied {
        return Err(failure(FailureKind::Denied, detail));
    }
    Ok(MergeResult::Refused(detail))
}

/// Map a REST merge answer. Only `merged: true` with a full commit id is a
/// merge. A refusal's words name what it claims, a claim
/// [`settle_merge`](larch_core::implement_epic::landing::settle_merge) checks:
/// an open conversation is a thread, requested changes are changes, and a
/// review or code owner is an approval. A base that moved under the request
/// is matched first, since its message ends "Review and try the merge again."
#[must_use]
pub fn merge_result(status: u16, value: &Value) -> MergeResult {
    let message = text(value, "message");
    let lower = message.to_ascii_lowercase();
    let sha = text(value, "sha");
    let merged = value.get("merged").and_then(Value::as_bool) == Some(true);
    let answered = || format!("GitHub answered {status}: {message}");
    let review = |kind| MergeResult::ReviewRequired(Review::new(kind, message.as_str()));
    match status {
        200 if merged && is_full_sha(&sha) => MergeResult::Merged {
            commit: sha,
            squash_commit: None,
        },
        409 => MergeResult::HeadMoved,
        405 if lower.contains("already in progress") => MergeResult::Unknown(answered()),
        405 if lower.contains("base branch was modified") => MergeResult::Refused(answered()),
        405 if lower.contains("not allowed") => MergeResult::MethodNotAllowed,
        405 if lower.contains("conversation") => review(ReviewKind::Thread),
        405 if lower.contains("changes requested") => review(ReviewKind::Changes),
        405 if lower.contains("review") || lower.contains("code owner") => {
            review(ReviewKind::Approval)
        }
        408 => MergeResult::Unknown(answered()),
        400..=499 => MergeResult::Refused(answered()),
        _ => MergeResult::Unknown(answered()),
    }
}

impl GitHubRunForge<'_> {
    /// A tree as read, from the cache when read before for this file.
    /// A truncated answer is an error.
    async fn tree(
        &self,
        project: &str,
        tree_ish: &str,
        trees: &mut Trees,
    ) -> Result<Value, Failure> {
        if let Some(tree) = trees.get(tree_ish) {
            return Ok(tree.clone());
        }
        let tree = self
            .get(&format!(
                "/repos/{project}/git/trees/{}",
                ref_path(tree_ish)
            ))
            .await?;
        if tree.get("truncated").and_then(Value::as_bool) == Some(true) {
            return Err(failure(
                FailureKind::Other,
                format!("GitHub truncated the tree {tree_ish}"),
            ));
        }
        trees.insert(tree_ish.to_owned(), tree.clone());
        Ok(tree)
    }

    /// The `(mode, blob)` of `path` at `tree_ish`, walked from the root tree.
    async fn entry(
        &self,
        project: &str,
        tree_ish: &str,
        path: &str,
        trees: &mut Trees,
    ) -> Result<Option<(String, String)>, Failure> {
        let mut tree = self.tree(project, tree_ish, trees).await?;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            let found = tree
                .get("tree")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry.get("path").and_then(Value::as_str) == Some(part)
                        && (last || entry.get("type").and_then(Value::as_str) == Some("tree"))
                })
                .cloned();
            let Some(found) = found else {
                return Ok(None);
            };
            if last {
                return Ok(Some((text(&found, "mode"), text(&found, "sha"))));
            }
            tree = self.tree(project, &text(&found, "sha"), trees).await?;
        }
        Ok(None)
    }
}

/// `read`, tried up to [`approvals::TRIES`] times with `poll` between two
/// tries: the reads of an approval requirement (#9197) on either forge.
pub async fn tried<T, R>(poll: Duration, read: impl FnMut() -> R) -> Option<T>
where
    R: Future<Output = Result<T, Failure>>,
{
    settled_read(poll, read, |_| Some(()))
        .await
        .map(|(value, _)| value)
}

/// `read`, tried as [`tried`] does, read again while `settle` finds the
/// answer still being worked out.
///
/// The answer is the last one read, with what `settle` found (`None` when
/// it never settled).
pub async fn settled_read<T, S, R>(
    poll: Duration,
    read: impl FnMut() -> R,
    settle: impl Fn(&T) -> Option<S>,
) -> Option<(T, Option<S>)>
where
    R: Future<Output = Result<T, Failure>>,
{
    approvals::settled(
        read,
        || async move {
            if !poll.is_zero() {
                tokio::time::sleep(poll).await;
            }
        },
        settle,
    )
    .await
}

/// The reads of an approval requirement (#9197).
impl GitHubRunForge<'_> {
    /// Classic protection of `branch`: `None` inside when GitHub says the
    /// branch is not protected. Any other answer that is no protection, a
    /// run without admin rights included, is a failure. "Require
    /// deployments to succeed" shows only in GraphQL, so a protected branch
    /// has it read there too, as the gate `required_deployments`.
    async fn protection_of(
        &self,
        repository: &GitHubRepositoryRef,
        branch: &str,
        login: &str,
    ) -> Result<Option<ClassicProtection>, Failure> {
        let route = route(
            repository,
            &format!("branches/{}/protection", ref_path(branch)),
        );
        let (status, value) = self.exchange(Method::Get, &route, None).await?;
        if status == 404 && text(&value, "message") == "Branch not protected" {
            return Ok(None);
        }
        let value = success(status, value, &route)?;
        let mut protection = classic_protection(&value, login)
            .ok_or_else(|| failure(FailureKind::Other, format!("{route} named no protection")))?;
        let query = "query($o:String!,$r:String!,$q:String!){repository(owner:$o,name:$r){ref(qualifiedName:$q){branchProtectionRule{requiresDeployments}}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(),
            "q": format!("refs/heads/{branch}")});
        if requires_deployments(&self.graphql(query, variables).await?)? {
            protection.gates.push(REQUIRED_DEPLOYMENTS.to_owned());
        }
        Ok(Some(protection))
    }

    /// The rulesets whose rules apply to `branch`, each read for its name
    /// and whether the current user may bypass it.
    async fn rulesets_of(
        &self,
        repository: &GitHubRepositoryRef,
        branch: &str,
    ) -> Result<Vec<Ruleset>, Failure> {
        let rules = self
            .pages_complete(
                &route(repository, &format!("rules/branches/{}", ref_path(branch))),
                None,
            )
            .await?;
        let mut details = BTreeMap::new();
        for id in rules
            .iter()
            .filter_map(|rule| rule.get("ruleset_id").and_then(Value::as_u64))
        {
            if let std::collections::btree_map::Entry::Vacant(entry) = details.entry(id) {
                let detail = self
                    .get(&route(
                        repository,
                        &format!("rulesets/{id}?includes_parents=true"),
                    ))
                    .await?;
                entry.insert(detail);
            }
        }
        branch_rulesets(&rules, &details).ok_or_else(|| {
            failure(
                FailureKind::Other,
                format!("the rulesets of {branch} are unnamed"),
            )
        })
    }

    /// Whether `branch` has a merge queue, required through a ruleset or
    /// classic branch protection alike.
    async fn queue_of(
        &self,
        repository: &GitHubRepositoryRef,
        branch: &str,
    ) -> Result<bool, Failure> {
        let query = "query($o:String!,$r:String!,$b:String!){repository(owner:$o,name:$r){mergeQueue(branch:$b){id}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "b": branch});
        branch_queue(&self.graphql(query, variables).await?)
    }

    /// What the base branch `branch` of `project` holds for a lift, with
    /// `methods` the merge methods a lift's admin merge could use.
    async fn approval_branch(
        &self,
        project: &str,
        branch: &str,
        methods: &[MergeMethod],
    ) -> Result<GitHubBranch, Failure> {
        let repository = repository(project)?;
        let keep = tried(self.read_poll, || {
            self.raw_file(project, approvals::KEEP_FILE, branch)
        })
        .await
        .map(|file| file.map(|bytes| approvals::keep_reason(&bytes)));
        let me = tried(self.read_poll, || self.current_user()).await;
        let admin = match &me {
            Some(me) => tried(self.read_poll, || self.access_level(project, me))
                .await
                .map(|tier| tier == AccessTier::Admin),
            None => None,
        };
        let login = me.map_or_else(String::new, |me| me.login);
        let protection = tried(self.read_poll, || {
            self.protection_of(&repository, branch, &login)
        })
        .await;
        let rulesets = tried(self.read_poll, || self.rulesets_of(&repository, branch)).await;
        let queue = tried(self.read_poll, || self.queue_of(&repository, branch)).await;
        Ok(GitHubBranch {
            branch: branch.to_owned(),
            keep,
            admin,
            protection,
            rulesets,
            queue,
            methods: methods.to_vec(),
        })
    }

    /// Whether `head` is behind `base`, by the compare's `behind_by`.
    async fn behind_of(&self, project: &str, base: &str, head: &str) -> Result<bool, Failure> {
        let repository = repository(project)?;
        let compare = self
            .get(&route(&repository, &compare_path(base, head)))
            .await?;
        compare
            .get("behind_by")
            .and_then(Value::as_u64)
            .map(|by| by > 0)
            .ok_or_else(|| failure(FailureKind::Other, "the compare names no behind_by"))
    }

    /// The review decision and open threads of the PR `change`.
    async fn reviews_of(&self, change: &str) -> Result<(Option<String>, Option<bool>), Failure> {
        let (repository, number) = parts(change)?;
        let query = "query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){pullRequest(number:$n){reviewDecision reviewThreads(first:100){pageInfo{hasNextPage} nodes{isResolved}}}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "n": number});
        review_state(&self.graphql(query, variables).await?)
    }

    /// What the PR `change` at `head`, or a branch alone, owes before it
    /// may merge, read from the PR's own base branch.
    async fn requirement(&self, target: ApprovalTarget<'_>) -> Result<Requirement, Failure> {
        let (change, head, methods) = match target {
            ApprovalTarget::Branch {
                project,
                branch,
                methods,
            } => {
                let branch = self.approval_branch(project, branch, methods).await?;
                return Ok(approvals::github(&branch, None));
            }
            ApprovalTarget::Change {
                change,
                head,
                methods,
            } => (change, head, methods),
        };
        let project = project_of(change)
            .ok_or_else(|| failure(FailureKind::Rejected, format!("`{change}` is no PR")))?;
        let ((pull, _), merge) = settled_read(
            self.read_poll,
            || self.change(change),
            |(_, value): &(ChangeRequest, Value)| pr_merge_status(value),
        )
        .await
        .ok_or_else(|| failure(FailureKind::Other, format!("{change} could not be read")))?;
        let branch = self.approval_branch(project, &pull.base, methods).await?;
        let reviews = tried(self.read_poll, || self.reviews_of(change)).await;
        let classic = branch.protection.iter().flatten();
        let rulesets = branch.rulesets.iter().flatten();
        let required: Vec<RequiredCheck> = classic
            .flat_map(|protection| &protection.checks)
            .chain(rulesets.flat_map(|ruleset| &ruleset.checks))
            .cloned()
            .collect();
        let checks = if required.is_empty() {
            Some(Vec::new())
        } else {
            tried(self.read_poll, || {
                self.produced_checks(project, head, &required)
            })
            .await
        };
        let strict = branch
            .protection
            .iter()
            .flatten()
            .any(|protection| protection.strict)
            || branch
                .rulesets
                .iter()
                .flatten()
                .any(|ruleset| ruleset.strict);
        let behind = if strict {
            tried(self.read_poll, || self.behind_of(project, &pull.base, head)).await
        } else {
            Some(false)
        };
        let hub = GitHubChange {
            pr: PrState {
                open: pull.state == ChangeState::Open,
                draft: pull.draft,
                head: pull.head.clone(),
                merge,
            },
            changes_requested: reviews
                .as_ref()
                .map(|(decision, _)| decision.as_deref() == Some("CHANGES_REQUESTED")),
            open_threads: reviews.and_then(|(_, open)| open),
            checks,
            behind,
            approval_owed: tried(self.read_poll, || self.approval_owed(change)).await,
        };
        Ok(approvals::github(&branch, Some((&hub, head))))
    }
}

/// The `RunForge` operations, boxed by `impl_run_forge!`.
impl GitHubRunForge<'_> {
    async fn read_epic(&self, epic: &str) -> Result<EpicView, Failure> {
        let issue = self.read_issue(epic).await?;
        Ok(EpicView {
            reference: epic.to_owned(),
            title: issue.title,
            body: issue.body,
            open: issue.open,
            url: issue.url,
        })
    }

    async fn write_epic_body(&self, epic: &str, before: &str, after: &str) -> Result<(), Failure> {
        let (repository, number) = parts(epic)?;
        let owner = self.owner();
        let request = match owner
            .read_snapshot(&repository, number, self.cancellation)
            .await
        {
            Ok(snapshot) => {
                larch_core::implement_epic::forge::body_write(&snapshot, before, after)?
            }
            Err(error) => return Err(failure(FailureKind::Other, error.to_string())),
        };
        larch_core::implement_epic::forge::body_write_outcome(owner.apply(
            self.cancellation,
            &AUTHORIZATION,
            &request,
        ))
        .await
    }

    async fn epic_children(&self, epic: &str) -> Result<Vec<Issue>, Failure> {
        let (repository, number) = parts(epic)?;
        let children = self
            .pages(
                &route(&repository, &format!("issues/{number}/sub_issues")),
                None,
            )
            .await?;
        Ok(children.iter().map(issue_view).collect())
    }

    async fn add_child(&self, epic: &str, issue: &str) -> Result<(), Failure> {
        let (repository, number) = parts(epic)?;
        let id = self.issue_id(issue).await?;
        let body = json!({"sub_issue_id": id});
        let path = route(&repository, &format!("issues/{number}/sub_issues"));
        let (status, value) = self.exchange(Method::Post, &path, Some(&body)).await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        let refusal = other_parent(status_failure(status, &value, &path), &value);
        if refusal.kind != FailureKind::Rejected {
            return Err(refusal);
        }
        match self
            .get(&route(&repository, &format!("issues/{number}")))
            .await
        {
            Ok(parent) => Err(child_limit(refusal, &parent)),
            Err(_) => Err(refusal),
        }
    }

    async fn remove_child(&self, epic: &str, issue: &str) -> Result<(), Failure> {
        let (repository, number) = parts(epic)?;
        let id = self.issue_id(issue).await?;
        let body = json!({"sub_issue_id": id});
        self.json(
            Method::Delete,
            &route(&repository, &format!("issues/{number}/sub_issue")),
            Some(&body),
        )
        .await
        .map(|_| ())
    }

    async fn close_epic(&self, epic: &str) -> Result<(), Failure> {
        self.set_open(epic, false, GitHubCloseReason::Completed)
            .await
    }

    async fn set_status(&self, issue: &str, status: ChildStatus) -> Result<(), Failure> {
        let current = self.read_issue(issue).await?;
        let open = !status.is_closed();
        if open {
            self.set_open(issue, true, GitHubCloseReason::Completed)
                .await?;
        }
        self.write_title(issue, &status_title(&current.title, status))
            .await?;
        if !open {
            let reason = if status == ChildStatus::Done {
                GitHubCloseReason::Completed
            } else {
                GitHubCloseReason::NotPlanned
            };
            self.set_open(issue, false, reason).await?;
        }
        Ok(())
    }

    async fn closed_by(&self, issue: &str) -> Result<Option<Closer>, Failure> {
        let (repository, number) = parts(issue)?;
        let epic_forge = GitHubEpicForge::new(self.service, AUTHORIZATION);
        let child = EpicChildRef::GitHub {
            repository: repository.clone(),
            number,
        };
        let closer = epic_forge
            .closed_by(&child, self.cancellation)
            .await
            .map_err(|error| failure(FailureKind::Other, error.to_string()))?;
        match closer.map(Closer::from) {
            Some(Closer::Other(_)) => {
                let login = self
                    .pages(
                        &route(&repository, &format!("issues/{number}/events")),
                        None,
                    )
                    .await
                    .ok()
                    .and_then(|events| closer_login(&events));
                Ok(Some(Closer::Other(login)))
            }
            other => Ok(other),
        }
    }

    async fn create_issue(
        &self,
        project: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<String, Failure> {
        let created = self.new_issue(project, title, body, labels).await?;
        Ok(format!("{project}#{}", created.number))
    }

    /// File an issue through the issue-mutation owner.
    async fn new_issue(
        &self,
        project: &str,
        title: &str,
        body: &str,
        labels: &[String],
    ) -> Result<CreatedIssue, Failure> {
        let request = IssueCreateRequest {
            repository: repository(project)?,
            title: title.to_owned(),
            body: body.to_owned(),
            assign_authenticated_user: false,
            labels: labels.to_vec(),
        };
        self.owner()
            .create(self.cancellation, &AUTHORIZATION, &request)
            .await
            .map_err(|error| failure(FailureKind::Rejected, error.message()))
    }

    async fn create_audit_item(
        &self,
        destination: &str,
        title: &str,
        body: &str,
    ) -> Result<(String, String), Failure> {
        let created = self.new_issue(destination, title, body, &[]).await?;
        Ok((format!("{destination}#{}", created.number), created.url))
    }

    async fn find_open_issue(&self, project: &str, title: &str) -> Result<Option<String>, Failure> {
        let issues = self
            .pages(&format!("/repos/{project}/issues?state=open"), None)
            .await?;
        Ok(issues
            .iter()
            .filter(|issue| issue.get("pull_request").is_none() && text(issue, "title") == title)
            .find_map(|issue| issue.get("number").and_then(Value::as_u64))
            .map(|number| format!("{project}#{number}")))
    }

    async fn open_issues(&self, project: &str) -> Result<Vec<Issue>, Failure> {
        let list = format!("/repos/{project}/issues?state=open");
        let rows = self.pages_whole(&list, None, OPEN_ISSUE_PAGES).await?;
        // One that leaves the list during the walk moves a later row onto a
        // page already read, unseen. The second read shows that it left.
        let again: BTreeSet<String> = self
            .pages_whole(&list, None, OPEN_ISSUE_PAGES)
            .await?
            .iter()
            .map(|row| issue_view(row).reference)
            .collect();
        // An issue filed during the walk moves the rows, so one can come twice.
        let mut seen = BTreeSet::new();
        let mut issues = Vec::new();
        for row in &rows {
            let issue = issue_view(row);
            if parts(&issue.reference).is_err() {
                return Err(failure(
                    FailureKind::Other,
                    format!("an open issue of {project} has no readable reference"),
                ));
            }
            if !again.contains(&issue.reference) {
                return Err(failure(
                    FailureKind::Other,
                    format!(
                        "{} left the open issues of {project} while they were read: run it again",
                        issue.reference
                    ),
                ));
            }
            if row.get("pull_request").is_none() && seen.insert(issue.reference.clone()) {
                issues.push(issue);
            }
        }
        Ok(issues)
    }

    /// GitHub answers 404 for an issue with no parent.
    async fn parent_of(&self, issue: &str, epic: &str) -> Result<Parent, Failure> {
        let (repository, number) = parts(issue)?;
        let path = route(&repository, &format!("issues/{number}/parent"));
        let parent = match self.get(&path).await {
            Ok(parent) => issue_view(&parent).reference,
            Err(error) if error.kind == FailureKind::NotFound => return Ok(Parent::None),
            Err(error) => return Err(error),
        };
        if parts(&parent).is_err() {
            return Err(failure(
                FailureKind::Other,
                format!("the parent of {issue} has no readable reference"),
            ));
        }
        Ok(if parent.eq_ignore_ascii_case(epic) {
            Parent::This
        } else {
            Parent::Other
        })
    }

    async fn comments(&self, target: &str) -> Result<Vec<Comment>, Failure> {
        let (repository, number) = parts(target)?;
        // Comments come oldest first: a cut list would lose the newest.
        let comments = self
            .pages_complete(
                &route(&repository, &format!("issues/{number}/comments")),
                None,
            )
            .await?;
        Ok(comments.iter().map(comment_view).collect())
    }

    async fn unjudged_comments(&self, target: &str) -> Result<Vec<Comment>, Failure> {
        self.comments(target).await
    }

    async fn post_comment(&self, target: &str, body: &str) -> Result<String, Failure> {
        let (repository, number) = parts(target)?;
        let comment = self
            .owner()
            .create_comment(self.cancellation, &AUTHORIZATION, &repository, number, body)
            .await
            .map_err(|error| {
                let kind = if error.is_not_written() {
                    FailureKind::Rejected
                } else {
                    FailureKind::Other
                };
                failure(kind, error.to_string())
            })?;
        Ok(comment.id.to_string())
    }

    async fn edit_comment(&self, target: &str, id: &str, body: &str) -> Result<(), Failure> {
        let (repository, number) = parts(target)?;
        let id = id
            .parse::<u64>()
            .map_err(|_| failure(FailureKind::Rejected, "comment id"))?;
        self.owner()
            .edit_comment(
                self.cancellation,
                &AUTHORIZATION,
                &repository,
                number,
                id,
                body,
            )
            .await
            .map(|_| ())
            .map_err(|error| failure(FailureKind::Rejected, error.to_string()))
    }

    async fn read_comment(&self, target: &str, id: &str) -> Result<Option<Comment>, Failure> {
        let (repository, number) = parts(target)?;
        let id = id
            .parse::<u64>()
            .map_err(|_| failure(FailureKind::Rejected, "comment id"))?;
        match self
            .get(&route(&repository, &format!("issues/comments/{id}")))
            .await
        {
            Ok(comment) => Ok(text(&comment, "issue_url")
                .ends_with(&format!("/issues/{number}"))
                .then(|| comment_view(&comment))),
            Err(refusal) if refusal.kind == FailureKind::NotFound => Ok(None),
            Err(refusal) => Err(refusal),
        }
    }

    async fn delete_comment(&self, target: &str, id: &str) -> Result<(), Failure> {
        let (repository, _) = parts(target)?;
        let id = id
            .parse::<u64>()
            .map_err(|_| failure(FailureKind::Rejected, "comment id"))?;
        self.json(
            Method::Delete,
            &route(&repository, &format!("issues/comments/{id}")),
            None,
        )
        .await
        .map(|_| ())
    }

    async fn read_change(&self, change: &str) -> Result<ChangeRequest, Failure> {
        async move { self.change(change).await.map(|(change, _)| change) }.await
    }

    async fn find_change(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<Option<ChangeRequest>, Failure> {
        let pulls = self.get(&pulls_from(project, branch)).await?;
        let number = pulls
            .as_array()
            .and_then(|pulls| pulls.first())
            .and_then(|pull| pull.get("number"))
            .and_then(Value::as_u64);
        match number {
            Some(number) => self
                .change(&format!("{project}#{number}"))
                .await
                .map(|(change, _)| Some(change)),
            None => Ok(None),
        }
    }

    async fn changes_from(&self, project: &str, branch: &str) -> Result<Vec<String>, Failure> {
        let route = pulls_from(project, branch);
        let pulls = self.pages_complete(&route, None).await?;
        pulls
            .iter()
            .map(|pull| {
                let number = pull.get("number").and_then(Value::as_u64);
                let number = number.ok_or_else(|| {
                    failure(
                        FailureKind::Other,
                        format!("{route}: an entry has no number"),
                    )
                })?;
                Ok(format!("{project}#{number}"))
            })
            .collect()
    }

    async fn create_change(
        &self,
        project: &str,
        branch: &str,
        title: &str,
        body: &str,
        draft: bool,
        labels: &[String],
    ) -> Result<ChangeRequest, Failure> {
        let (repository, value) = self.repo(project).await?;
        let request = json!({"title": title, "head": branch, "base": text(&value, "default_branch"), "body": body, "draft": draft});
        let created = self
            .json(Method::Post, &route(&repository, "pulls"), Some(&request))
            .await?;
        let number = created.get("number").and_then(Value::as_u64).unwrap_or(0);
        if !labels.is_empty() {
            let labels = json!({"labels": labels});
            self.json(
                Method::Post,
                &route(&repository, &format!("issues/{number}/labels")),
                Some(&labels),
            )
            .await?;
        }
        self.change(&format!("{project}#{number}"))
            .await
            .map(|(change, _)| change)
    }

    async fn diff(&self, project: &str, base: &str, head: &str) -> Result<Change, Failure> {
        let compare = self
            .get(&format!("/repos/{project}/{}", compare_path(base, head)))
            .await?;
        Ok(compare
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|file| {
                let mut change = parse_patch(&format!("@@\n{}", text(file, "patch")));
                if file.get("patch").is_none() {
                    change.added.push(format!("binary {}", text(file, "sha")));
                }
                (text(file, "filename"), change)
            })
            .collect())
    }

    async fn merge_base(
        &self,
        project: &str,
        left: &str,
        right: &str,
    ) -> Result<Option<String>, Failure> {
        match self
            .get(&format!("/repos/{project}/{}", compare_path(left, right)))
            .await
        {
            Ok(compare) => Ok(compare
                .pointer("/merge_base_commit/sha")
                .and_then(Value::as_str)
                .map(str::to_owned)),
            Err(error) if error.kind == FailureKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn raw_file(
        &self,
        project: &str,
        path: &str,
        git_ref: &str,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let Some((_, sha)) = self
            .entry(project, git_ref, path, &mut Trees::new())
            .await?
        else {
            return Ok(None);
        };
        let blob = self
            .get(&format!("/repos/{project}/git/blobs/{sha}"))
            .await?;
        blob_content(&blob).map(Some)
    }

    async fn checks(&self, project: &str, sha: &str) -> Result<Vec<Check>, Failure> {
        self.all_checks(project, sha).await
    }

    /// GitHub reads the repository's own default branch, not `branch`, and
    /// has no pipeline id to follow.
    async fn default_ci(
        &self,
        project: &str,
        commit: &str,
        _branch: &str,
        _pipeline: Option<&str>,
    ) -> Result<Option<DefaultCi>, Failure> {
        let read = self.default_branch_checks(project, commit).await?;
        Ok((!read.checks.is_empty() || !read.superseded.is_empty()).then_some(read))
    }

    async fn landed_files(
        &self,
        project: &str,
        commit: &str,
        branch: &str,
    ) -> Result<Vec<ChangedFile>, Failure> {
        let pulls = self
            .pages(&format!("/repos/{project}/commits/{commit}/pulls"), None)
            .await?;
        let merged: Vec<(u64, Vec<String>)> = pulls
            .iter()
            .filter_map(|pull| merged_pull(pull, branch))
            .collect();
        let files = match landed_change(&merged, commit) {
            Some(number) => {
                self.pages(&format!("/repos/{project}/pulls/{number}/files"), None)
                    .await?
            }
            None => self
                .get(&format!("/repos/{project}/commits/{commit}"))
                .await?
                .get("files")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        };
        Ok(files.iter().map(changed_file).collect())
    }

    async fn checkout_error(&self, project: &str, job: &str) -> Result<Option<String>, Failure> {
        let id = job
            .parse::<u64>()
            .map_err(|error| failure(FailureKind::Rejected, error.to_string()))?;
        match self
            .service
            .download_job_log(&repository(project)?, id, self.cancellation)
            .await
        {
            Ok(log) => Ok(github_checkout_error(&log)),
            Err(error) if job_log_refused(&error) => Ok(None),
            Err(error) => Err(failure(FailureKind::Other, error.to_string())),
        }
    }

    /// The gating CI is the checks on the head and, as missing ones, what the
    /// PR's own base branch requires and nobody gave; GitHub never answers
    /// `NotYet`.
    async fn gating_ci(&self, change: &str, head: &str) -> Result<Gate, Failure> {
        let (repository, number) = parts(change)?;
        let pull = self
            .get(&route(&repository, &format!("pulls/{number}")))
            .await?;
        let base = pull
            .pointer("/base/ref")
            .and_then(Value::as_str)
            .filter(|base| !base.is_empty())
            .ok_or_else(|| failure(FailureKind::Other, format!("{change} names no base branch")))?;
        let required = self.required_checks(&repository, base).await?;
        let read = self.observed(&repository, head, None).await?;
        let (mut checks, ran) = (read.checks, read.workflows);
        self.name_producers(&repository, head, &mut checks, &required.checks)
            .await?;
        let notes = self
            .mark_optional((&repository, number, head), &mut checks, &required)
            .await;
        require(&mut checks, &required.checks);
        // By its runs alone: another provider's check may have its name.
        checks.extend(required.workflows_without(&ran).map(missing_check));
        let unshown = required.unshown(base);
        if checks.is_empty() {
            return Ok(Gate::Absent(unshown));
        }
        let seconds = Some(wall_seconds(&checks));
        Ok(Gate::Ours {
            checks,
            url: None,
            seconds,
            project: None,
            notes,
            unshown,
        })
    }

    async fn ci_evidence(&self, change: &str) -> Result<Evidence, Failure> {
        self.evidence(change).await
    }

    /// [`Self::ci_evidence`] decides on GitHub, not a configuration.
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls each operation as a method.
    fn ci_configured(
        &self,
        _project: &str,
        _sha: &str,
    ) -> impl Future<Output = Result<bool, Failure>> + use<> {
        std::future::ready(Ok(true))
    }

    #[allow(clippy::unused_self)] // `impl_run_forge!` calls each operation as a method.
    fn ci_pipelines(
        &self,
        _change: &str,
    ) -> impl Future<Output = Result<Vec<Pipeline>, Failure>> + use<> {
        std::future::ready(Ok(Vec::new()))
    }

    /// GitHub has no call that runs a PR's checks in general:
    /// `workflow_dispatch` works only for workflows that declare it, and a
    /// rerun needs an earlier run.
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls each operation as a method.
    fn start_ci(
        &self,
        _change: &str,
    ) -> impl Future<Output = Result<StartResult, Failure>> + use<> {
        std::future::ready(Ok(StartResult::Unsupported))
    }

    /// The rerun answers nothing, so the new job's id is read after it from
    /// the run's latest jobs; a read that fails or finds none gives `None`.
    async fn retry_job(&self, project: &str, job: &str) -> Result<Option<String>, Failure> {
        self.json(
            Method::Post,
            &format!("/repos/{project}/actions/jobs/{job}/rerun"),
            None,
        )
        .await
        .map_err(still_running)?;
        Ok(self.rerun_job_id(project, job).await.ok().flatten())
    }

    async fn base_durations(
        &self,
        project: &str,
        branch: &str,
    ) -> Result<BTreeMap<String, u64>, Failure> {
        self.durations(project, branch).await
    }

    async fn settings(&self, project: &str) -> Result<RepoSettings, Failure> {
        let (_, value) = self.repo(project).await?;
        let default_branch = text(&value, "default_branch");
        let mut methods = Vec::new();
        for (key, method) in [
            ("allow_squash_merge", MergeMethod::Squash),
            ("allow_merge_commit", MergeMethod::Merge),
            ("allow_rebase_merge", MergeMethod::Rebase),
        ] {
            if value.get(key).and_then(Value::as_bool).unwrap_or(false) {
                methods.push(method);
            }
        }
        let squash = squash_policy(
            methods.contains(&MergeMethod::Squash),
            methods.contains(&MergeMethod::Merge),
            methods.contains(&MergeMethod::Rebase),
        );
        Ok(RepoSettings {
            default_branch,
            methods,
            // No setting of a repository's says so: what a PR's own target
            // requires does, as checks of its gate.
            merge_without_checks: true,
            clone_url: text(&value, "clone_url"),
            squash,
        })
    }

    async fn requires_checks(&self, project: &str) -> Result<bool, Failure> {
        let (repository, value) = self.repo(project).await?;
        let base = text(&value, "default_branch");
        let required = self.required_checks(&repository, &base).await?;
        Ok(!required.checks.is_empty())
    }

    async fn update_branch(
        &self,
        change: &str,
        head: &str,
        _may_rebase: bool,
    ) -> Result<UpdateResult, Failure> {
        self.update(change, head).await
    }

    async fn mark_ready(&self, change: &str) -> Result<(), Failure> {
        let (_, value) = self.change(change).await?;
        let mutation = "mutation($id:ID!){markPullRequestReadyForReview(input:{pullRequestId:$id}){pullRequest{isDraft}}}";
        self.graphql(mutation, json!({"id": text(&value, "node_id")}))
            .await
            .map(|_| ())
    }

    async fn merge(
        &self,
        change: &str,
        head: &str,
        method: MergeMethod,
        squash: Option<bool>,
    ) -> Result<MergeResult, Failure> {
        self.merge_change(change, head, method, squash).await
    }

    /// A GitHub PR has no squash flag of its own: the merge's method decides.
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls it on `self`
    fn set_squash(&self, _change: &str, _on: bool) -> Ready<Result<(), Failure>> {
        ready(Ok(()))
    }

    /// GitHub keeps `update-branch` with `expected_head_sha` instead.
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls it on `self`
    fn rebase(
        &self,
        _change: &str,
        _head: &str,
        _wait: RebaseWait,
    ) -> Ready<Result<RebaseResult, Failure>> {
        ready(Ok(RebaseResult::Unavailable))
    }

    /// GitHub recomputes on its own; the next read is the recheck.
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls it on `self`
    fn recheck_mergeability(&self, _change: &str) -> Ready<Result<(), Failure>> {
        ready(Ok(()))
    }

    #[allow(clippy::unused_self)] // `impl_run_forge!` calls it on `self`
    fn approvals_state(&self, _change: &str) -> Ready<Result<Approvals, Failure>> {
        ready(Ok(Approvals::default()))
    }

    /// What `target` owes before it may merge (#9197): the keep file, the
    /// run's account's role, classic branch protection, the rulesets and
    /// the merge queue of the PR's own base branch, and for a PR its state,
    /// merge status, review decision, threads, required checks at the head,
    /// and [`Self::approval_owed`].
    async fn approval_requirement(
        &self,
        target: ApprovalTarget<'_>,
    ) -> Result<Requirement, Failure> {
        self.requirement(target).await
    }

    /// GitHub's lift (#9199): one admin merge at the agreed head
    /// ([`lift::admin_merge`]), under the approvals lock of the repository's
    /// numeric `id`, so a renamed repository keeps its lock and its counts.
    /// It changes no repository setting. GitHub merges an admin's PUT
    /// `pulls/{n}/merge` past the review rules it may bypass and records the
    /// bypass; `sha` is the agreed head, so a moved head is refused. A
    /// repository read that fails is `lifted none`.
    async fn merge_lifting_approval(
        &self,
        request: LiftRequest<'_>,
    ) -> Result<LiftReport, Failure> {
        if let Err(failure) = parts(request.change) {
            return Ok(LiftReport::none(failure.to_string()));
        }
        let project = project_of(request.change).unwrap_or_default();
        let value = match self.repo(project).await {
            Ok((_, value)) => value,
            Err(failure) => return Ok(LiftReport::none(format!("a read failed: {failure}"))),
        };
        let Some(project_id) = value.get("id").and_then(Value::as_u64) else {
            return Ok(LiftReport::none("the repository has no numeric id"));
        };
        let place = LiftPlace {
            host: GITHUB_HOST.to_owned(),
            project_id,
        };
        let Some(stops) = Stops::catch() else {
            return Ok(LiftReport::none("the stop signals can't be caught"));
        };
        let start = process_start(std::process::id());
        let signalled = || stops.seen();
        lift::admin_merge(
            self,
            &place,
            &request,
            &lift_holder,
            start.as_deref(),
            &signalled,
        )
        .await
    }

    /// GitHub's lift changes no setting, so none is ever left to restore.
    #[allow(clippy::unused_self)] // `impl_run_forge!` calls it on `self`
    fn recover_approvals(
        &self,
        _change: &str,
        _settings: &LiftSettings,
    ) -> Ready<Result<Recovery, Failure>> {
        ready(Ok(Recovery::Clear(Vec::new())))
    }

    /// Whether a review is still owed: the PR's review decision.
    async fn approval_owed(&self, change: &str) -> Result<bool, Failure> {
        let (repository, number) = parts(change)?;
        let query = "query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){pullRequest(number:$n){reviewDecision}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "n": number});
        let data = self.graphql(query, variables).await?;
        let pull = data
            .pointer("/repository/pullRequest")
            .filter(|pull| pull.is_object())
            .ok_or_else(|| failure(FailureKind::NotFound, format!("{change} is no PR")))?;
        Ok(review_owed(
            pull.get("reviewDecision").and_then(Value::as_str),
        ))
    }

    async fn source_clone(&self, change: &str) -> Result<SourceClone, Failure> {
        let (repository, number) = parts(change)?;
        let value = self
            .get(&route(&repository, &format!("pulls/{number}")))
            .await?;
        source_clone(&value)
    }

    async fn enqueue(&self, change: &str, head: &str) -> Result<MergeResult, Failure> {
        let (_, value) = self.change(change).await?;
        let mutation = "mutation($id:ID!,$head:GitObjectID){enqueuePullRequest(input:{pullRequestId:$id,expectedHeadOid:$head}){mergeQueueEntry{state}}}";
        let variables = json!({"id": text(&value, "node_id"), "head": head});
        let body = json!({"query": mutation, "variables": variables});
        match self.json(Method::Post, "/graphql", Some(&body)).await {
            Ok(answer) => enqueue_result(&answer),
            Err(error) if error.kind == FailureKind::Rejected => {
                Ok(MergeResult::Refused(error.detail))
            }
            Err(error) => Err(error),
        }
    }

    async fn queued(&self, change: &str) -> Result<bool, Failure> {
        let (repository, number) = parts(change)?;
        let query = "query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){pullRequest(number:$n){mergeQueueEntry{state}}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "n": number});
        let data = self.graphql(query, variables).await?;
        match data.pointer("/repository/pullRequest/mergeQueueEntry") {
            Some(Value::Object(_)) => Ok(true),
            Some(Value::Null) => Ok(false),
            _ => Err(failure(
                FailureKind::Other,
                "the PR's answer says nothing of a queue entry",
            )),
        }
    }

    async fn close_change(&self, change: &str) -> Result<(), Failure> {
        let (repository, number) = parts(change)?;
        let body = json!({"state": "closed"});
        self.json(
            Method::Patch,
            &route(&repository, &format!("pulls/{number}")),
            Some(&body),
        )
        .await
        .map(|_| ())
    }

    async fn branch(&self, project: &str, name: &str) -> Result<Option<Branch>, Failure> {
        let (status, value) = self
            .exchange(
                Method::Get,
                &format!("/repos/{project}/branches/{}", ref_path(name)),
                None,
            )
            .await?;
        if status == 404 {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            return Err(status_failure(status, &value, "branch"));
        }
        let (_, repo) = self.repo(project).await?;
        let head = value.pointer("/commit/sha").and_then(Value::as_str);
        let untold = |what: &str| {
            failure(
                FailureKind::Other,
                format!("the answer for `{name}` in {project} does not say {what}"),
            )
        };
        let protected = value.get("protected").and_then(Value::as_bool);
        let default = repo.get("default_branch").and_then(Value::as_str);
        Ok(Some(Branch {
            head: head.unwrap_or_default().to_owned(),
            protected: protected.ok_or_else(|| untold("whether it is protected"))?,
            default: default
                .filter(|default| !default.is_empty())
                .ok_or_else(|| untold("which branch is the default"))?
                == name,
        }))
    }

    /// The branch's own pull requests come from its ref, which also lists
    /// those a fork opened in another repository.
    async fn open_changes(&self, project: &str, name: &str) -> Result<OpenChanges, Failure> {
        let unread = |what: &str| {
            failure(
                FailureKind::Other,
                format!("the open PRs of `{name}` in {project}: {what}"),
            )
        };
        let based = format!(
            "/repos/{project}/pulls?state=open&base={}",
            encode_path_segment(name)
        );
        let mut open = OpenChanges::default();
        for pull in self.pages_complete(&based, None).await? {
            let number = pull.get("number").and_then(Value::as_u64);
            let number = number.ok_or_else(|| unread("an entry has no number"))?;
            open.onto.push(format!("{project}#{number}"));
        }
        let (owner, repository) = project.split_once('/').unwrap_or((project, ""));
        let query = "query($o:String!,$r:String!,$b:String!,$c:String){repository(owner:$o,name:$r){ref(qualifiedName:$b){associatedPullRequests(states:OPEN,first:100,after:$c){nodes{number repository{nameWithOwner}} pageInfo{hasNextPage endCursor}}}}}";
        let mut cursor = Value::Null;
        open.exists = Some(true);
        for _ in 0..PAGES {
            let variables = json!({"o": owner, "r": repository, "b": format!("refs/heads/{name}"), "c": cursor});
            let data = self.graphql(query, variables).await?;
            let list = match data.pointer("/repository/ref") {
                Some(Value::Null) if cursor.is_null() => {
                    open.exists = Some(false);
                    return Ok(open);
                }
                Some(Value::Null) => return Err(unread("the branch went missing between pages")),
                Some(found) => found.get("associatedPullRequests"),
                None => None,
            };
            let nodes = list
                .and_then(|list| list.get("nodes"))
                .and_then(Value::as_array)
                .ok_or_else(|| unread("the answer is no list"))?;
            for node in nodes {
                let number = node.get("number").and_then(Value::as_u64);
                let target = node
                    .pointer("/repository/nameWithOwner")
                    .and_then(Value::as_str);
                let (Some(number), Some(target)) = (number, target) else {
                    return Err(unread("an entry has no number or repository"));
                };
                open.from.push(format!("{target}#{number}"));
            }
            let page = list.and_then(|list| list.get("pageInfo"));
            match page
                .and_then(|page| page.get("hasNextPage"))
                .and_then(Value::as_bool)
            {
                Some(false) => return Ok(open),
                Some(true) => {
                    cursor = page
                        .and_then(|page| page.get("endCursor"))
                        .filter(|next| next.is_string())
                        .cloned()
                        .ok_or_else(|| unread("the next page has no cursor"))?;
                }
                None => return Err(unread("the answer does not say whether it is whole")),
            }
        }
        Err(unread(&format!("more than {} rows", PAGES * 100)))
    }

    /// REST deletes a ref wherever it points, so this is GraphQL's ref update
    /// with the tip it must still have. An answer without the update's result
    /// confirms nothing.
    async fn delete_branch(&self, project: &str, name: &str, tip: &str) -> Result<(), Failure> {
        let (_, repository) = self.repo(project).await?;
        let mutation = "mutation($i:UpdateRefsInput!){updateRefs(input:$i){clientMutationId}}";
        let update = json!({
            "name": format!("refs/heads/{name}"),
            "beforeOid": tip,
            "afterOid": "0".repeat(tip.len()),
        });
        let input = json!({"repositoryId": text(&repository, "node_id"), "refUpdates": [update]});
        let data = self.graphql(mutation, json!({"i": input})).await?;
        if data.pointer("/updateRefs/clientMutationId").is_none() {
            return Err(failure(
                FailureKind::Other,
                format!("the answer does not confirm the deletion of `{name}` in {project}"),
            ));
        }
        Ok(())
    }

    async fn commit_tags(&self, project: &str, sha: &str) -> Result<Vec<String>, Failure> {
        let tags = self
            .get(&format!("/repos/{project}/tags?per_page=100"))
            .await?;
        Ok(tags
            .as_array()
            .into_iter()
            .flatten()
            .filter(|tag| tag.pointer("/commit/sha").and_then(Value::as_str) == Some(sha))
            .map(|tag| text(tag, "name"))
            .collect())
    }

    async fn commit_changes(&self, project: &str, sha: &str) -> Result<Vec<String>, Failure> {
        let route = format!("/repos/{project}/commits/{sha}/pulls");
        let mut changes = Vec::new();
        for page in 1..=PAGES {
            let value = self
                .get(&format!("{route}?per_page=100&page={page}"))
                .await?;
            let batch = commit_pulls(project, &value)?;
            let full = batch.len() == 100;
            changes.extend(batch);
            if !full {
                return Ok(changes);
            }
        }
        Err(failure(
            FailureKind::Other,
            format!("{route} lists more than {} PRs", PAGES * 100),
        ))
    }

    async fn commit(&self, project: &str, sha: &str) -> Result<Commit, Failure> {
        commit_view(&self.get(&format!("/repos/{project}/commits/{sha}")).await?)
    }

    async fn commits_between(
        &self,
        project: &str,
        from: &str,
        to: &str,
    ) -> Result<Vec<String>, Failure> {
        let route = format!("/repos/{project}/{}", compare_path(from, to));
        let mut ids = Vec::new();
        for page in 1..=PAGES {
            let value = self
                .get(&format!("{route}?per_page=100&page={page}"))
                .await?;
            let (batch, total) = compare_commits(&value)?;
            let short = batch.len() < 100;
            ids.extend(batch);
            if short || total.is_some_and(|total| ids.len() >= total) {
                return Ok(ids);
            }
        }
        Err(failure(
            FailureKind::Other,
            format!("{route} lists more than {} commits", PAGES * 100),
        ))
    }

    async fn current_user(&self) -> Result<Account, Failure> {
        cached_account(&self.account, async {
            let user = self.get("/user").await?;
            account(&user).ok_or_else(|| failure(FailureKind::Other, "GET /user named no account"))
        })
        .await
    }

    async fn access_level(&self, project: &str, account: &Account) -> Result<AccessTier, Failure> {
        let repository = repository(project)?;
        if !is_github_login(&account.login) {
            return Err(failure(
                FailureKind::Rejected,
                format!("`{}` is no GitHub login", account.login),
            ));
        }
        let answer = self
            .get(&route(
                &repository,
                &format!("collaborators/{}/permission", account.login),
            ))
            .await?;
        // A login can change hands: the answer must be about this account.
        if answer
            .get("user")
            .and_then(self::account)
            .is_none_or(|user| user.id != account.id)
        {
            return Err(failure(
                FailureKind::Other,
                format!("GitHub's `{}` is not account {}", account.login, account.id),
            ));
        }
        Ok(permission_tier(&answer))
    }

    async fn issue_editors(&self, issue: &str) -> Result<Vec<Account>, Failure> {
        let (repository, number) = parts(issue)?;
        let query = concat!(
            "query($o:String!,$r:String!,$n:Int!,$c:String){repository(owner:$o,name:$r){issue(number:$n){",
            edit_fields!(),
            "}}}"
        );
        let variables = json!({"o": repository.owner(), "r": repository.name(), "n": number});
        let (_, editors) = self
            .content_edits(issue, query, variables, "/repository/issue")
            .await?;
        Ok(editors)
    }

    async fn issue_text(&self, issue: &str) -> Result<IssueText, Failure> {
        let (repository, number) = parts(issue)?;
        let query = "query($o:String!,$r:String!,$n:Int!){repository(owner:$o,name:$r){issue(number:$n){body lastEditedAt author{login ... on User{databaseId} ... on Bot{databaseId}} editor{login ... on User{databaseId} ... on Bot{databaseId}}}}}";
        let variables = json!({"o": repository.owner(), "r": repository.name(), "n": number});
        issue_text_of(&self.graphql(query, variables).await?)
    }

    /// The author, if GitHub names one, and the editors of the content that
    /// `query` answers at `pointer`, every page of its edits.
    async fn content_edits(
        &self,
        what: &str,
        query: &str,
        mut variables: Value,
        pointer: &str,
    ) -> Result<(Option<Account>, Vec<Account>), Failure> {
        let mut nodes = Vec::new();
        variables["c"] = Value::Null;
        for _ in 0..PAGES {
            let data = self.graphql(query, variables.clone()).await?;
            let content = data.pointer(pointer).unwrap_or(&Value::Null);
            let edits = content
                .get("userContentEdits")
                .filter(|edits| !edits.is_null())
                .ok_or_else(|| failure(FailureKind::NotFound, format!("{what} has no edits")))?;
            let created = content
                .get("createdAt")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    failure(FailureKind::Other, format!("{what} has no creation time"))
                })?;
            nodes.extend(
                edits
                    .get("nodes")
                    .and_then(Value::as_array)
                    .ok_or_else(|| failure(FailureKind::Other, "an edits page is no list"))?
                    .iter()
                    .cloned(),
            );
            let more = edits
                .pointer("/pageInfo/hasNextPage")
                .and_then(Value::as_bool)
                .ok_or_else(|| failure(FailureKind::Other, "an edits page has no page info"))?;
            if !more {
                let author = content.get("author").and_then(account);
                let editors = content_editors(author.as_ref(), created, &nodes)?;
                return Ok((author, editors));
            }
            variables["c"] = edits
                .pointer("/pageInfo/endCursor")
                .cloned()
                .filter(Value::is_string)
                .ok_or_else(|| failure(FailureKind::Other, "an edits page has no cursor"))?;
        }
        Err(failure(
            FailureKind::Other,
            format!("{what} has more edits than larch reads"),
        ))
    }

    async fn comment_writers(
        &self,
        item: &str,
        comment: &str,
    ) -> Result<(Account, Vec<Account>), Failure> {
        let (repository, _) = parts(item)?;
        let id = comment
            .parse::<u64>()
            .map_err(|_| failure(FailureKind::Rejected, "comment id"))?;
        let row = self
            .get(&route(&repository, &format!("issues/comments/{id}")))
            .await?;
        let query = concat!(
            "query($id:ID!,$c:String){node(id:$id){... on IssueComment{",
            edit_fields!(),
            "}}}"
        );
        let what = format!("comment {id}");
        let (author, editors) = self
            .content_edits(&what, query, json!({"id": text(&row, "node_id")}), "/node")
            .await?;
        let author =
            author.ok_or_else(|| failure(FailureKind::Other, format!("{what} names no author")))?;
        Ok((author, editors))
    }

    async fn destination_access(
        &self,
        destination: &str,
        account: &Account,
    ) -> Result<AccessTier, Failure> {
        self.access_level(destination, account).await
    }

    /// `after` is how many issues and pull requests come before the page. A
    /// page past the response cap is asked again in smaller pages.
    async fn list_audit_items(
        &self,
        destination: &str,
        title_prefix: &str,
        after: Option<&str>,
        rows: usize,
    ) -> Result<AuditPage, Failure> {
        let route = route(
            &repository(destination)?,
            "issues?state=all&sort=created&direction=desc",
        );
        let start = after
            .map_or(Ok(0), str::parse::<usize>)
            .map_err(|_| failure(FailureKind::Rejected, "an issues page"))?;
        let mut items = Vec::new();
        let (mut read, mut size) = (0, rows);
        while read < rows {
            let page = (start + read) / size + 1;
            let paged = format!("{route}&per_page={size}&page={page}");
            let Some((status, value)) = self.exchange_capped(Method::Get, &paged, None).await?
            else {
                size = smaller_page_size(size).ok_or_else(|| {
                    failure(
                        FailureKind::Other,
                        format!("{paged}: one issue alone passes the response cap"),
                    )
                })?;
                continue;
            };
            let value = success(status, value, &paged)?;
            let batch = value
                .as_array()
                .ok_or_else(|| failure(FailureKind::Other, format!("{paged} is no list")))?;
            items.extend(
                batch
                    .iter()
                    .filter_map(audit_item)
                    .filter(|item| item.title.starts_with(title_prefix)),
            );
            read += batch.len();
            if batch.len() < size {
                return Ok(AuditPage { items, next: None });
            }
        }
        Ok(AuditPage {
            items,
            next: Some((start + read).to_string()),
        })
    }

    async fn change_size(&self, change: &str) -> Result<Option<ChangeSize>, Failure> {
        let (repository, number) = parts(change)?;
        Ok(self
            .get(&route(&repository, &format!("pulls/{number}")))
            .await
            .ok()
            .as_ref()
            .and_then(change_size_of))
    }

    async fn issue_closure(&self, issue: &str) -> Result<IssueClosure, Failure> {
        let (repository, number) = parts(issue)?;
        let value = self.issue_answer(&repository, number).await?;
        if !matches!(text(&value, "state").as_str(), "open" | "closed") {
            return Err(failure(
                FailureKind::Other,
                format!("{issue}'s answer has no state"),
            ));
        }
        Ok(issue_closure(&value))
    }

    async fn repo_archived(&self, project: &str) -> Result<Option<bool>, Failure> {
        let (_, value) = self.repo(project).await?;
        Ok(value.get("archived").and_then(Value::as_bool))
    }

    /// Every page after the first is asked by the head the first one gave, so
    /// a push during the walk moves nothing. A page past the response cap is
    /// asked again in smaller pages.
    async fn first_parent_commits(
        &self,
        project: &str,
        branch: &str,
        since: i64,
        until: i64,
        page_limit: usize,
    ) -> Result<Vec<BranchCommit>, Failure> {
        let list = route(&repository(project)?, "commits");
        let mut from = encode_path_segment(branch);
        let mut walk = FirstParents::new(since, until);
        let (mut read, mut size) = (0, LIST_PAGE_SIZES[0]);
        while read < page_limit.saturating_mul(LIST_PAGE_SIZES[0]) {
            let page = read / size + 1;
            let paged = format!("{list}?sha={from}&per_page={size}&page={page}");
            let Some((status, value)) = self.exchange_capped(Method::Get, &paged, None).await?
            else {
                size = smaller_page_size(size).ok_or_else(|| {
                    failure(
                        FailureKind::Rejected,
                        format!("{paged}: one commit alone passes the response cap"),
                    )
                })?;
                continue;
            };
            let value = success(status, value, &paged)?;
            let rows = value
                .as_array()
                .ok_or_else(|| failure(FailureKind::Other, format!("{paged} is no list")))?
                .iter()
                .map(branch_commit)
                .collect::<Result<Vec<_>, _>>()?;
            if read == 0
                && let Some(head) = rows.first()
            {
                from.clone_from(&head.sha);
            }
            read += rows.len();
            let more = rows.len() == size;
            if walk.page(rows) {
                return Ok(walk.into_commits());
            }
            if !more {
                return Err(failure(
                    FailureKind::Other,
                    format!("{list} ends before {branch}'s first parents do"),
                ));
            }
        }
        Err(failure(
            FailureKind::Rejected,
            format!("{branch} of {project} needs more than {page_limit} pages of commits"),
        ))
    }

    /// The files come in pages of the commit itself, and GitHub lists only
    /// the first [`COMMIT_FILES`]. Of a change past its limits it lists none,
    /// as of an empty one: the two are told apart by their trees, a root's
    /// against the empty tree.
    async fn read_commit(&self, project: &str, sha: &str) -> Result<CommitRead, Failure> {
        let repository = repository(project)?;
        let of = |sha: &str| {
            route(
                &repository,
                &format!("commits/{}", encode_path_segment(sha)),
            )
        };
        let mut at = of(sha);
        let mut read: Option<(BranchCommit, String)> = None;
        let (mut files, mut listed) = (Vec::new(), 0);
        let mut size = LIST_PAGE_SIZES[0];
        while listed < COMMIT_FILES {
            let paged = format!("{at}?per_page={size}&page={}", listed / size + 1);
            let Some((status, value)) = self.exchange_capped(Method::Get, &paged, None).await?
            else {
                size = smaller_page_size(size).ok_or_else(|| {
                    failure(
                        FailureKind::Rejected,
                        format!("{paged}: one file alone passes the response cap"),
                    )
                })?;
                continue;
            };
            let value = success(status, value, &paged)?;
            if read.is_none() {
                let commit = branch_commit(&value)?;
                // A branch may move between two pages.
                at = of(&commit.sha);
                read = Some((commit, tree(&value)));
            }
            let batch = value
                .get("files")
                .and_then(Value::as_array)
                .ok_or_else(|| failure(FailureKind::Other, format!("{paged} lists no files")))?;
            files.extend(
                batch
                    .iter()
                    .flat_map(|file| [text(file, "filename"), text(file, "previous_filename")])
                    .filter(|path| !path.is_empty()),
            );
            listed += batch.len();
            if batch.len() < size {
                break;
            }
        }
        let (commit, own) =
            read.ok_or_else(|| failure(FailureKind::Other, format!("{at} was not read")))?;
        let whole = match commit.parents.first() {
            Some(parent) if listed == 0 => {
                let parent = self.get(&format!("{}?per_page=1", of(parent))).await?;
                !own.is_empty() && tree(&parent) == own
            }
            None if listed == 0 => own == EMPTY_TREE,
            _ => listed < COMMIT_FILES,
        };
        Ok(CommitRead {
            commit,
            files,
            whole,
        })
    }
}

larch_core::impl_run_forge!(GitHubRunForge<'_>, ForgeKind::GitHub);

#[cfg(test)]
mod tests;
