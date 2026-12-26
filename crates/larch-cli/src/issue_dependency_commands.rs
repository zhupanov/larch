//! The issue-graph write verbs: `issue add-blocked-by`, `issue add-sub-issue`,
//! and the two `/block-issue` dependency mutations.
//!
//! All four wire one edge into GitHub's native issue graph and prove it by a
//! fresh read-back. They differ only in what they publish: the two `issue`
//! verbs report a `KEY=value` envelope `/issue` branches on, while
//! `/block-issue` reports a human line plus a distinct exit code per refusal
//! class, which `/triage` reads before it advances its compare-and-swap
//! timestamp.
//!
//! Every read and write goes through the typed GitHub adapter, so the
//! live-mutation gate, the triage freshness precondition, the idempotent
//! pre-read, and the exact read-back are the ones the adapter owns. What lives
//! here is the retry contract the documented command surface promises: three
//! attempts with 10-second and 30-second pre-retry sleeps, for transient
//! transport failures only. A deterministic refusal — an absent feature, a
//! rejected precondition, a read-back that disagrees — is never retried,
//! because a second identical request cannot change it.
//!
//! On a GitLab `origin`, `issue add-blocked-by` and both `/block-issue` verbs
//! link issues of the `origin` project with an `is_blocked_by` link through the
//! GitLab issue-mutation owner, under the same authorization, retry, and
//! read-back contracts. A project whose group does not offer blocking links,
//! or a GitLab too old to say whether it does, is refused before any write with
//! the typed `blocking-links-unavailable` error. Sub-issues and the
//! triage-controlled mode stay GitHub-only.

use crate::{
    blocker_commands::resolve_repo_for,
    github_repository_resolution::repository_ref,
    github_service::{ServiceFailure, with_github_service, with_github_service_policy},
    gitlab_service::{
        current_gitlab_origin, require_origin_project, with_gitlab_filing, with_gitlab_owner,
    },
    issue_create_commands::FilingTarget,
    issue_mutation_support::{
        EXIT_MUTATION_REFUSED, MUTATION_REFUSAL_STATUS, authorization_request, authorized,
        flat_error, format_mutation_refusal_reason,
    },
};
use larch_adapters::{
    forge::GitLabOrigin,
    github::{
        DependencyEdge, DependencyTargetCheck, GitHubOperationError, LiveMutationRequest,
        OctocrabGitHubService, SubIssueEdge,
    },
    gitlab::GitLabIssueMutationOwner,
    runtime::Cancellation,
};
use larch_core::{
    GitHubRepositoryRef, GitHubService, GitHubTransportPolicy, emit_kv,
    epic_forge::{EpicForgeError, EpicForgeErrorKind},
    positive_integer,
};
use std::{ffi::OsString, process::ExitCode, time::Duration};

/// How many characters of a diagnostic survive into a contract row.
const ERROR_CHARS: usize = 500;
/// How many characters of a `/block-issue` diagnostic survive its stderr row.
const BLOCK_ISSUE_ERROR_CHARS: usize = 1000;
/// How many times a transient transport failure is retried, in total attempts.
const ATTEMPTS: usize = 3;
/// Pre-retry pauses before the second and third attempts.
const RETRY_PAUSES: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(30)];
/// Stable reason a graph command reports when neither authorization route exists.
const MISSING_EDGE_AUTHORIZATION: &str = "missing-operator-invoked-or-context-file";

// ------------------------------------------------------------------- shared

/// One refused issue-graph write, as the diagnostic and exit code it publishes.
#[derive(Debug, Eq, PartialEq)]
struct EdgeFailure {
    error: String,
    code: u8,
}

impl EdgeFailure {
    /// Build a refusal, collapsing and redacting its diagnostic first.
    fn new(message: &str, code: u8) -> Self {
        Self {
            error: flat_error(message, ERROR_CHARS),
            code,
        }
    }

    /// Build the refusal a failed authorization check publishes.
    fn refused(reason: &str) -> Self {
        Self::new(
            &format_mutation_refusal_reason(reason),
            EXIT_MUTATION_REFUSED,
        )
    }
}

/// Classify one adapter error into the refusal an `issue` verb publishes.
///
/// Only the live-mutation gate earns its own exit code; every other failure is
/// the generic refusal, which is what the Python entrypoints reported for the
/// whole class.
fn edge_failure_from(error: &GitHubOperationError) -> EdgeFailure {
    match error {
        GitHubOperationError::MutationRefused(reason) => EdgeFailure::refused(reason),
        GitHubOperationError::DependencyFeatureUnavailable
        | GitHubOperationError::SubIssueFeatureUnavailable => {
            EdgeFailure::new(&format!("feature-unavailable: {error}"), 2)
        }
        other => EdgeFailure::new(&other.to_string(), 2),
    }
}

/// Report whether one adapter error is worth a second identical request.
///
/// Only transport-class failures are: a rate limit, an unreachable API, and a
/// server error whose outcome reconciliation could not settle. Everything else
/// — an absent feature, a refused authorization, a rejected precondition, a
/// read-back that disagrees — is deterministic, so retrying it would only
/// spend the caller's sleep budget to reach the same answer.
const fn transient(error: &GitHubOperationError) -> bool {
    matches!(
        error,
        GitHubOperationError::RateLimited
            | GitHubOperationError::Transport(_)
            | GitHubOperationError::AmbiguousMutation
    )
}

/// Report whether one GitLab blocking-link failure is worth a second request.
const fn gitlab_transient(error: &EpicForgeError) -> bool {
    matches!(
        error.kind(),
        EpicForgeErrorKind::Transport
            | EpicForgeErrorKind::RateLimited
            | EpicForgeErrorKind::Ambiguous
    )
}

/// Pause before `attempt`, which is zero for the first try.
async fn pause_before(attempt: usize) {
    if let Some(pause) = attempt
        .checked_sub(1)
        .and_then(|index| RETRY_PAUSES.get(index))
    {
        tokio::time::sleep(*pause).await;
    }
}

/// Run one idempotent issue-graph write under the documented retry contract.
///
/// The adapter operations are idempotent by construction — each pre-reads the
/// live edge set and returns `AlreadyInDesiredState` when the edge already
/// matches — so a retry after a transport failure that did land converges on
/// the same graph rather than duplicating an edge.
async fn with_retries<T, F>(mut operation: impl FnMut() -> F) -> Result<T, GitHubOperationError>
where
    F: Future<Output = Result<T, GitHubOperationError>>,
{
    let mut last = GitHubOperationError::Malformed("no attempt was made");
    for attempt in 0..ATTEMPTS {
        pause_before(attempt).await;
        match operation().await {
            Ok(value) => return Ok(value),
            Err(error) if transient(&error) => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

/// Run one idempotent GitLab blocking-link write under the same retry contract.
async fn with_gitlab_retries<T, F>(mut operation: impl FnMut() -> F) -> Result<T, EpicForgeError>
where
    F: Future<Output = Result<T, EpicForgeError>>,
{
    let mut last = EpicForgeError::new(EpicForgeErrorKind::Ambiguous, "no attempt was made");
    for attempt in 0..ATTEMPTS {
        pause_before(attempt).await;
        match operation().await {
            Ok(value) => return Ok(value),
            Err(error) if gitlab_transient(&error) => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

/// The stable token a refused GitLab blocking link reports.
pub const BLOCKING_LINKS_UNAVAILABLE: &str = "blocking-links-unavailable";

/// Why the blocking links of a GitLab project could not be proven.
enum BlockingLinksRefusal {
    /// GitLab says, or cannot say, that the project offers them: the typed
    /// `blocking-links-unavailable` capability error.
    Unavailable(String),
    /// The capability read itself failed, after its retries.
    ProbeFailed(EpicForgeError),
}

impl BlockingLinksRefusal {
    fn detail(&self) -> String {
        match self {
            Self::Unavailable(detail) => detail.clone(),
            Self::ProbeFailed(error) => format!("blocking-links-probe-failed: {error}"),
        }
    }
}

/// Prove that issues of `origin`'s project can block one another.
///
/// GitLab answers from the group's available features, which GitLab 18.1 and
/// 18.2 cannot report, and a project in a personal namespace has no group to
/// ask; both are the capability error, as is a proven no. A failed read is
/// retried like a link write and then reported as itself. Either way the
/// caller refuses, so no issue is filed or linked on a project whose links
/// would be lost.
async fn require_gitlab_blocking_links(
    owner: &GitLabIssueMutationOwner<'_>,
    origin: &GitLabOrigin,
    cancellation: &Cancellation,
) -> Result<(), BlockingLinksRefusal> {
    match with_gitlab_retries(|| owner.blocking_capabilities(&origin.project, cancellation)).await {
        Ok(capabilities) if capabilities.blocking_links => Ok(()),
        Ok(_) => Err(BlockingLinksRefusal::Unavailable(format!(
            "{BLOCKING_LINKS_UNAVAILABLE}: GitLab does not offer blocking issue links for {}",
            origin.project
        ))),
        Err(error)
            if matches!(
                error.kind(),
                EpicForgeErrorKind::Unavailable | EpicForgeErrorKind::PersonalNamespace
            ) =>
        {
            Err(BlockingLinksRefusal::Unavailable(format!(
                "{BLOCKING_LINKS_UNAVAILABLE}: {error}"
            )))
        }
        Err(error) => Err(BlockingLinksRefusal::ProbeFailed(error)),
    }
}

/// Prove that `origin`'s project offers blocking links, as one command step.
///
/// # Errors
/// Returns the `blocking-links-unavailable` refusal, a failed probe, or the
/// setup failure.
pub fn gitlab_blocking_links(origin: &GitLabOrigin) -> Result<(), String> {
    with_gitlab_filing(origin, async |owner, cancellation| {
        require_gitlab_blocking_links(owner, origin, cancellation)
            .await
            .map_err(|refusal| refusal.detail())
    })
    .map_err(ServiceFailure::into_detail)
}

/// Resolve the numeric database id GitHub's issue-graph endpoints require.
///
/// A caller that already holds the id passes it and skips this round-trip,
/// which is what `/issue` does for a batch sibling it has just filed.
async fn resolve_issue_id(
    service: &OctocrabGitHubService,
    cancellation: &Cancellation,
    repository: &GitHubRepositoryRef,
    number: u64,
    cached: Option<u64>,
    label: &str,
) -> Result<u64, EdgeFailure> {
    if let Some(identifier) = cached {
        return Ok(identifier);
    }
    service
        .issue(repository, number, cancellation)
        .await
        .map(|issue| issue.id)
        .map_err(|error| {
            EdgeFailure::new(&format!("{label} lookup failed for #{number}: {error}"), 2)
        })
}

// ------------------------------------------------------------- shared scanner

/// One usable command line for either `issue` issue-graph verb.
///
/// The two verbs name their subject and object differently — `--client-issue`
/// and `--blocker-issue` against `--parent-issue` and `--child-issue` — so the
/// scanner is told which pair to read and stores both as `subject` and
/// `object`.
#[derive(Debug, Default, Eq, PartialEq)]
struct EdgeArguments {
    subject: String,
    object: String,
    object_id: String,
    repo: String,
    context_file: String,
    run_id: String,
    trusted_root: String,
    operator_invoked: bool,
}

/// The option names one `issue` issue-graph verb reads.
#[derive(Clone, Copy)]
struct EdgeOptions {
    subject: &'static str,
    object: &'static str,
    object_id: &'static str,
    usage: &'static str,
}

macro_rules! edge_usage {
    ($command:literal) => {
        concat!(
            $command,
            " [--operator-invoked | --context-file PATH --run-id ID --trusted-root PATH]"
        )
    };
}

const BLOCKED_BY_OPTIONS: EdgeOptions = EdgeOptions {
    subject: "--client-issue",
    object: "--blocker-issue",
    object_id: "--blocker-id",
    usage: edge_usage!(
        "Usage: add-blocked-by --client-issue N --blocker-issue M [--blocker-id ID] [--repo OWNER/REPO]"
    ),
};

const SUB_ISSUE_OPTIONS: EdgeOptions = EdgeOptions {
    subject: "--parent-issue",
    object: "--child-issue",
    object_id: "--child-id",
    usage: edge_usage!(
        "Usage: add-sub-issue --parent-issue N --child-issue M [--child-id ID] [--repo OWNER/REPO]"
    ),
};

/// Honor the raw compatibility verbs' help spelling before option scanning.
fn edge_help_requested(arguments: &[OsString], options: EdgeOptions) -> Option<ExitCode> {
    if arguments
        .iter()
        .any(|argument| matches!(argument.to_str(), Some("-h" | "--help")))
    {
        eprintln!("{}", options.usage);
        Some(ExitCode::SUCCESS)
    } else {
        None
    }
}

/// Scan one `issue` issue-graph command line.
///
/// A value-taking option that ends the line reads as an unknown option, which
/// is how the legacy scanner reported it, and an unknown option prints one
/// stderr line and exits `1` with no rows at all.
fn parse_edge_arguments(
    arguments: &[OsString],
    options: EdgeOptions,
) -> Result<EdgeArguments, String> {
    let mut parsed = EdgeArguments::default();
    let mut index = 0;
    while index < arguments.len() {
        let token = arguments[index].to_string_lossy().into_owned();
        if token == "--operator-invoked" {
            parsed.operator_invoked = true;
            index += 1;
            continue;
        }
        let target: Option<&mut String> = match token.as_str() {
            value if value == options.subject => Some(&mut parsed.subject),
            value if value == options.object => Some(&mut parsed.object),
            value if value == options.object_id => Some(&mut parsed.object_id),
            "--repo" => Some(&mut parsed.repo),
            "--context-file" => Some(&mut parsed.context_file),
            "--run-id" => Some(&mut parsed.run_id),
            "--trusted-root" => Some(&mut parsed.trusted_root),
            _ => None,
        };
        match (target, arguments.get(index + 1)) {
            (Some(target), Some(value)) => {
                *target = value.to_string_lossy().into_owned();
                index += 2;
            }
            _ => return Err(format!("Unknown option: {token}")),
        }
    }
    Ok(parsed)
}

/// Everything the live path needs after validation and repository resolution.
#[derive(Debug)]
pub struct LiveEdge {
    pub target: FilingTarget,
    pub subject: u64,
    pub object: u64,
    pub object_id: Option<u64>,
    pub context_file: String,
    pub run_id: String,
    pub trusted_root: String,
    pub operator_invoked: bool,
    /// What the write rechecks on the blocked issue.
    pub target_check: DependencyTargetCheck,
}

/// Validate one scanned command line and resolve its repository.
///
/// The order is the one the Python entrypoints used and `/issue` depends on:
/// the numeric checks refuse before authorization is consulted, and
/// authorization refuses before any repository is resolved or contacted.
fn plan_edge(arguments: &EdgeArguments, options: EdgeOptions) -> Result<LiveEdge, EdgeFailure> {
    let (Some(subject), Some(object)) = (
        positive_integer(&arguments.subject),
        positive_integer(&arguments.object),
    ) else {
        return Err(EdgeFailure::new(
            &format!(
                "{} and {} must be positive integers",
                options.subject.trim_start_matches("--"),
                options.object.trim_start_matches("--")
            ),
            1,
        ));
    };
    let object_id = if arguments.object_id.is_empty() {
        None
    } else {
        match positive_integer(&arguments.object_id) {
            Some(identifier) => Some(identifier),
            None => {
                return Err(EdgeFailure::new(
                    &format!(
                        "{} must be a positive integer when provided",
                        options.object_id.trim_start_matches("--")
                    ),
                    1,
                ));
            }
        }
    };
    let authorization = authorization_request(
        &arguments.context_file,
        &arguments.run_id,
        &arguments.trusted_root,
        arguments.operator_invoked,
    );
    if !arguments.operator_invoked && arguments.context_file.is_empty() {
        return Err(EdgeFailure::refused(MISSING_EDGE_AUTHORIZATION));
    }
    if let Err(reason) = authorized(&authorization) {
        return Err(EdgeFailure::refused(reason));
    }
    let (target, _) =
        FilingTarget::resolve(&arguments.repo).map_err(|detail| EdgeFailure::new(&detail, 2))?;
    Ok(LiveEdge {
        target,
        subject,
        object,
        object_id,
        context_file: arguments.context_file.clone(),
        run_id: arguments.run_id.clone(),
        trusted_root: arguments.trusted_root.clone(),
        operator_invoked: arguments.operator_invoked,
        target_check: DependencyTargetCheck::Enforce,
    })
}

/// Publish one `issue` issue-graph envelope and return its exit code.
fn report_edge(
    outcome: &Result<(), EdgeFailure>,
    added_row: &str,
    failed_row: &str,
    subject: (&str, &str),
    object: (&str, &str),
) -> ExitCode {
    match outcome {
        Ok(()) => emit_kv(added_row, "true"),
        Err(failure) => {
            if failure.code == EXIT_MUTATION_REFUSED {
                emit_kv(MUTATION_REFUSAL_STATUS, "true");
            }
            emit_kv(failed_row, "true");
        }
    }
    emit_kv(subject.0, &flat_error(subject.1, ERROR_CHARS));
    emit_kv(object.0, &flat_error(object.1, ERROR_CHARS));
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if !failure.error.is_empty() {
                emit_kv("ERROR", &failure.error);
            }
            ExitCode::from(failure.code)
        }
    }
}

// ------------------------------------------------------------ issue add-blocked-by

/// Record one issue as blocked by another and prove the edge by read-back.
///
/// Exits `0` once the edge is present, `1` for an unusable command line, `5`
/// when live-mutation authorization refuses the write, and `2` for every other
/// refusal.
pub fn add_blocked_by(arguments: &[OsString]) -> ExitCode {
    if let Some(exit) = edge_help_requested(arguments, BLOCKED_BY_OPTIONS) {
        return exit;
    }
    let parsed = match parse_edge_arguments(arguments, BLOCKED_BY_OPTIONS) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(1);
        }
    };
    if parsed.subject.is_empty() || parsed.object.is_empty() {
        eprintln!("{}", BLOCKED_BY_OPTIONS.usage);
        return ExitCode::from(1);
    }
    let outcome = plan_edge(&parsed, BLOCKED_BY_OPTIONS)
        .and_then(|edge| apply_blocked_by_edge(&edge, GitHubTransportPolicy::github_com()));
    report_edge(
        &outcome,
        "BLOCKED_BY_ADDED",
        "BLOCKED_BY_FAILED",
        ("CLIENT", &parsed.subject),
        ("BLOCKER", &parsed.object),
    )
}

/// How one in-process dependency write proves it is allowed to happen.
///
/// A driver either carries the operator's own invocation or the run's session
/// context; nothing else authorizes a live mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EdgeAuthorization<'session> {
    /// The operator asked for this write directly.
    OperatorInvoked,
    /// The write belongs to one run, proven by its session context.
    Session {
        /// Path of the run's context file.
        context_file: &'session str,
        /// The run identifier the context file must name.
        run_id: &'session str,
        /// The trusted root the context file must live under.
        trusted_root: &'session str,
    },
}

/// Compose one in-process blocked-by edge against an already-resolved slug.
///
/// The two in-process drivers name the same endpoints and differ only in how
/// the write is authorized, so the request shape is stated once here.
#[must_use]
pub fn in_process_edge(
    repository: GitHubRepositoryRef,
    client: u64,
    blocker: u64,
    target_check: DependencyTargetCheck,
    authorization: EdgeAuthorization<'_>,
) -> LiveEdge {
    in_process_edge_with_id(
        FilingTarget::GitHub(repository),
        client,
        blocker,
        None,
        target_check,
        authorization,
    )
}

/// Compose one in-process blocked-by edge with an optional cached blocker id.
///
/// `target_check` is [`DependencyTargetCheck::OwnTarget`] only for a client the
/// calling operation created itself or whose lifecycle it holds.
#[must_use]
pub fn in_process_edge_with_id(
    target: FilingTarget,
    client: u64,
    blocker: u64,
    blocker_id: Option<u64>,
    target_check: DependencyTargetCheck,
    authorization: EdgeAuthorization<'_>,
) -> LiveEdge {
    let (context_file, run_id, trusted_root, operator_invoked) = match authorization {
        EdgeAuthorization::OperatorInvoked => ("", "", "", true),
        EdgeAuthorization::Session {
            context_file,
            run_id,
            trusted_root,
        } => (context_file, run_id, trusted_root, false),
    };
    LiveEdge {
        target,
        subject: client,
        object: blocker,
        object_id: blocker_id,
        context_file: context_file.to_owned(),
        run_id: run_id.to_owned(),
        trusted_root: trusted_root.to_owned(),
        operator_invoked,
        target_check,
    }
}

/// Add the dependency edge, resolving the blocker's database id when needed.
///
/// An in-process caller reads the refusal as its flat diagnostic; the command
/// path keeps the per-class exit code the `/issue` scanners branch on.
pub fn apply_blocked_by(edge: &LiveEdge) -> Result<(), String> {
    apply_blocked_by_with_policy(edge, GitHubTransportPolicy::github_com())
}

/// Apply the edge with the response bounds of the calling issue batch.
pub fn apply_blocked_by_with_policy(
    edge: &LiveEdge,
    policy: GitHubTransportPolicy,
) -> Result<(), String> {
    apply_blocked_by_edge(edge, policy).map_err(|failure| failure.error)
}

fn apply_blocked_by_edge(
    edge: &LiveEdge,
    policy: GitHubTransportPolicy,
) -> Result<(), EdgeFailure> {
    let authorization = authorization_request(
        &edge.context_file,
        &edge.run_id,
        &edge.trusted_root,
        edge.operator_invoked,
    );
    if !edge.operator_invoked && edge.context_file.is_empty() {
        return Err(EdgeFailure::refused(MISSING_EDGE_AUTHORIZATION));
    }
    if let Err(reason) = authorized(&authorization) {
        return Err(EdgeFailure::refused(reason));
    }
    let repository = match &edge.target {
        FilingTarget::GitHub(repository) => repository,
        FilingTarget::GitLab(origin) => {
            return apply_gitlab_blocked_by(origin, edge, &authorization);
        }
    };
    run_edge(policy, async |service, cancellation| {
        let blocker_id = resolve_issue_id(
            service,
            cancellation,
            repository,
            edge.object,
            edge.object_id,
            "blocker-id",
        )
        .await?;
        let dependency = DependencyEdge {
            owner: repository.owner(),
            repo: repository.name(),
            client_issue: edge.subject,
            blocker_id,
            expected_updated_at: None,
            target_check: edge.target_check,
        };
        with_retries(|| service.add_blocked_by(cancellation, &authorization, dependency))
            .await
            .map(|_receipt| ())
            .map_err(|error| edge_failure_from(&error))
    })
}

/// Link one GitLab issue as blocked by another after proving the project
/// offers blocking links. The blocker id is a GitHub notion and is unused.
/// Only a write that checks its target needs the lifecycle settings.
fn apply_gitlab_blocked_by(
    origin: &GitLabOrigin,
    edge: &LiveEdge,
    authorization: &LiveMutationRequest<'_>,
) -> Result<(), EdgeFailure> {
    let link = async |owner: &GitLabIssueMutationOwner<'_>, cancellation: &Cancellation| {
        match require_gitlab_blocking_links(owner, origin, cancellation).await {
            Ok(()) => {}
            Err(BlockingLinksRefusal::Unavailable(detail)) => {
                return Ok(Err(EdgeFailure::new(
                    &format!("feature-unavailable: {detail}"),
                    2,
                )));
            }
            Err(BlockingLinksRefusal::ProbeFailed(error)) => {
                return Ok(Err(EdgeFailure::new(&error.to_string(), 2)));
            }
        }
        Ok(with_gitlab_retries(|| {
            owner.set_blocked_by(
                cancellation,
                authorization,
                &origin.project,
                (edge.subject, edge.object),
                true,
                edge.target_check,
            )
        })
        .await
        .map(drop)
        .map_err(|error| EdgeFailure::new(&error.to_string(), 2)))
    };
    let outcome = if edge.target_check == DependencyTargetCheck::OwnTarget {
        with_gitlab_filing(origin, link)
    } else {
        with_gitlab_owner(origin, link)
    };
    match outcome {
        Ok(result) => result,
        Err(ServiceFailure::Setup(detail) | ServiceFailure::Operation(detail)) => {
            Err(EdgeFailure::new(&detail, 2))
        }
    }
}

// -------------------------------------------------------------- issue add-sub-issue

/// Attach one direct native sub-issue and prove the relation by read-back.
///
/// Exits `0` once the relation is present, `1` for an unusable command line,
/// `5` when live-mutation authorization refuses the write, and `2` otherwise.
pub fn add_sub_issue(arguments: &[OsString]) -> ExitCode {
    if let Some(exit) = edge_help_requested(arguments, SUB_ISSUE_OPTIONS) {
        return exit;
    }
    let parsed = match parse_edge_arguments(arguments, SUB_ISSUE_OPTIONS) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(1);
        }
    };
    if parsed.subject.is_empty() || parsed.object.is_empty() {
        eprintln!("{}", SUB_ISSUE_OPTIONS.usage);
        return ExitCode::from(1);
    }
    let outcome = plan_edge(&parsed, SUB_ISSUE_OPTIONS).and_then(|edge| apply_sub_issue(&edge));
    report_edge(
        &outcome,
        "SUB_ISSUE_ADDED",
        "SUB_ISSUE_FAILED",
        ("PARENT", &parsed.subject),
        ("CHILD", &parsed.object),
    )
}

/// Add the sub-issue relation, resolving the child's database id when needed.
fn apply_sub_issue(edge: &LiveEdge) -> Result<(), EdgeFailure> {
    let authorization = authorization_request(
        &edge.context_file,
        &edge.run_id,
        &edge.trusted_root,
        edge.operator_invoked,
    );
    let FilingTarget::GitHub(repository) = &edge.target else {
        return Err(EdgeFailure::new("sub-issues are GitHub-only", 2));
    };
    run_edge(
        GitHubTransportPolicy::github_com(),
        async |service, cancellation| {
            let sub_issue_id = resolve_issue_id(
                service,
                cancellation,
                repository,
                edge.object,
                edge.object_id,
                "child-id",
            )
            .await?;
            let relation = SubIssueEdge {
                owner: repository.owner(),
                repo: repository.name(),
                parent_issue: edge.subject,
                sub_issue_id,
            };
            with_retries(|| service.add_sub_issue(cancellation, &authorization, relation))
                .await
                .map(|_receipt| ())
                .map_err(|error| edge_failure_from(&error))
        },
    )
}

/// Run one issue-graph write against a freshly built GitHub service.
///
/// A client that cannot be built is the same generic refusal every other
/// GitHub-backed failure produces, so the caller reports one envelope shape.
fn run_edge(
    policy: GitHubTransportPolicy,
    operation: impl AsyncFnOnce(&OctocrabGitHubService, &Cancellation) -> Result<(), EdgeFailure>,
) -> Result<(), EdgeFailure> {
    match with_github_service_policy(policy, async |service, cancellation| {
        Ok(operation(service, cancellation).await)
    }) {
        Ok(result) => result,
        Err(ServiceFailure::Setup(detail) | ServiceFailure::Operation(detail)) => {
            Err(EdgeFailure::new(&detail, 2))
        }
    }
}

// ------------------------------------------------------ block-issue add/remove

/// Exit code for an unusable `/block-issue` command line.
const BLOCK_ISSUE_EXIT_USAGE: u8 = 2;
/// Exit code for a `/block-issue` live-mutation authorization refusal.
const BLOCK_ISSUE_EXIT_UNAUTHORIZED: u8 = 3;
/// Exit code for a failed `/block-issue` triage precondition.
const BLOCK_ISSUE_EXIT_PRECONDITION: u8 = 4;
/// Exit code for a `/block-issue` transport or lookup failure.
const BLOCK_ISSUE_EXIT_TRANSPORT: u8 = 7;
/// Exit code for a `/block-issue` postcondition that could not be proven.
const BLOCK_ISSUE_EXIT_POSTCONDITION: u8 = 8;

/// Validated `/block-issue` dependency mutation arguments.
#[derive(Debug, Default, Eq, PartialEq)]
struct BlockIssueArguments {
    issue: u64,
    blocker: u64,
    repo: String,
    triage_controlled: bool,
    expected_updated_at: String,
}

/// Add one operator-invoked `ISSUE_A` blocked-by `ISSUE_B` relationship.
pub fn block_issue_add(arguments: &[OsString]) -> ExitCode {
    run_block_issue(arguments, false)
}

/// Remove one operator-invoked `ISSUE_A` blocked-by `ISSUE_B` relationship.
pub fn block_issue_remove(arguments: &[OsString]) -> ExitCode {
    run_block_issue(arguments, true)
}

/// Drive one `/block-issue` mutation and publish its verified receipt.
///
/// Success is three stdout rows and a human line; every refusal is one
/// `ERROR=` stderr row and the exit code that names its class, which is what
/// `/triage` branches on before it advances its snapshot timestamp.
fn run_block_issue(arguments: &[OsString], remove: bool) -> ExitCode {
    let verb = if remove {
        "remove-blocked-by"
    } else {
        "add-blocked-by"
    };
    let (parsed, repository) =
        match parse_block_issue_arguments(arguments, verb).and_then(resolve_block_issue_repo) {
            Ok(resolved) => resolved,
            Err(failure) => return report_block_issue_failure(&failure),
        };
    match mutate_block_issue(&parsed, &repository, remove) {
        Err(failure) => report_block_issue_failure(&failure),
        Ok(updated_at) => {
            emit_kv("SUCCESS", "true");
            emit_kv("RELATION_VERIFIED", "true");
            if let Some(updated_at) = updated_at {
                emit_kv("UPDATED_AT", &updated_at);
            }
            let state = if remove {
                "is no longer blocked by"
            } else {
                "is now blocked by"
            };
            println!("✓ #{} {state} #{}", parsed.issue, parsed.blocker);
            ExitCode::SUCCESS
        }
    }
}

/// Publish one `/block-issue` refusal on stderr and return its exit code.
fn report_block_issue_failure(failure: &EdgeFailure) -> ExitCode {
    eprintln!("ERROR={}", failure.error);
    ExitCode::from(failure.code)
}

/// Scan the two positional issue numbers and the four `/block-issue` options.
///
/// Every refusal here is exit `2`: an unusable command line is a usage error,
/// not a mutation outcome, so no row is published on stdout.
fn parse_block_issue_arguments(
    arguments: &[OsString],
    verb: &str,
) -> Result<BlockIssueArguments, EdgeFailure> {
    let usage = || {
        EdgeFailure::new(
            &format!(
                "Usage: {verb} <ISSUE_A> <ISSUE_B> [--repo owner/name] --operator-invoked [--triage-controlled --expected-updated-at TIMESTAMP]"
            ),
            BLOCK_ISSUE_EXIT_USAGE,
        )
    };
    let mut positional: Vec<String> = Vec::new();
    let mut repo = String::new();
    let mut expected = String::new();
    let mut operator_invoked = false;
    let mut triage_controlled = false;
    let mut index = 0;
    while index < arguments.len() {
        let token = arguments[index].to_string_lossy().into_owned();
        match token.as_str() {
            "--repo" | "--expected-updated-at" => {
                let value = arguments
                    .get(index + 1)
                    .map(|value| value.to_string_lossy().into_owned())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        EdgeFailure::new(
                            &format!("{token} requires a value"),
                            BLOCK_ISSUE_EXIT_USAGE,
                        )
                    })?;
                if token == "--repo" {
                    repo = value;
                } else {
                    expected = value;
                }
                index += 2;
            }
            "--operator-invoked" => {
                operator_invoked = true;
                index += 1;
            }
            "--triage-controlled" => {
                triage_controlled = true;
                index += 1;
            }
            other if other.starts_with('-') => {
                return Err(EdgeFailure::new(
                    &format!("Unknown flag: {other}"),
                    BLOCK_ISSUE_EXIT_USAGE,
                ));
            }
            _ => {
                positional.push(token);
                index += 1;
            }
        }
    }
    if positional.len() != 2 {
        return Err(usage());
    }
    let (Some(issue), Some(blocker)) = (
        positive_integer(&positional[0]),
        positive_integer(&positional[1]),
    ) else {
        return Err(EdgeFailure::new(
            "Issue numbers must be positive integers (>=1)",
            BLOCK_ISSUE_EXIT_USAGE,
        ));
    };
    if !operator_invoked {
        return Err(EdgeFailure::new(
            "live mutation authorization refused: --operator-invoked is required",
            BLOCK_ISSUE_EXIT_USAGE,
        ));
    }
    if triage_controlled && !is_rfc3339_timestamp(&expected) {
        return Err(EdgeFailure::new(
            "triage-controlled mutation requires a valid --expected-updated-at",
            BLOCK_ISSUE_EXIT_USAGE,
        ));
    }
    if !expected.is_empty() && !triage_controlled {
        return Err(EdgeFailure::new(
            "--expected-updated-at requires --triage-controlled",
            BLOCK_ISSUE_EXIT_USAGE,
        ));
    }
    Ok(BlockIssueArguments {
        issue,
        blocker,
        repo,
        triage_controlled,
        expected_updated_at: expected,
    })
}

/// Resolve the repository the command line named, or the ambient one.
///
/// The reference travels with the arguments so the mutation never re-parses a
/// slug that has already been validated here. On a GitLab `origin`, `--repo`
/// may only name the `origin` project, and the triage-controlled mode, whose
/// only caller `/triage` is GitHub-only, is refused.
fn resolve_block_issue_repo(
    arguments: BlockIssueArguments,
) -> Result<(BlockIssueArguments, FilingTarget), EdgeFailure> {
    let usage = |detail: &str| EdgeFailure::new(detail, BLOCK_ISSUE_EXIT_USAGE);
    if let Some(origin) = current_gitlab_origin() {
        require_origin_project(&origin, &arguments.repo).map_err(|detail| usage(&detail))?;
        if arguments.triage_controlled {
            return Err(usage(
                "--triage-controlled is GitHub-only: /triage does not run on GitLab",
            ));
        }
        return Ok((arguments, FilingTarget::GitLab(origin)));
    }
    if !arguments.repo.is_empty() && repository_ref(&arguments.repo).is_err() {
        return Err(usage("--repo must be exactly owner/name"));
    }
    let resolved = if arguments.repo.is_empty() {
        resolve_repo_for(None).and_then(|detected| repository_ref(&detected).ok())
    } else {
        repository_ref(&arguments.repo).ok()
    };
    resolved
        .map(|repository| (arguments, FilingTarget::GitHub(repository)))
        .ok_or_else(|| {
            EdgeFailure::new(
                "Could not determine repository: pass --repo owner/name",
                BLOCK_ISSUE_EXIT_USAGE,
            )
        })
}

/// Accept only the exact `updatedAt` spelling GitHub publishes.
///
/// The Python entrypoint pinned the same shape with a regular expression, and
/// the adapter re-validates it before it reads the target, so an unusable
/// timestamp is refused at the command line rather than at the first request.
fn is_rfc3339_timestamp(value: &str) -> bool {
    value.ends_with('Z') && larch_core::timestamp::parse_rfc3339(value).is_some()
}

/// What `/block-issue` rechecks on its target. Keyword security triage is part
/// of the triage contract; an edge the operator named directly skips it.
const fn block_issue_target_check(arguments: &BlockIssueArguments) -> DependencyTargetCheck {
    if arguments.triage_controlled {
        DependencyTargetCheck::Enforce
    } else {
        DependencyTargetCheck::SkipKeywordTriage
    }
}

/// Apply one `/block-issue` mutation and return the fresh target timestamp.
///
/// The timestamp is published only for a triage-controlled mutation, which is
/// the one caller that compares snapshots across calls. The retry contract of
/// the `issue` verbs deliberately does not apply: `/triage` compares and swaps
/// one snapshot timestamp per call, so a silent second attempt would report a
/// receipt for a target the caller never proved fresh.
fn mutate_block_issue(
    arguments: &BlockIssueArguments,
    target: &FilingTarget,
    remove: bool,
) -> Result<Option<String>, EdgeFailure> {
    let authorization = authorization_request("", "", "", true);
    if let Err(reason) = authorized(&authorization) {
        return Err(EdgeFailure::new(
            &format!("live mutation authorization refused: {reason}"),
            BLOCK_ISSUE_EXIT_UNAUTHORIZED,
        ));
    }
    let repository = match target {
        FilingTarget::GitHub(repository) => repository,
        FilingTarget::GitLab(origin) => {
            return mutate_gitlab_block_issue(arguments, origin, &authorization, remove)
                .map(|()| None);
        }
    };
    let expected = arguments
        .triage_controlled
        .then(|| arguments.expected_updated_at.clone());
    let outcome = with_github_service(async |service, cancellation| {
        let blocker = match service
            .issue(repository, arguments.blocker, cancellation)
            .await
        {
            Ok(blocker) => blocker,
            Err(error) => {
                return Ok(Err(EdgeFailure::new(
                    &format!("blocker lookup failed for #{}: {error}", arguments.blocker),
                    BLOCK_ISSUE_EXIT_TRANSPORT,
                )));
            }
        };
        let edge = DependencyEdge {
            owner: repository.owner(),
            repo: repository.name(),
            client_issue: arguments.issue,
            blocker_id: blocker.id,
            expected_updated_at: expected.as_deref(),
            target_check: block_issue_target_check(arguments),
        };
        let receipt = if remove {
            service
                .remove_blocked_by(cancellation, &authorization, edge)
                .await
        } else {
            service
                .add_blocked_by(cancellation, &authorization, edge)
                .await
        };
        Ok(receipt
            .map(|receipt| receipt.updated_at().map(str::to_owned))
            .map_err(|error| block_issue_failure_from(&error)))
    });
    match outcome {
        Err(ServiceFailure::Setup(detail) | ServiceFailure::Operation(detail)) => {
            Err(EdgeFailure::new(&detail, BLOCK_ISSUE_EXIT_TRANSPORT))
        }
        Ok(result) => result,
    }
}

/// Apply one `/block-issue` link change between two GitLab issues.
///
/// Adding a link first proves the project offers blocking links. GitLab
/// reports no compare-and-swap timestamp here, so no `UPDATED_AT` is published.
fn mutate_gitlab_block_issue(
    arguments: &BlockIssueArguments,
    origin: &GitLabOrigin,
    authorization: &LiveMutationRequest<'_>,
    remove: bool,
) -> Result<(), EdgeFailure> {
    let outcome = with_gitlab_owner(origin, async |owner, cancellation| {
        if !remove {
            match require_gitlab_blocking_links(owner, origin, cancellation).await {
                Ok(()) => {}
                Err(BlockingLinksRefusal::Unavailable(detail)) => {
                    return Ok(Err(EdgeFailure::new(
                        &detail,
                        BLOCK_ISSUE_EXIT_PRECONDITION,
                    )));
                }
                Err(BlockingLinksRefusal::ProbeFailed(error)) => {
                    return Ok(Err(gitlab_block_issue_failure(&error)));
                }
            }
        }
        Ok(owner
            .set_blocked_by(
                cancellation,
                authorization,
                &origin.project,
                (arguments.issue, arguments.blocker),
                !remove,
                block_issue_target_check(arguments),
            )
            .await
            .map(drop)
            .map_err(|error| gitlab_block_issue_failure(&error)))
    });
    match outcome {
        Ok(result) => result,
        Err(ServiceFailure::Setup(detail) | ServiceFailure::Operation(detail)) => {
            Err(EdgeFailure::new(&detail, BLOCK_ISSUE_EXIT_TRANSPORT))
        }
    }
}

/// Classify one GitLab blocking-link error into its `/block-issue` exit code.
fn gitlab_block_issue_failure(error: &EpicForgeError) -> EdgeFailure {
    let code = match error.kind() {
        EpicForgeErrorKind::Permission => BLOCK_ISSUE_EXIT_UNAUTHORIZED,
        EpicForgeErrorKind::Unavailable | EpicForgeErrorKind::Conflict => {
            BLOCK_ISSUE_EXIT_PRECONDITION
        }
        EpicForgeErrorKind::Ambiguous | EpicForgeErrorKind::MalformedResponse => {
            BLOCK_ISSUE_EXIT_POSTCONDITION
        }
        _ => BLOCK_ISSUE_EXIT_TRANSPORT,
    };
    EdgeFailure {
        error: flat_error(&error.to_string(), BLOCK_ISSUE_ERROR_CHARS),
        code,
    }
}

/// Classify one adapter error into the `/block-issue` exit code it names.
fn block_issue_failure_from(error: &GitHubOperationError) -> EdgeFailure {
    let code = match error {
        GitHubOperationError::MutationRefused(_) => BLOCK_ISSUE_EXIT_UNAUTHORIZED,
        GitHubOperationError::StaleDependencyTarget
        | GitHubOperationError::ProtectedDependencyTarget
        | GitHubOperationError::SecuritySensitiveDependencyTarget => BLOCK_ISSUE_EXIT_PRECONDITION,
        GitHubOperationError::Malformed(_)
        | GitHubOperationError::RowPastBodyBound(_)
        | GitHubOperationError::GraphqlErrors
        | GitHubOperationError::AmbiguousMutation => BLOCK_ISSUE_EXIT_POSTCONDITION,
        _ => BLOCK_ISSUE_EXIT_TRANSPORT,
    };
    EdgeFailure {
        error: flat_error(&error.to_string(), BLOCK_ISSUE_ERROR_CHARS),
        code,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BLOCKED_BY_OPTIONS, BlockIssueArguments, EdgeArguments, EdgeAuthorization, EdgeFailure,
        RETRY_PAUSES, SUB_ISSUE_OPTIONS, add_blocked_by, add_sub_issue, apply_blocked_by,
        block_issue_failure_from, edge_failure_from, in_process_edge, is_rfc3339_timestamp,
        parse_block_issue_arguments, parse_edge_arguments, pause_before, plan_edge,
        resolve_block_issue_repo, transient, with_retries,
    };
    use larch_adapters::github::DependencyTargetCheck;
    use larch_adapters::github::GitHubOperationError;
    use larch_core::{GitHubRepositoryRef, SafeText};
    use std::{cell::Cell, ffi::OsString, process::ExitCode, time::Duration};
    use tokio::time::Instant;

    #[test]
    fn expected_updated_at_requires_a_zulu_rfc3339_instant() {
        for value in ["2026-08-14T12:00:00Z", "2026-08-14 12:00:00.5Z"] {
            assert!(is_rfc3339_timestamp(value), "{value}");
        }
        for value in [
            "2026-08-14T12:00:00z",
            "2026-08-14T12:00:00+00:00",
            "2026-08-14T12:00Z",
            "2026-02-30T12:00:00Z",
            "",
        ] {
            assert!(!is_rfc3339_timestamp(value), "{value}");
        }
    }

    fn arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_edge_scanner_reads_each_verbs_own_option_names() {
        let parsed = parse_edge_arguments(
            &arguments(&[
                "--client-issue",
                "10",
                "--blocker-issue",
                "11",
                "--blocker-id",
                "9001",
                "--repo",
                "o/r",
                "--operator-invoked",
            ]),
            BLOCKED_BY_OPTIONS,
        )
        .expect("a usable line");
        assert_eq!(
            parsed,
            EdgeArguments {
                subject: "10".to_owned(),
                object: "11".to_owned(),
                object_id: "9001".to_owned(),
                repo: "o/r".to_owned(),
                operator_invoked: true,
                ..EdgeArguments::default()
            }
        );
        // The sub-issue verb reads a different pair, so the blocked-by names
        // are unknown options there and vice versa.
        assert_eq!(
            parse_edge_arguments(&arguments(&["--client-issue", "10"]), SUB_ISSUE_OPTIONS)
                .expect_err("a refusal"),
            "Unknown option: --client-issue"
        );
        assert_eq!(
            parse_edge_arguments(&arguments(&["--parent-issue", "1"]), BLOCKED_BY_OPTIONS)
                .expect_err("a refusal"),
            "Unknown option: --parent-issue"
        );
        // A value-taking option that ends the line reads as unknown.
        assert_eq!(
            parse_edge_arguments(&arguments(&["--repo"]), BLOCKED_BY_OPTIONS)
                .expect_err("a refusal"),
            "Unknown option: --repo"
        );
        assert_eq!(
            parse_edge_arguments(&arguments(&["12"]), BLOCKED_BY_OPTIONS).expect_err("a refusal"),
            "Unknown option: 12"
        );
    }

    #[test]
    fn the_session_authorization_options_are_scanned_as_a_group() {
        let parsed = parse_edge_arguments(
            &arguments(&[
                "--parent-issue",
                "1",
                "--child-issue",
                "2",
                "--context-file",
                "/tmp/source-env.sh",
                "--run-id",
                "run-1",
                "--trusted-root",
                "/tmp/session",
            ]),
            SUB_ISSUE_OPTIONS,
        )
        .expect("a usable line");
        assert_eq!(parsed.context_file, "/tmp/source-env.sh");
        assert_eq!(parsed.run_id, "run-1");
        assert_eq!(parsed.trusted_root, "/tmp/session");
        assert!(!parsed.operator_invoked);
    }

    #[test]
    fn non_numeric_issue_numbers_refuse_before_authorization_is_consulted() {
        let refusal = plan_edge(
            &EdgeArguments {
                subject: "0".to_owned(),
                object: "2".to_owned(),
                ..EdgeArguments::default()
            },
            BLOCKED_BY_OPTIONS,
        )
        .expect_err("a refusal");
        assert_eq!(
            refusal,
            EdgeFailure {
                error: "client-issue and blocker-issue must be positive integers".to_owned(),
                code: 1,
            }
        );
        let refusal = plan_edge(
            &EdgeArguments {
                subject: "1".to_owned(),
                object: "2".to_owned(),
                object_id: "x".to_owned(),
                ..EdgeArguments::default()
            },
            SUB_ISSUE_OPTIONS,
        )
        .expect_err("a refusal");
        assert_eq!(
            refusal,
            EdgeFailure {
                error: "child-id must be a positive integer when provided".to_owned(),
                code: 1,
            }
        );
    }

    #[test]
    fn an_unauthorized_line_refuses_with_the_reserved_mutation_code() {
        for options in [BLOCKED_BY_OPTIONS, SUB_ISSUE_OPTIONS] {
            let refusal = plan_edge(
                &EdgeArguments {
                    subject: "1".to_owned(),
                    object: "2".to_owned(),
                    repo: "o/r".to_owned(),
                    ..EdgeArguments::default()
                },
                options,
            )
            .expect_err("an unauthorized line");
            assert_eq!(
                refusal,
                EdgeFailure {
                    error: "unauthorized-mutation:missing-operator-invoked-or-context-file"
                        .to_owned(),
                    code: 5,
                }
            );
            assert!(options.usage.contains(
                "[--operator-invoked | --context-file PATH --run-id ID --trusted-root PATH]"
            ));
        }
    }

    #[test]
    fn both_issue_graph_verbs_publish_their_complete_help() {
        for command in [
            add_blocked_by as fn(&[OsString]) -> ExitCode,
            add_sub_issue as fn(&[OsString]) -> ExitCode,
        ] {
            assert_eq!(command(&arguments(&["--help"])), ExitCode::SUCCESS);
            assert_eq!(command(&arguments(&["-h"])), ExitCode::SUCCESS);
        }
    }

    #[test]
    fn an_in_process_edge_rechecks_authorization_before_remote_setup() {
        let edge = in_process_edge(
            GitHubRepositoryRef::new("o", "r").expect("repository"),
            1,
            2,
            DependencyTargetCheck::Enforce,
            EdgeAuthorization::Session {
                context_file: "",
                run_id: "",
                trusted_root: "",
            },
        );
        assert_eq!(
            apply_blocked_by(&edge),
            Err("unauthorized-mutation:missing-operator-invoked-or-context-file".to_owned())
        );
    }

    #[test]
    fn only_transport_class_failures_are_worth_a_second_attempt() {
        assert!(transient(&GitHubOperationError::RateLimited));
        assert!(transient(&GitHubOperationError::AmbiguousMutation));
        for deterministic in [
            GitHubOperationError::DependencyFeatureUnavailable,
            GitHubOperationError::SubIssueFeatureUnavailable,
            GitHubOperationError::SubIssuePreconditionFailed,
            GitHubOperationError::Unauthorized,
            GitHubOperationError::MutationRefused("denied"),
            GitHubOperationError::StaleDependencyTarget,
            GitHubOperationError::Malformed("dependency mutation not reflected in read-back"),
            GitHubOperationError::RowPastBodyBound(SafeText::from_untrusted("comment 1")),
        ] {
            assert!(!transient(&deterministic), "{deterministic}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_transient_failure_is_retried_exactly_three_times_then_reported() {
        let attempts = Cell::new(0_usize);
        let outcome: Result<(), GitHubOperationError> = with_retries(|| {
            attempts.set(attempts.get() + 1);
            async { Err(GitHubOperationError::RateLimited) }
        })
        .await;

        assert_eq!(attempts.get(), 3, "three attempts, then exhaustion");
        assert_eq!(
            outcome.expect_err("exhausted"),
            GitHubOperationError::RateLimited
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_deterministic_failure_stops_after_its_only_attempt() {
        let attempts = Cell::new(0_usize);
        let outcome: Result<(), GitHubOperationError> = with_retries(|| {
            attempts.set(attempts.get() + 1);
            async { Err(GitHubOperationError::DependencyFeatureUnavailable) }
        })
        .await;

        assert_eq!(attempts.get(), 1, "a 404-class refusal is never retried");
        assert_eq!(
            outcome.expect_err("refused"),
            GitHubOperationError::DependencyFeatureUnavailable
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_recovered_attempt_reports_success_without_exhausting_the_budget() {
        let attempts = Cell::new(0_usize);
        let outcome: Result<u8, GitHubOperationError> = with_retries(|| {
            attempts.set(attempts.get() + 1);
            let first = attempts.get() == 1;
            async move {
                if first {
                    Err(GitHubOperationError::AmbiguousMutation)
                } else {
                    Ok(7)
                }
            }
        })
        .await;

        assert_eq!(attempts.get(), 2);
        assert_eq!(outcome.expect("the second attempt settled"), 7);
    }

    #[tokio::test(start_paused = true)]
    async fn the_pre_retry_pauses_are_ten_and_thirty_seconds_and_stop_there() {
        assert_eq!(
            RETRY_PAUSES,
            [Duration::from_secs(10), Duration::from_secs(30)]
        );
        let start = Instant::now();
        pause_before(0).await;
        assert_eq!(start.elapsed(), Duration::ZERO, "the first try never waits");
        pause_before(1).await;
        pause_before(2).await;
        assert_eq!(start.elapsed(), Duration::from_secs(40));
        // No fourth attempt exists, so no fourth pause is defined either.
        pause_before(3).await;
        assert_eq!(start.elapsed(), Duration::from_secs(40));
    }

    #[test]
    fn every_adapter_error_maps_to_one_issue_verb_refusal_class() {
        assert_eq!(
            edge_failure_from(&GitHubOperationError::MutationRefused("denied")).code,
            5
        );
        let unavailable = edge_failure_from(&GitHubOperationError::SubIssueFeatureUnavailable);
        assert_eq!(unavailable.code, 2);
        assert!(
            unavailable.error.starts_with("feature-unavailable: "),
            "{}",
            unavailable.error
        );
        assert_eq!(
            edge_failure_from(&GitHubOperationError::SubIssuePreconditionFailed).code,
            2
        );
    }

    #[test]
    fn the_block_issue_scanner_enforces_its_whole_flag_contract() {
        assert_eq!(
            parse_block_issue_arguments(
                &arguments(&[
                    "101",
                    "99",
                    "--repo",
                    "o/r",
                    "--operator-invoked",
                    "--triage-controlled",
                    "--expected-updated-at",
                    "2026-08-07T01:02:03Z",
                ]),
                "add-blocked-by"
            )
            .expect("a usable line"),
            BlockIssueArguments {
                issue: 101,
                blocker: 99,
                repo: "o/r".to_owned(),
                triage_controlled: true,
                expected_updated_at: "2026-08-07T01:02:03Z".to_owned(),
            }
        );
        for (line, message) in [
            (&["1"][..], "Usage: add-blocked-by <ISSUE_A> <ISSUE_B>"),
            (&["1", "2", "3"][..], "Usage: add-blocked-by <ISSUE_A>"),
            (&["--bogus"][..], "Unknown flag: --bogus"),
            (&["--repo"][..], "--repo requires a value"),
            (&["--repo", ""][..], "--repo requires a value"),
            (
                &["0", "2", "--operator-invoked"][..],
                "Issue numbers must be positive integers (>=1)",
            ),
            (
                &["1", "2"][..],
                "live mutation authorization refused: --operator-invoked is required",
            ),
            (
                &["1", "2", "--operator-invoked", "--triage-controlled"][..],
                "triage-controlled mutation requires a valid --expected-updated-at",
            ),
            (
                &[
                    "1",
                    "2",
                    "--operator-invoked",
                    "--triage-controlled",
                    "--expected-updated-at",
                    "yesterday",
                ][..],
                "triage-controlled mutation requires a valid --expected-updated-at",
            ),
            (
                &[
                    "1",
                    "2",
                    "--operator-invoked",
                    "--expected-updated-at",
                    "2026-08-07T01:02:03Z",
                ][..],
                "--expected-updated-at requires --triage-controlled",
            ),
            (
                &["1", "2", "--operator-invoked", "--repo", "not-a-slug"][..],
                "--repo must be exactly owner/name",
            ),
        ] {
            // An explicit slug is checked against the forge of `origin`, in
            // the repository-resolution step that follows the scanner.
            let refusal = parse_block_issue_arguments(&arguments(line), "add-blocked-by")
                .and_then(resolve_block_issue_repo)
                .expect_err("a refusal");
            assert_eq!(refusal.code, 2, "{line:?}");
            assert!(
                refusal.error.starts_with(message),
                "{line:?}: {}",
                refusal.error
            );
        }
    }

    #[test]
    fn every_adapter_error_maps_to_one_block_issue_exit_class() {
        for (error, code) in [
            (GitHubOperationError::MutationRefused("denied"), 3),
            (GitHubOperationError::StaleDependencyTarget, 4),
            (GitHubOperationError::ProtectedDependencyTarget, 4),
            (GitHubOperationError::SecuritySensitiveDependencyTarget, 4),
            (GitHubOperationError::Unauthorized, 7),
            (GitHubOperationError::RateLimited, 7),
            (GitHubOperationError::DependencyFeatureUnavailable, 7),
            (GitHubOperationError::AmbiguousMutation, 8),
            (GitHubOperationError::GraphqlErrors, 8),
            (
                GitHubOperationError::Malformed("dependency mutation not reflected in read-back"),
                8,
            ),
            (
                GitHubOperationError::RowPastBodyBound(SafeText::from_untrusted("comment 1")),
                8,
            ),
        ] {
            assert_eq!(block_issue_failure_from(&error).code, code, "{error}");
        }
    }
}

#[cfg(test)]
mod gitlab_tests {
    use super::{
        BLOCK_ISSUE_EXIT_POSTCONDITION, BLOCK_ISSUE_EXIT_PRECONDITION, BLOCK_ISSUE_EXIT_TRANSPORT,
        BLOCK_ISSUE_EXIT_UNAUTHORIZED, BLOCK_ISSUE_EXIT_USAGE, BlockIssueArguments,
        BlockingLinksRefusal, EdgeAuthorization, add_blocked_by, apply_blocked_by, apply_sub_issue,
        block_issue_add, block_issue_remove, gitlab_block_issue_failure, in_process_edge_with_id,
        mutate_block_issue, resolve_block_issue_repo,
    };
    use crate::{
        gitlab_service::{with_test_gitlab, with_test_lifecycle},
        issue_create_commands::FilingTarget,
    };
    use larch_adapters::{forge::GitLabOrigin, github::DependencyTargetCheck};
    use larch_core::{
        epic_forge::{EpicForgeError, EpicForgeErrorKind},
        gitlab::{GitLabHost, GitLabProjectPath},
    };
    use larch_test_support::{IssueTracker, ServedTracker, serve_gitlab};
    use std::process::ExitCode;

    fn origin() -> GitLabOrigin {
        GitLabOrigin {
            host: GitLabHost::parse("gitlab.example.com").expect("host"),
            project: GitLabProjectPath::parse("g/p").expect("project"),
        }
    }

    fn serve_tracker(blocking_links: bool) -> ServedTracker {
        let mut tracker = IssueTracker::with_open_issues(3);
        tracker.blocking_links = blocking_links;
        serve_gitlab(tracker).expect("tracker")
    }

    fn edge(client: u64, blocker: u64) -> super::LiveEdge {
        in_process_edge_with_id(
            FilingTarget::GitLab(origin()),
            client,
            blocker,
            None,
            DependencyTargetCheck::Enforce,
            EdgeAuthorization::OperatorInvoked,
        )
    }

    fn block(issue: u64, blocker: u64) -> BlockIssueArguments {
        BlockIssueArguments {
            issue,
            blocker,
            ..BlockIssueArguments::default()
        }
    }

    #[test]
    fn issue_add_blocked_by_links_gitlab_issues_idempotently() {
        let served = serve_tracker(true);
        let outcomes = with_test_gitlab(origin(), served.stub.base_url(), || {
            [apply_blocked_by(&edge(3, 1)), apply_blocked_by(&edge(3, 1))]
        });
        assert_eq!(outcomes, [Ok(()), Ok(())]);
        assert_eq!(served.snapshot().issues[&3].blocked_by, [1]);
        let sub_issue = with_test_gitlab(origin(), served.stub.base_url(), || {
            apply_sub_issue(&edge(3, 1))
        });
        assert!(
            sub_issue
                .expect_err("GitHub-only")
                .error
                .contains("GitHub-only")
        );
        served.stub.finish().expect("stub");
    }

    #[test]
    fn a_checked_link_reads_its_target_by_the_configured_lifecycle_names() {
        use larch_core::env;
        let arguments = |values: &[&str]| {
            values
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        let edge_verb = arguments(&[
            "--client-issue",
            "3",
            "--blocker-issue",
            "1",
            "--operator-invoked",
        ]);
        let block_issue = arguments(&["3", "1", "--operator-invoked"]);
        let status: &[_] = &[(env::LARCH_GITLAB_STATUS_IMPLEMENTING, "Building")];
        let label: &[_] = &[(env::LARCH_GITLAB_LABEL_IMPLEMENTING, "wip")];
        // A comma makes the label setting malformed.
        let invalid: &[_] = &[(env::LARCH_GITLAB_LABEL_IMPLEMENTING, "a,b")];
        for (settings, held_by_status, held_by_label) in [
            (status, Some("Building"), None),
            (label, None, Some("wip")),
            (invalid, None, None),
        ] {
            let mut tracker = IssueTracker::with_open_issues(3);
            let target = tracker.issues.get_mut(&3).expect("target");
            target.status = held_by_status.map(str::to_owned);
            target.labels = held_by_label.into_iter().map(str::to_owned).collect();
            let served = serve_gitlab(tracker).expect("tracker");
            let run = |action: &dyn Fn() -> ExitCode| {
                with_test_gitlab(origin(), served.stub.base_url(), || {
                    with_test_lifecycle(settings, action)
                })
            };
            let links = || served.snapshot().issues[&3].blocked_by.clone();
            assert_ne!(run(&|| add_blocked_by(&edge_verb)), ExitCode::SUCCESS);
            assert_ne!(run(&|| block_issue_add(&block_issue)), ExitCode::SUCCESS);
            assert_eq!(links(), [] as [u64; 0], "{settings:?}");

            // The batch's own new issue is not checked, so no setting stops it.
            let own = super::LiveEdge {
                target_check: DependencyTargetCheck::OwnTarget,
                ..edge(3, 1)
            };
            let linked = with_test_gitlab(origin(), served.stub.base_url(), || {
                with_test_lifecycle(settings, || apply_blocked_by(&own))
            });
            assert_eq!(linked, Ok(()), "{settings:?}");
            assert_ne!(run(&|| block_issue_remove(&block_issue)), ExitCode::SUCCESS);
            assert_eq!(links(), [1], "{settings:?}");
            served.stub.finish().expect("stub");
        }
    }

    #[test]
    fn issue_add_blocked_by_refuses_a_project_without_blocking_links() {
        let served = serve_tracker(false);
        let refusal = with_test_gitlab(origin(), served.stub.base_url(), || {
            apply_blocked_by(&edge(3, 1))
        })
        .expect_err("no blocking links");
        assert!(
            refusal.starts_with("feature-unavailable: blocking-links-unavailable: "),
            "{refusal}"
        );
        assert_eq!(served.snapshot().issues[&3].blocked_by, [] as [u64; 0]);
        served.stub.finish().expect("stub");
    }

    #[test]
    fn block_issue_adds_and_removes_gitlab_links_and_refuses_github_only_modes() {
        let served = serve_tracker(true);
        let base = served.stub.base_url().to_owned();
        let target = FilingTarget::GitLab(origin());
        with_test_gitlab(origin(), &base, || {
            let (arguments, resolved) =
                resolve_block_issue_repo(block(3, 2)).expect("the origin project");
            assert!(matches!(resolved, FilingTarget::GitLab(_)));
            assert_eq!(mutate_block_issue(&arguments, &resolved, false), Ok(None));
            let named = BlockIssueArguments {
                repo: "g/p".to_owned(),
                ..block(3, 2)
            };
            assert!(resolve_block_issue_repo(named).is_ok());
            for refused in [
                BlockIssueArguments {
                    repo: "other/project".to_owned(),
                    ..block(3, 2)
                },
                BlockIssueArguments {
                    triage_controlled: true,
                    expected_updated_at: "2026-12-01T00:00:00Z".to_owned(),
                    ..block(3, 2)
                },
            ] {
                let failure = resolve_block_issue_repo(refused).expect_err("refused");
                assert_eq!(failure.code, BLOCK_ISSUE_EXIT_USAGE, "{}", failure.error);
            }
        });
        assert_eq!(served.snapshot().issues[&3].blocked_by, [2]);
        with_test_gitlab(origin(), &base, || {
            assert_eq!(mutate_block_issue(&block(3, 2), &target, true), Ok(None));
        });
        assert_eq!(served.snapshot().issues[&3].blocked_by, [] as [u64; 0]);
        served.stub.finish().expect("stub");

        let unavailable = serve_tracker(false);
        let failure = with_test_gitlab(origin(), unavailable.stub.base_url(), || {
            mutate_block_issue(&block(3, 2), &target, false)
        })
        .expect_err("no blocking links");
        assert_eq!(failure.code, BLOCK_ISSUE_EXIT_PRECONDITION);
        assert!(
            failure.error.starts_with("blocking-links-unavailable: "),
            "{}",
            failure.error
        );
        unavailable.stub.finish().expect("stub");
    }

    #[test]
    fn the_gitlab_link_commands_run_end_to_end_and_refuse_another_project() {
        let served = serve_tracker(true);
        let arguments = |values: &[&str]| {
            values
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
        };
        let codes = with_test_gitlab(origin(), served.stub.base_url(), || {
            [
                add_blocked_by(&arguments(&[
                    "--client-issue",
                    "3",
                    "--blocker-issue",
                    "1",
                    "--operator-invoked",
                ])),
                add_blocked_by(&arguments(&[
                    "--client-issue",
                    "3",
                    "--blocker-issue",
                    "1",
                    "--repo",
                    "other/p",
                    "--operator-invoked",
                ])),
                block_issue_add(&arguments(&["2", "1", "--operator-invoked"])),
                block_issue_remove(&arguments(&["2", "1", "--operator-invoked"])),
                block_issue_add(&arguments(&[
                    "2",
                    "1",
                    "--repo",
                    "other/p",
                    "--operator-invoked",
                ])),
            ]
        });
        assert_eq!(
            codes,
            [
                ExitCode::SUCCESS,
                ExitCode::from(2),
                ExitCode::SUCCESS,
                ExitCode::SUCCESS,
                ExitCode::from(BLOCK_ISSUE_EXIT_USAGE),
            ]
        );
        let tracker = served.snapshot();
        assert_eq!(tracker.issues[&3].blocked_by, [1]);
        assert_eq!(tracker.issues[&2].blocked_by, [] as [u64; 0]);
        served.stub.finish().expect("stub");
    }

    #[test]
    fn a_failed_capability_read_is_reported_as_itself() {
        let failed = BlockingLinksRefusal::ProbeFailed(EpicForgeError::new(
            EpicForgeErrorKind::Transport,
            "down",
        ));
        assert_eq!(
            failed.detail(),
            "blocking-links-probe-failed: forge transport failure: down"
        );
        let unavailable =
            BlockingLinksRefusal::Unavailable("blocking-links-unavailable: no".into());
        assert_eq!(unavailable.detail(), "blocking-links-unavailable: no");
    }

    #[test]
    fn every_gitlab_link_failure_maps_to_one_block_issue_exit_class() {
        for (kind, code) in [
            (
                EpicForgeErrorKind::Permission,
                BLOCK_ISSUE_EXIT_UNAUTHORIZED,
            ),
            (
                EpicForgeErrorKind::Unavailable,
                BLOCK_ISSUE_EXIT_PRECONDITION,
            ),
            (EpicForgeErrorKind::Conflict, BLOCK_ISSUE_EXIT_PRECONDITION),
            (
                EpicForgeErrorKind::Ambiguous,
                BLOCK_ISSUE_EXIT_POSTCONDITION,
            ),
            (
                EpicForgeErrorKind::MalformedResponse,
                BLOCK_ISSUE_EXIT_POSTCONDITION,
            ),
            (EpicForgeErrorKind::NotFound, BLOCK_ISSUE_EXIT_TRANSPORT),
            (EpicForgeErrorKind::Transport, BLOCK_ISSUE_EXIT_TRANSPORT),
        ] {
            let failure = gitlab_block_issue_failure(&EpicForgeError::new(kind, "detail"));
            assert_eq!(failure.code, code, "{kind:?}");
            assert!(failure.error.ends_with("detail"), "{kind:?}");
        }
    }
}
