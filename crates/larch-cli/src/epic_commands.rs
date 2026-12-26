//! The eight `/epic` verbs that prepare a source issue, own its record,
//! and close the run out.
//!
//! `/epic` files a flat set of leaf issues from one approved decomposition.
//! The skill decides what the leaves are; these verbs decide what survives a
//! crash between two of them:
//!
//! * `prepare` reads the source issue once and refuses everything the flow
//!   cannot convert — a closed issue, a pull request, an issue already carrying
//!   a plan block, and an ambiguous record-less `[UMBRELLA]`. A record-less
//!   epic is adopted only after its graph has no ambiguous larch-owned
//!   state. The one
//!   protected-title carve-out is the prepared-partition path, and it is only
//!   reachable with `--managed-partition true`.
//! * `persist-proposal` publishes the record before any leaf is filed, either
//!   from a caller-drafted record or from an exact parent-approved partition
//!   whose batch and edge list are read only through their declared roots.
//! * `mark-in-flight` and `record-resolved` advance the filing state.
//!   `reconcile-in-flight` can restore an entire GitHub proposal and pending
//!   batch from the protected record and its authenticated comments.
//! * `mutate` verifies the parts before publishing the record, then writes
//!   the epic and later checkpoints through the shared mutation owner. An
//!   adopted epic keeps its exact `[UMBRELLA]` or `[EPIC]` title.
//! * `verify` proves every recorded leaf is resolved, still on contract, and
//!   still the exact issue the record bound it to, and only then publishes the
//!   completion sentinel. `verify-completion` is the parent's half of that
//!   proof: it rebuilds the expected sentinel from the batch it approved and
//!   compares every row. It publishes the epic as `EPIC_REF=owner/repo#N`.
//!
//! Every refusal publishes `EPIC_FAILED=true` and one stable `REASON=`
//! token at exit code 2, matching the Python contract callers branch on. Issue
//! text and stored records are untrusted (G-Sec-2): they are hashed, compared,
//! and re-rendered, never interpreted.

use crate::{
    epic_forge_commands::{RECOVERY_WINDOW, github_resume, github_sync},
    github_repository_resolution::validate_repo_slug,
    github_service::{ServiceFailure, with_github_service_policy},
    issue_mutation_support::authorization_request,
};
use larch_adapters::{
    ConfinedPath, PathIntent, TemporaryRoot, atomic_write_utf8,
    github::{DependencyRef, IssueMutationOwner, OctocrabGitHubService},
    read_utf8,
    runtime::Cancellation,
};
use larch_core::epic_lift_removal::{LIFT_SECTION_NEEDS_APPROVAL, unfiled_lift};
use larch_core::implement_epic::lift::carries_lift_section;
use larch_core::{
    ADOPTED_EPIC_SOURCE, ADOPTED_UMBRELLA_SOURCE, CandidateIssue, CompletionSentinel,
    DescriptionWriter, EpicSnapshot, GitHubIssueState, GitHubService, GitHubTransportPolicy,
    IssueMutationField, IssueMutationRequest, ProposalRecord, RemoteLeaf, ResolvedLeaf,
    check_leaf_cap, check_shared_description_write, classify_epic_source,
    completion_sentinel_for_record, emit_kv,
    epic_parts::{GITHUB_DESCRIPTION_LIMIT, check_description, description_record},
    expected_completion_sentinel,
    gitlab::GitLabProjectPath,
    has_proposal_token, is_epic_title, is_managed_partition_title, is_positive_decimal,
    mark_leaf_in_flight, parse_drafted_proposal, parse_gitlab_proposal, parse_proposal,
    prepare_proposal_from_batch, reconcile_in_flight, record_leaf_resolved,
    refuse_marked_blocked_leaf, render_proposal, render_snapshot, validate_final_epic,
    verify_graph_state,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// Exit code every refused epic verb reports.
const EXIT_REFUSED: u8 = 2;
/// Mode bits a published record and snapshot carry.
pub const RECORD_MODE: u32 = 0o600;
/// Stable refusal emitted when a record-less epic is still blocked.
const OPEN_BLOCKERS: &str = "open-blockers";

const PREPARE_USAGE: &str = "Usage: epic prepare --repo OWNER/REPO --issue N --output PATH [--managed-partition true|false]";
const PERSIST_PROPOSAL_USAGE: &str = "Usage: epic persist-proposal (--proposal PATH --output PATH | --snapshot PATH --batch-input PATH [--deps PATH] --output PATH --issue-input-output PATH --deps-output PATH | --snapshot PATH --prepared-root PATH --prepared-input PATH --prepared-deps PATH --completion-sentinel PATH --output-root PATH --output PATH --issue-input-output PATH --deps-output PATH)\n--proposal must name a ProposalRecord JSON object with epic, repository, expected_updated_at, common_context, and non-empty leaves; see larch_core::issue::epic::ProposalRecord.";
const MARK_IN_FLIGHT_USAGE: &str =
    "Usage: epic mark-in-flight --proposal PATH (--identity SHA256 | --all-pending true)";
const RECORD_RESOLVED_USAGE: &str = "Usage: epic record-resolved --proposal PATH --identity SHA256 --number N --url URL [--issue-id ID]";
const RECONCILE_IN_FLIGHT_USAGE: &str = "Usage: epic reconcile-in-flight (--repo OWNER/REPO --issue N --output PATH --issue-input-output PATH [--approved-batch SHA256] [--sentinel-file PATH --sentinel-root PATH --prepared-input PATH --prepared-deps PATH] | --proposal PATH --identity SHA256 --candidates PATH)";
const MUTATE_USAGE: &str = "Usage: epic mutate --repo OWNER/REPO --issue N --title TITLE (--proposal PATH [--snapshot PATH] [--approved-batch SHA256] | --body-file PATH) [--managed-partition true|false] [--adopted-epic true|false]";
const VERIFY_USAGE: &str = "Usage: epic verify --proposal PATH --leaves PATH [--sentinel-file PATH --sentinel-root PATH --prepared-input PATH --prepared-deps PATH]";
const VERIFY_COMPLETION_USAGE: &str = "Usage: epic verify-completion --repo OWNER/REPO --issue N --sentinel-file PATH --sentinel-root PATH --prepared-input PATH --prepared-deps PATH";

/// Publish the refusal contract two rows at a time and report its exit code.
fn refuse(reason: &str) -> ExitCode {
    emit_kv("EPIC_FAILED", "true");
    emit_kv("REASON", reason);
    ExitCode::from(EXIT_REFUSED)
}

/// Print the owning verb's usage whenever the stable refusal reason is usage.
pub fn refuse_with_usage(reason: &str, usage: &str) -> ExitCode {
    if reason == "usage" {
        eprintln!("{usage}");
    }
    refuse(reason)
}

/// Honor the raw-parser help spelling before interpreting the remaining line.
pub fn help_requested(arguments: &[OsString], usage: &str) -> Option<ExitCode> {
    if arguments
        .iter()
        .any(|argument| matches!(argument.to_str(), Some("-h" | "--help")))
    {
        eprintln!("{usage}");
        Some(ExitCode::SUCCESS)
    } else {
        None
    }
}

/// Read one strict `--flag value` command line, as the Python readers did.
///
/// Every token must name a permitted flag that has not been seen and must be
/// followed by its value; anything else is a usage refusal. There are no
/// positional arguments, no `=` spellings, and no repeats.
pub fn parse_values(
    arguments: &[OsString],
    permitted: &[&str],
) -> Option<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    let mut index = 0;
    while index < arguments.len() {
        let flag = arguments[index].to_str()?;
        if !permitted.contains(&flag) || values.contains_key(flag) || index + 1 >= arguments.len() {
            return None;
        }
        let value = arguments[index + 1].to_str()?;
        let _ = values.insert(flag.to_owned(), value.to_owned());
        index += 2;
    }
    Some(values)
}

/// Report whether every required flag is present.
pub fn has_required(values: &BTreeMap<String, String>, required: &[&str]) -> bool {
    required.iter().all(|flag| values.contains_key(*flag))
}

/// Read one optional boolean flag, refusing any word other than `true` or `false`.
fn optional_boolean(values: &BTreeMap<String, String>, flag: &str) -> Option<bool> {
    match values.get(flag).map_or("false", String::as_str) {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Read the optional `--managed-partition` boolean.
fn managed_partition(values: &BTreeMap<String, String>) -> Option<bool> {
    optional_boolean(values, "--managed-partition")
}

/// Read the optional `--adopted-epic` boolean.
fn adopted_epic(values: &BTreeMap<String, String>) -> Option<bool> {
    optional_boolean(values, "--adopted-epic")
}

/// Resolve one command-line path against the working directory.
fn absolute(path: &str, reason: &'static str) -> Result<PathBuf, &'static str> {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Ok(candidate.to_path_buf());
    }
    env::current_dir()
        .map(|directory| directory.join(candidate))
        .map_err(|_| reason)
}

/// Re-anchor one declared path onto the canonical spelling of its root.
///
/// A trusted root is canonical, so a path declared through a platform alias
/// such as the macOS `/tmp` would otherwise read as an escape. Containment is
/// still decided by the declared spelling, exactly as the Python owner decided
/// it, and the confinement below re-checks the result for traversal, symlinked
/// components, and file type.
fn anchored(
    root: &TemporaryRoot,
    declared_root: &Path,
    path: &Path,
    intent: PathIntent,
    reason: &'static str,
) -> Result<ConfinedPath, &'static str> {
    let relative = path.strip_prefix(declared_root).map_err(|_| reason)?;
    root.confine(root.path().join(relative), intent)
        .map_err(|_| reason)
}

/// Publish one artifact atomically through its own parent directory.
///
/// The parent is resolved as a trusted root, so the published leaf may not be a
/// symlink and the write cannot follow one out of the directory the caller
/// named.
pub fn publish(path: &str, text: &str, reason: &'static str) -> Result<(), &'static str> {
    let target = absolute(path, reason)?;
    let parent = target.parent().ok_or(reason)?;
    let root = TemporaryRoot::resolve(Some(parent)).map_err(|_| reason)?;
    let confined = anchored(&root, parent, &target, PathIntent::Write, reason)?;
    atomic_write_utf8(&confined, text, RECORD_MODE).map_err(|_| reason)
}

/// Read one durable record from a caller-named path.
///
/// A GitHub record names its epic by issue number and its repository by
/// slug. A GitLab record names its group epic as `group&iid` and the project
/// its leaves are filed in; it is read only when the GitHub grammar refuses.
pub fn load_record(path: &str) -> Result<ProposalRecord, &'static str> {
    let text = fs::read_to_string(path).map_err(|_| "invalid-proposal-record")?;
    let record = match parse_proposal(&text) {
        Ok(record) if validate_repo_slug(&record.repository) => return Ok(record),
        Ok(_) => return Err("invalid-proposal-record"),
        Err(github) => parse_gitlab_proposal(&text).map_err(|_| github.reason())?,
    };
    if GitLabProjectPath::parse(&record.repository).is_ok() {
        Ok(record)
    } else {
        Err("invalid-proposal-record")
    }
}

/// Read one caller-drafted record with actionable leaf-contract refusals.
fn load_drafted_record(path: &str) -> Result<ProposalRecord, &'static str> {
    let text = fs::read_to_string(path).map_err(|_| "invalid-proposal-record")?;
    let record = parse_drafted_proposal(&text).map_err(larch_core::EpicRefusal::reason)?;
    if validate_repo_slug(&record.repository) {
        Ok(record)
    } else {
        Err("invalid-proposal-record")
    }
}

/// Publish one record after proving it stays inside the leaf bound.
pub fn persist_record(path: &str, record: &ProposalRecord) -> Result<(), &'static str> {
    check_leaf_cap(record).map_err(larch_core::EpicRefusal::reason)?;
    publish(path, &render_proposal(record), "proposal-write-failed")
}

/// The one GitHub effect `/epic` preparation performs, behind one seam.
///
/// Preparation is a judgement about a source issue: which titles and bodies may
/// become an epic, which may resume one, and which may not be touched at
/// all. That judgement is only testable if the read is replaceable, so it goes
/// through this trait and the live implementation provides only graph evidence.
struct SnapshotRead {
    snapshot: EpicSnapshot,
    adoption_safe: bool,
}

trait SnapshotSource {
    /// Read one bounded source snapshot, or name the refusal reason.
    fn read(&self, repository: &str, issue: &str) -> Result<SnapshotRead, &'static str>;
}

/// The live source: one typed issue read through the hardened GitHub client.
struct LiveSnapshotSource;

impl SnapshotSource for LiveSnapshotSource {
    fn read(&self, repository: &str, issue: &str) -> Result<SnapshotRead, &'static str> {
        if !validate_repo_slug(repository) || !is_positive_decimal(issue) {
            return Err("invalid-identity");
        }
        let reference = crate::github_repository_resolution::repository_ref(repository)
            .map_err(|()| "invalid-identity")?;
        let number: u64 = issue.parse().map_err(|_| "invalid-identity")?;
        let source = match with_github_service_policy(
            GitHubTransportPolicy::epic(),
            async |service, cancellation| {
                read_source_snapshot(service, cancellation, &reference, repository, issue, number)
                    .await
            },
        ) {
            Ok(source) => source,
            Err(ServiceFailure::Operation(reason)) if reason == "invalid-read-back" => {
                return Err("invalid-read-back");
            }
            Err(ServiceFailure::Operation(reason)) if reason == OPEN_BLOCKERS => {
                return Err(OPEN_BLOCKERS);
            }
            Err(ServiceFailure::Setup(_) | ServiceFailure::Operation(_)) => {
                return Err("read-failed");
            }
        };
        Ok(source)
    }
}

async fn read_source_snapshot(
    service: &OctocrabGitHubService,
    cancellation: &Cancellation,
    reference: &larch_core::GitHubRepositoryRef,
    repository: &str,
    issue: &str,
    number: u64,
) -> Result<SnapshotRead, String> {
    let subject = read_issue(service, cancellation, reference, number).await?;
    // `gh issue view` refused a pull request number outright, so the
    // observable Python outcome for one was the transport refusal below.
    if subject.is_pull_request || subject.number != number {
        return Err("read-failed".to_owned());
    }
    // The freshness field is republished as a contract row, so a value that
    // could forge a second row is refused the way Python refused one whose
    // shape was not an exact UTC timestamp.
    if subject.updated_at.is_empty() || subject.updated_at.contains(['\r', '\n']) {
        return Err("invalid-read-back".to_owned());
    }
    let adoption_safe = subject.state == GitHubIssueState::Open
        && is_epic_title(&subject.title)
        && !has_proposal_token(&subject.body)
        && adoption_graph_is_unambiguous(service, cancellation, reference, number).await?;
    Ok(SnapshotRead {
        snapshot: EpicSnapshot {
            repository: repository.to_owned(),
            number: issue.to_owned(),
            title: subject.title,
            body: subject.body,
            state: match subject.state {
                GitHubIssueState::Open => "OPEN",
                GitHubIssueState::Closed | GitHubIssueState::All => "CLOSED",
            }
            .to_owned(),
            updated_at: subject.updated_at,
            adopted_epic: false,
        },
        adoption_safe,
    })
}

/// Prove a record-less epic has no graph state that blocks its adoption.
///
/// Closed blockers are already satisfied and need no inspection. An open
/// blocker means the epic is not ready, while direct children make the
/// graph incompatible. Dependency metadata supplies those facts, so this must
/// never fetch a blocker issue or its body.
pub async fn adoption_graph_is_unambiguous(
    service: &OctocrabGitHubService,
    cancellation: &Cancellation,
    reference: &larch_core::GitHubRepositoryRef,
    epic: u64,
) -> Result<bool, String> {
    let direct_children = service
        .list_sub_issues(cancellation, reference.owner(), reference.name(), epic)
        .await
        .map_err(|error| error.to_string())?;
    if !direct_children.is_empty() {
        return Ok(false);
    }
    let blockers = service
        .list_blocked_by(cancellation, reference.owner(), reference.name(), epic)
        .await
        .map_err(|error| error.to_string())?;
    if blockers.iter().any(DependencyRef::is_open) {
        return Err(OPEN_BLOCKERS.to_owned());
    }
    Ok(true)
}

async fn read_issue(
    service: &OctocrabGitHubService,
    cancellation: &Cancellation,
    reference: &larch_core::GitHubRepositoryRef,
    number: u64,
) -> Result<larch_core::GitHubIssue, String> {
    service
        .issue(reference, number, cancellation)
        .await
        .map_err(|error| error.to_string())
}

/// Validate one source issue and publish its bounded snapshot.
pub fn prepare(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, PREPARE_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(
        arguments,
        &["--repo", "--issue", "--output", "--managed-partition"],
    ) else {
        return refuse_with_usage("usage", PREPARE_USAGE);
    };
    if !has_required(&values, &["--repo", "--issue", "--output"]) {
        return refuse_with_usage("usage", PREPARE_USAGE);
    }
    let Some(managed) = managed_partition(&values) else {
        return refuse_with_usage("usage", PREPARE_USAGE);
    };
    match prepare_with(
        &LiveSnapshotSource,
        &values["--repo"],
        &values["--issue"],
        &values["--output"],
        managed,
    ) {
        Ok(updated_at) => {
            emit_kv("EPIC_READY", "true");
            emit_kv("UPDATED_AT", &updated_at);
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, PREPARE_USAGE),
    }
}

/// Read, classify, and publish one source snapshot; report its freshness field.
fn prepare_with(
    source: &impl SnapshotSource,
    repository: &str,
    issue: &str,
    output: &str,
    managed: bool,
) -> Result<String, &'static str> {
    let mut source = source.read(repository, issue)?;
    let classification = classify_epic_source(
        &source.snapshot.title,
        &source.snapshot.body,
        &source.snapshot.state,
        managed,
        source.adoption_safe,
    )
    .map_err(larch_core::EpicRefusal::reason)?;
    source.snapshot.adopted_epic = classification.is_adopted();
    publish(
        output,
        &render_snapshot(&source.snapshot),
        "snapshot-failed",
    )?;
    Ok(source.snapshot.updated_at)
}

/// Publish the durable record, from a drafted record or a parent partition.
pub fn persist_proposal(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, PERSIST_PROPOSAL_USAGE) {
        return exit_code;
    }
    let prepared_flags = [
        "--snapshot",
        "--prepared-root",
        "--prepared-input",
        "--prepared-deps",
        "--completion-sentinel",
        "--output-root",
        "--output",
        "--issue-input-output",
        "--deps-output",
    ];
    let standard_required = [
        "--snapshot",
        "--batch-input",
        "--output",
        "--issue-input-output",
        "--deps-output",
    ];
    let permitted = [
        "--proposal",
        "--snapshot",
        "--batch-input",
        "--deps",
        "--prepared-root",
        "--prepared-input",
        "--prepared-deps",
        "--completion-sentinel",
        "--output-root",
        "--output",
        "--issue-input-output",
        "--deps-output",
    ];
    if let Some(exit_code) = refuse_lift_options(arguments) {
        return exit_code;
    }
    let Some(values) = parse_values(arguments, &permitted) else {
        return refuse_with_usage("usage", PERSIST_PROPOSAL_USAGE);
    };
    if values.contains_key("--proposal") {
        if values.len() != 2 || !values.contains_key("--output") {
            return refuse_with_usage("usage", PERSIST_PROPOSAL_USAGE);
        }
        return match load_drafted_record(&values["--proposal"]).and_then(|record| {
            refuse_lift_section(record.leaves.iter().map(|leaf| leaf.body.as_str()))?;
            refuse_marked_blocked_leaf(&record).map_err(larch_core::EpicRefusal::reason)?;
            persist_record(&values["--output"], &record)
        }) {
            Ok(()) => {
                emit_kv("PROPOSAL_PERSISTED", "true");
                ExitCode::SUCCESS
            }
            Err(reason) => refuse_with_usage(reason, PERSIST_PROPOSAL_USAGE),
        };
    }
    if values.contains_key("--batch-input") {
        if !has_required(&values, &standard_required)
            || values.keys().any(|flag| {
                !standard_required.contains(&flag.as_str()) && flag.as_str() != "--deps"
            })
        {
            return refuse_with_usage("usage", PERSIST_PROPOSAL_USAGE);
        }
        return match persist_standard_proposal(&values) {
            Ok(leaves) => {
                emit_kv("PROPOSAL_PERSISTED", "true");
                emit_kv("LEAF_COUNT", &leaves.to_string());
                ExitCode::SUCCESS
            }
            Err(reason) => refuse_with_usage(reason, PERSIST_PROPOSAL_USAGE),
        };
    }
    if values.len() != prepared_flags.len() {
        return refuse_with_usage("usage", PERSIST_PROPOSAL_USAGE);
    }
    match persist_prepared_proposal(&values) {
        Ok(leaves) => {
            emit_kv("PROPOSAL_PERSISTED", "true");
            emit_kv("LEAF_COUNT", &leaves.to_string());
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, PERSIST_PROPOSAL_USAGE),
    }
}

/// The inferred scratch root for one standard-path proposal composition.
pub struct StandardRoot {
    root: TemporaryRoot,
    declared: PathBuf,
}

impl StandardRoot {
    /// Infer the root from the source snapshot and reject every escaping path.
    pub fn from_snapshot(path: &str) -> Result<Self, &'static str> {
        let snapshot = absolute(path, "invalid-standard-path")?;
        let declared = snapshot
            .parent()
            .ok_or("invalid-standard-path")?
            .to_path_buf();
        let root = TemporaryRoot::resolve(Some(&declared)).map_err(|_| "invalid-standard-path")?;
        Ok(Self { root, declared })
    }

    pub fn confine(&self, path: &str, intent: PathIntent) -> Result<ConfinedPath, &'static str> {
        let target = absolute(path, "invalid-standard-path")?;
        anchored(
            &self.root,
            &self.declared,
            &target,
            intent,
            "invalid-standard-path",
        )
    }
}

/// Convert a standard verbal-path batch into all three durable artifacts.
fn persist_standard_proposal(values: &BTreeMap<String, String>) -> Result<usize, &'static str> {
    let root = StandardRoot::from_snapshot(&values["--snapshot"])?;
    let snapshot_path = root.confine(&values["--snapshot"], PathIntent::Read)?;
    let batch_path = root.confine(&values["--batch-input"], PathIntent::Read)?;
    let source_deps = values
        .get("--deps")
        .map(|path| root.confine(path, PathIntent::Read))
        .transpose()?;
    let proposal_path = root.confine(&values["--output"], PathIntent::Write)?;
    let issue_input_path = root.confine(&values["--issue-input-output"], PathIntent::Write)?;
    let deps_output_path = root.confine(&values["--deps-output"], PathIntent::Write)?;

    let mut occupied = BTreeSet::from([
        snapshot_path.path().to_path_buf(),
        batch_path.path().to_path_buf(),
    ]);
    if let Some(path) = &source_deps {
        let _ = occupied.insert(path.path().to_path_buf());
    }
    for output in [&proposal_path, &issue_input_path, &deps_output_path] {
        if !occupied.insert(output.path().to_path_buf()) {
            return Err("invalid-standard-path");
        }
    }

    let snapshot_text = read_utf8(&snapshot_path).map_err(|_| "invalid-snapshot")?;
    let snapshot = parse_snapshot(&snapshot_text, false)?;
    let input_text = read_utf8(&batch_path).map_err(|_| "invalid-prepared-partition")?;
    let deps_text = source_deps.as_ref().map_or_else(
        || Ok(String::new()),
        |path| read_utf8(path).map_err(|_| "invalid-prepared-partition"),
    )?;
    let (record, issue_input) = prepare_proposal_from_batch(&snapshot, &input_text, &deps_text)
        .map_err(larch_core::EpicRefusal::reason)?;
    refuse_lift_section(record.leaves.iter().map(|leaf| leaf.body.as_str()))?;
    refuse_marked_blocked_leaf(&record).map_err(larch_core::EpicRefusal::reason)?;
    // The proposal is the durable mutation prerequisite, so publish it last.
    // A failed companion write can leave only overwrite-safe scratch output,
    // never a proposal that appears ready for leaf filing.
    for (path, text) in [
        (&issue_input_path, issue_input),
        (&deps_output_path, deps_text),
        (&proposal_path, render_proposal(&record)),
    ] {
        atomic_write_utf8(path, &text, RECORD_MODE).map_err(|_| "proposal-write-failed")?;
    }
    Ok(record.leaves.len())
}

/// Refuse the removed `--approvals-lift` options with their reason (#9709),
/// before any file or forge is touched.
pub fn refuse_lift_options(arguments: &[OsString]) -> Option<ExitCode> {
    use crate::issue_create_commands::{NO_LIFT_AT_FILING, is_removed_lift_option};
    arguments
        .iter()
        .any(|argument| argument.to_str().is_some_and(is_removed_lift_option))
        .then(|| {
            eprintln!("ERROR={NO_LIFT_AT_FILING}");
            refuse("approvals-lift-removed")
        })
}

/// Refuse a new epic whose text already carries an approvals-lift section,
/// before it is recorded or published anywhere.
pub fn refuse_lift_section<'a>(
    mut bodies: impl Iterator<Item = &'a str>,
) -> Result<(), &'static str> {
    if bodies.any(carries_lift_section) {
        eprintln!("ERROR={}", crate::issue_create_commands::NO_LIFT_SECTION);
        return Err("approvals-lift-section");
    }
    Ok(())
}

/// The two trusted roots one prepared-partition invocation declares.
struct PreparedRoots {
    prepared: TemporaryRoot,
    prepared_declared: PathBuf,
    output: TemporaryRoot,
    output_declared: PathBuf,
}

impl PreparedRoots {
    /// Confine one declared prepared-artifact path for a declared use.
    fn prepared(&self, path: &str, intent: PathIntent) -> Result<ConfinedPath, &'static str> {
        anchored(
            &self.prepared,
            &self.prepared_declared,
            Path::new(path),
            intent,
            "invalid-prepared-partition",
        )
    }

    /// Confine one declared output path for a declared use.
    fn output(&self, path: &str, intent: PathIntent) -> Result<ConfinedPath, &'static str> {
        anchored(
            &self.output,
            &self.output_declared,
            Path::new(path),
            intent,
            "invalid-prepared-partition",
        )
    }
}

/// Convert one exact parent-approved partition into the durable record.
///
/// The completion sentinel is checked first: its presence means the parent
/// already consumed this partition, so re-running would file a second copy of
/// every leaf. Every read and write below is confined to the root the caller
/// declared for it, so a prepared artifact cannot name a file outside it.
fn persist_prepared_proposal(values: &BTreeMap<String, String>) -> Result<usize, &'static str> {
    let paths = [
        "--snapshot",
        "--prepared-root",
        "--prepared-input",
        "--prepared-deps",
        "--completion-sentinel",
        "--output-root",
        "--output",
        "--issue-input-output",
        "--deps-output",
    ];
    if paths
        .iter()
        .any(|flag| !Path::new(&values[*flag]).is_absolute())
    {
        return Err("invalid-prepared-path");
    }
    let roots = PreparedRoots {
        prepared: TemporaryRoot::resolve(Some(Path::new(&values["--prepared-root"])))
            .map_err(|_| "invalid-prepared-partition")?,
        prepared_declared: PathBuf::from(&values["--prepared-root"]),
        output: TemporaryRoot::resolve(Some(Path::new(&values["--output-root"])))
            .map_err(|_| "invalid-prepared-partition")?,
        output_declared: PathBuf::from(&values["--output-root"]),
    };
    let sentinel = roots.prepared(&values["--completion-sentinel"], PathIntent::Write)?;
    if sentinel.path().exists() {
        return Err("stale-completion-sentinel");
    }
    let snapshot = read_prepared_snapshot(&roots, &values["--snapshot"])?;
    let input_text = read_utf8(&roots.prepared(&values["--prepared-input"], PathIntent::Read)?)
        .map_err(|_| "invalid-prepared-partition")?;
    let deps_text = read_utf8(&roots.prepared(&values["--prepared-deps"], PathIntent::Read)?)
        .map_err(|_| "invalid-prepared-partition")?;
    let (record, issue_input) = prepare_proposal_from_batch(&snapshot, &input_text, &deps_text)
        .map_err(larch_core::EpicRefusal::reason)?;
    refuse_lift_section(record.leaves.iter().map(|leaf| leaf.body.as_str()))?;
    refuse_marked_blocked_leaf(&record).map_err(larch_core::EpicRefusal::reason)?;
    for (flag, text) in [
        ("--output", render_proposal(&record)),
        ("--issue-input-output", issue_input),
        ("--deps-output", deps_text),
    ] {
        atomic_write_utf8(
            &roots.output(&values[flag], PathIntent::Write)?,
            &text,
            RECORD_MODE,
        )
        .map_err(|_| "invalid-prepared-partition")?;
    }
    Ok(record.leaves.len())
}

/// Read the managed source snapshot the parent partition was approved against.
fn read_prepared_snapshot(roots: &PreparedRoots, path: &str) -> Result<EpicSnapshot, &'static str> {
    let text = read_utf8(&roots.output(path, PathIntent::Read)?)
        .map_err(|_| "invalid-prepared-partition")?;
    parse_snapshot(&text, true)
}

/// Decode the snapshot fields shared by the standard and prepared composers.
fn parse_snapshot(text: &str, require_managed: bool) -> Result<EpicSnapshot, &'static str> {
    let value: Value = serde_json::from_str(text).map_err(|_| "invalid-prepared-partition")?;
    let row = value.as_object().ok_or("invalid-prepared-partition")?;
    let mut snapshot = EpicSnapshot::default();
    for (field, slot) in [
        ("repository", &mut snapshot.repository),
        ("number", &mut snapshot.number),
        ("title", &mut snapshot.title),
        ("body", &mut snapshot.body),
        ("state", &mut snapshot.state),
        ("updated_at", &mut snapshot.updated_at),
    ] {
        match row.get(field) {
            Some(Value::String(value)) => slot.clone_from(value),
            _ => return Err("invalid-snapshot"),
        }
    }
    snapshot.adopted_epic = match row.get("source") {
        None => false,
        Some(Value::String(source))
            if source == ADOPTED_EPIC_SOURCE || source == ADOPTED_UMBRELLA_SOURCE =>
        {
            true
        }
        Some(_) => return Err("invalid-snapshot"),
    };
    if !is_positive_decimal(&snapshot.number) {
        return Err("invalid-epic");
    }
    if !validate_repo_slug(&snapshot.repository)
        || !snapshot.state.eq_ignore_ascii_case("open")
        || snapshot.updated_at.is_empty()
        || snapshot.title.is_empty()
        || (require_managed && !is_managed_partition_title(&snapshot.title))
        || (require_managed && snapshot.adopted_epic)
    {
        return Err("invalid-snapshot");
    }
    Ok(snapshot)
}

/// Verify the approved source when a first publication must be retried
/// after posting comments advanced the issue's freshness timestamp.
pub fn check_conversion_snapshot(
    path: &str,
    record: &ProposalRecord,
    before: &larch_core::IssueMutationSnapshot,
    adopted: bool,
) -> Result<(), &'static str> {
    let root = StandardRoot::from_snapshot(path)?;
    let text = read_utf8(&root.confine(path, PathIntent::Read)?).map_err(|_| "invalid-snapshot")?;
    let source = parse_snapshot(&text, false)?;
    if (&source.repository, &source.number) != (&record.repository, &record.epic)
        || source.updated_at != record.expected_updated_at
        || source.adopted_epic != adopted
        || source.title != before.title
        || source.body != before.body
        || source.body != record.common_context
    {
        return Err("stale-snapshot");
    }
    Ok(())
}

/// Record that one named leaf was handed to `/issue`.
pub fn mark_in_flight(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, MARK_IN_FLIGHT_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(arguments, &["--proposal", "--identity", "--all-pending"])
    else {
        return refuse_with_usage("usage", MARK_IN_FLIGHT_USAGE);
    };
    if !has_required(&values, &["--proposal"])
        || !matches!(
            (
                values.get("--identity"),
                values.get("--all-pending").map(String::as_str)
            ),
            (Some(_), None) | (None, Some("true"))
        )
    {
        return refuse_with_usage("usage", MARK_IN_FLIGHT_USAGE);
    }
    let outcome = load_record(&values["--proposal"]).and_then(|mut record| {
        if unfiled_lift(&record) {
            return Err(LIFT_SECTION_NEEDS_APPROVAL.reason());
        }
        if let Some(identity) = values.get("--identity") {
            record =
                mark_leaf_in_flight(&record, identity).map_err(larch_core::EpicRefusal::reason)?;
        } else {
            for leaf in &mut record.leaves {
                if leaf.state == larch_core::LeafState::Pending {
                    leaf.state = larch_core::LeafState::InFlight;
                }
            }
        }
        persist_record(&values["--proposal"], &record)
    });
    match outcome {
        Ok(()) => {
            emit_kv("IN_FLIGHT_PERSISTED", "true");
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, MARK_IN_FLIGHT_USAGE),
    }
}

/// Bind one named leaf to the remote issue `/issue` created for it.
pub fn record_resolved(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, RECORD_RESOLVED_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(
        arguments,
        &[
            "--proposal",
            "--identity",
            "--number",
            "--url",
            "--issue-id",
        ],
    ) else {
        return refuse_with_usage("usage", RECORD_RESOLVED_USAGE);
    };
    if !has_required(&values, &["--proposal", "--identity", "--number", "--url"]) {
        return refuse_with_usage("usage", RECORD_RESOLVED_USAGE);
    }
    let resolved = ResolvedLeaf {
        identity: values["--identity"].clone(),
        number: values["--number"].clone(),
        url: values["--url"].clone(),
        issue_id: values
            .get("--issue-id")
            .cloned()
            .unwrap_or_else(String::new),
    };
    match resolve_into(&values["--proposal"], &resolved) {
        Ok(()) => {
            emit_kv("RESOLVED_PERSISTED", "true");
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, RECORD_RESOLVED_USAGE),
    }
}

/// Apply one resolution to the record on disk and republish it.
fn resolve_into(path: &str, resolved: &ResolvedLeaf) -> Result<(), &'static str> {
    if !is_positive_decimal(&resolved.number) {
        return Err("invalid-leaf");
    }
    // A row value carrying a line break could forge a second contract row, and
    // the Python emitter raised an unhandled error rather than refusing.
    if resolved.url.is_empty() || resolved.url.contains(['\r', '\n']) {
        return Err("invalid-resolved-leaf");
    }
    let record = load_record(path)?;
    let updated =
        record_leaf_resolved(&record, resolved).map_err(larch_core::EpicRefusal::reason)?;
    persist_record(path, &updated)
}

/// Rebuild the approved batch on GitHub, or reconcile one local identity
/// against a captured candidate list for older callers.
pub fn reconcile_in_flight_command(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, RECONCILE_IN_FLIGHT_USAGE) {
        return exit_code;
    }
    let live = ["--repo", "--issue", "--output", "--issue-input-output"];
    if let Some(values) = parse_values(
        arguments,
        &[&live[..], &["--approved-batch"], &CompletionPaths::FLAGS].concat(),
    ) && has_required(&values, &live)
    {
        if CompletionPaths::read(&values).is_err() {
            return refuse_with_usage("usage", RECONCILE_IN_FLIGHT_USAGE);
        }
        return github_resume(&values, RECONCILE_IN_FLIGHT_USAGE);
    }
    let Some(values) = parse_values(arguments, &["--proposal", "--identity", "--candidates"])
    else {
        return refuse_with_usage("usage", RECONCILE_IN_FLIGHT_USAGE);
    };
    if !has_required(&values, &["--proposal", "--identity", "--candidates"]) {
        return refuse_with_usage("usage", RECONCILE_IN_FLIGHT_USAGE);
    }
    match reconcile(
        &values["--proposal"],
        &values["--identity"],
        &values["--candidates"],
    ) {
        Ok(resolved) => {
            emit_kv("RECONCILED", "true");
            emit_kv("ISSUE_NUMBER", &resolved.number);
            emit_kv("ISSUE_URL", &resolved.url);
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, RECONCILE_IN_FLIGHT_USAGE),
    }
}

/// A prepared resume has the same parent approval as the initial filing.
/// Compare the full approved partition before exposing a smaller batch.
pub fn check_resumed_partition(
    values: &BTreeMap<String, String>,
    record: &ProposalRecord,
) -> Result<(), &'static str> {
    let Some(paths) = CompletionPaths::read(values)? else {
        return Ok(());
    };
    let reason = "invalid-prepared-partition";
    let root = SentinelRoot::resolve(paths.sentinel_root, reason)?;
    if root
        .confine(paths.sentinel_file, PathIntent::Write, reason)?
        .path()
        .exists()
    {
        return Err("stale-completion-sentinel");
    }
    completion_sentinel_for_record(
        record,
        &root.read(paths.prepared_input, reason)?,
        &root.read(paths.prepared_deps, reason)?,
    )
    .map(drop)
    .map_err(larch_core::EpicRefusal::reason)
}

/// Recover one leaf from the candidate list and persist the binding.
///
/// This compatibility handoff can only prove a positive exact match.
/// Only the live scan can establish that filing never reached an item.
fn reconcile(
    proposal: &str,
    identity: &str,
    candidates: &str,
) -> Result<ResolvedLeaf, &'static str> {
    let text = fs::read_to_string(candidates).map_err(|_| "invalid-proposal-record")?;
    let value: Value = serde_json::from_str(&text).map_err(|_| "invalid-proposal-record")?;
    let rows = value.as_array().ok_or("ambiguous-in-flight-recovery")?;
    if rows.len() > RECOVERY_WINDOW {
        return Err("incomplete-in-flight-recovery");
    }
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        parsed.push(candidate_issue(row).ok_or("ambiguous-in-flight-recovery")?);
    }
    let record = load_record(proposal)?;
    let resolved =
        reconcile_in_flight(&record, identity, &parsed).map_err(larch_core::EpicRefusal::reason)?;
    resolve_into(proposal, &resolved)?;
    Ok(resolved)
}

/// Read one candidate row, refusing anything that is not a JSON object.
///
/// A row that carries no usable number, URL, title, or body is kept with empty
/// fields so it can never match the recorded leaf, exactly as the Python
/// comparison treated a row whose fields had the wrong type.
fn candidate_issue(row: &Value) -> Option<CandidateIssue> {
    let row = row.as_object()?;
    let text = |key: &str| match row.get(key) {
        Some(Value::String(value)) => value.clone(),
        _ => String::new(),
    };
    let issue_id = match row.get("id") {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    };
    Some(CandidateIssue {
        number: row.get("number").and_then(Value::as_u64),
        url: text("url"),
        title: text("title"),
        body: text("body"),
        issue_id,
    })
}

/// One trusted root a completion artifact is read or published through.
///
/// A declared root is re-resolved once and every artifact below it is confined
/// against the canonical spelling, so a platform alias such as the macOS `/tmp`
/// is not mistaken for an escape and a symlinked component still refuses.
struct SentinelRoot {
    root: TemporaryRoot,
    declared: PathBuf,
}

impl SentinelRoot {
    fn resolve(path: &str, reason: &'static str) -> Result<Self, &'static str> {
        let declared = absolute(path, reason)?;
        Ok(Self {
            root: TemporaryRoot::resolve(Some(&declared)).map_err(|_| reason)?,
            declared,
        })
    }

    fn confine(
        &self,
        path: &str,
        intent: PathIntent,
        reason: &'static str,
    ) -> Result<ConfinedPath, &'static str> {
        let target = absolute(path, reason)?;
        anchored(&self.root, &self.declared, &target, intent, reason)
    }

    fn read(&self, path: &str, reason: &'static str) -> Result<String, &'static str> {
        read_utf8(&self.confine(path, PathIntent::Read, reason)?).map_err(|_| reason)
    }
}

/// The four paths one completion sentinel is written or checked through.
struct CompletionPaths<'values> {
    sentinel_file: &'values str,
    sentinel_root: &'values str,
    prepared_input: &'values str,
    prepared_deps: &'values str,
}

impl<'values> CompletionPaths<'values> {
    /// The four flags that name a completion group, in scanner order.
    const FLAGS: [&'static str; 4] = [
        "--sentinel-file",
        "--sentinel-root",
        "--prepared-input",
        "--prepared-deps",
    ];

    /// Read the group, which is all four non-empty paths or none at all.
    ///
    /// `Ok(None)` reports that the caller asked for no sentinel at all, which
    /// `verify` alone is allowed to do.
    ///
    /// # Errors
    /// Returns the usage refusal for a partial or empty-valued group.
    fn read(values: &'values BTreeMap<String, String>) -> Result<Option<Self>, &'static str> {
        let present = Self::FLAGS
            .iter()
            .filter(|flag| values.contains_key(**flag))
            .count();
        if present == 0 {
            return Ok(None);
        }
        if present != Self::FLAGS.len() || Self::FLAGS.iter().any(|flag| values[*flag].is_empty()) {
            return Err("usage");
        }
        Ok(Some(Self {
            sentinel_file: &values[Self::FLAGS[0]],
            sentinel_root: &values[Self::FLAGS[1]],
            prepared_input: &values[Self::FLAGS[2]],
            prepared_deps: &values[Self::FLAGS[3]],
        }))
    }
}

/// Convert the source issue into its final `[EPIC]` title and body.
pub fn mutate(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, MUTATE_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(
        arguments,
        &[
            "--repo",
            "--issue",
            "--title",
            "--body-file",
            "--proposal",
            "--snapshot",
            "--approved-batch",
            "--managed-partition",
            "--adopted-epic",
        ],
    ) else {
        return refuse_with_usage("usage", MUTATE_USAGE);
    };
    if !has_required(&values, &["--repo", "--issue", "--title"])
        || values.contains_key("--proposal") == values.contains_key("--body-file")
        || !values.contains_key("--proposal")
            && ["--snapshot", "--approved-batch"]
                .iter()
                .any(|flag| values.contains_key(*flag))
    {
        return refuse_with_usage("usage", MUTATE_USAGE);
    }
    let Some(managed) = managed_partition(&values) else {
        return refuse_with_usage("usage", MUTATE_USAGE);
    };
    let Some(adopted) = adopted_epic(&values) else {
        return refuse_with_usage("usage", MUTATE_USAGE);
    };
    let Some(mode) = EpicMutationMode::from_flags(managed, adopted) else {
        return refuse_with_usage("usage", MUTATE_USAGE);
    };
    if values.contains_key("--proposal") {
        return github_sync(&values, mode, MUTATE_USAGE);
    }
    match mutate_with(
        &LiveEpicIssueMutation,
        &values["--repo"],
        &values["--issue"],
        &values["--title"],
        &values["--body-file"],
        mode,
    ) {
        Ok(()) => {
            emit_kv("EPIC_MUTATED", "true");
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, MUTATE_USAGE),
    }
}

/// The source contract the final epic mutation must preserve.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpicMutationMode {
    Standard,
    ManagedPartition,
    AdoptedEpic,
}

impl EpicMutationMode {
    /// Reject the mutually exclusive managed-partition and adoption paths.
    const fn from_flags(managed_partition: bool, adopted_epic: bool) -> Option<Self> {
        match (managed_partition, adopted_epic) {
            (false, false) => Some(Self::Standard),
            (true, false) => Some(Self::ManagedPartition),
            (false, true) => Some(Self::AdoptedEpic),
            (true, true) => None,
        }
    }
}

/// The one GitHub effect `/epic` finalization performs, behind one seam.
///
/// Finalization is a judgement about what may replace a live issue's title and
/// body, and that judgement is only provable if the write is replaceable. The
/// live implementation below makes no decision the seam does not carry.
trait EpicIssueMutation {
    /// Write the final title and body, or name the refusal reason.
    fn finalize(
        &self,
        repository: &str,
        issue: &str,
        title: &str,
        body: &str,
        mode: EpicMutationMode,
    ) -> Result<(), &'static str>;
}

/// Read the body file, prove the contract, then perform the one write.
///
/// The body is read before the contract is checked because the contract is
/// about the body, exactly as the Python owner ordered it: a caller that names
/// an unreadable file learns that first.
fn mutate_with(
    sink: &impl EpicIssueMutation,
    repository: &str,
    issue: &str,
    title: &str,
    body_file: &str,
    mode: EpicMutationMode,
) -> Result<(), &'static str> {
    let body = fs::read_to_string(body_file).map_err(|_| "mutation-failed")?;
    check_description(&body, GITHUB_DESCRIPTION_LIMIT)?;
    validate_final_epic(title, &body, mode == EpicMutationMode::AdoptedEpic)
        .map_err(larch_core::EpicRefusal::reason)?;
    // The compatibility writer can only publish a self-contained, valid
    // v1 record. Marker spelling alone cannot authenticate a part id.
    let text = description_record(&body)?.ok_or("invalid-proposal-record")?;
    let record = parse_proposal(&text).map_err(larch_core::EpicRefusal::reason)?;
    if record.epic != issue
        || record.repository != repository
        || larch_core::redact(&body).text() != body
    {
        return Err("invalid-proposal-record");
    }
    sink.finalize(repository, issue, title, &body, mode)
}

/// The live write: one compare-and-swap through the shared mutation owner.
struct LiveEpicIssueMutation;

impl EpicIssueMutation for LiveEpicIssueMutation {
    fn finalize(
        &self,
        repository: &str,
        issue: &str,
        title: &str,
        body: &str,
        mode: EpicMutationMode,
    ) -> Result<(), &'static str> {
        if !validate_repo_slug(repository) || !is_positive_decimal(issue) {
            return Err("invalid-identity");
        }
        let reference = crate::github_repository_resolution::repository_ref(repository)
            .map_err(|()| "invalid-identity")?;
        let number: u64 = issue.parse().map_err(|_| "invalid-identity")?;
        let outcome = with_github_service_policy(
            GitHubTransportPolicy::epic(),
            async |service, cancellation| {
                Ok(finalize_epic(
                    &IssueMutationOwner::new(service),
                    cancellation,
                    &reference,
                    number,
                    (title, body, mode),
                    None,
                )
                .await)
            },
        );
        match outcome {
            Ok(result) => result,
            Err(ServiceFailure::Setup(_) | ServiceFailure::Operation(_)) => Err("read-failed"),
        }
    }
}

/// Apply the final title and body as one field-scoped, read-back-proved write.
///
/// The managed carve-out adds the epic-conversion field, which is what
/// permits a protected `[DESIGNING]` or `[IMPLEMENTING]` body to be replaced at
/// all; the mutation owner then enforces the conversion's own shape.
pub async fn finalize_epic(
    owner: &IssueMutationOwner<'_>,
    cancellation: &Cancellation,
    reference: &larch_core::GitHubRepositoryRef,
    issue: u64,
    contract: (&str, &str, EpicMutationMode),
    original: Option<&larch_core::IssueMutationSnapshot>,
) -> Result<(), &'static str> {
    let (title, body, mode) = contract;
    let before = owner
        .read_issue_snapshot(reference, issue, cancellation)
        .await
        .map_err(larch_core::IssueMutationError::reason)?;
    // Posting a part can advance updated_at. Re-read after posting, but
    // never rebase the approval onto a changed title, state or description.
    if original.is_some_and(|old| {
        old.body != before.body || old.title != before.title || old.state != before.state
    }) {
        return Err("stale-snapshot");
    }
    if original.is_none() && description_record(&before.body)?.is_some() {
        // Only the authenticated proposal path can replace a checkpoint.
        return Err("stale-proposal-record");
    }
    check_description(larch_core::redact(body).text(), GITHUB_DESCRIPTION_LIMIT)?;
    // An epic that `/implement-epic` already checkpointed keeps its blocks,
    // judged on the body the owner publishes after its redaction.
    check_shared_description_write(
        &before.body,
        larch_core::redact(body).text(),
        DescriptionWriter::Epic,
    )?;
    let mut fields = BTreeSet::from([IssueMutationField::Title, IssueMutationField::Body]);
    match mode {
        EpicMutationMode::Standard => {}
        EpicMutationMode::ManagedPartition => {
            let _ = fields.insert(IssueMutationField::EpicConversion);
        }
        EpicMutationMode::AdoptedEpic => {
            let _ = fields.insert(IssueMutationField::EpicAdoption);
        }
    }
    let request = IssueMutationRequest {
        repository: reference.clone(),
        issue,
        expected_updated_at: before.updated_at.clone(),
        expected_state: before.state,
        fields,
        title: Some(title.to_owned()),
        body: Some(body.to_owned()),
        labels: None,
        marker: None,
        lease: None,
    };
    // `/epic` is an operator-invoked skill and the Python owner took no
    // authorization of its own here, so the gate is satisfied in operator mode
    // rather than re-deriving a session context this verb never receives.
    owner
        .apply(
            cancellation,
            &authorization_request("", "", "", true),
            &request,
        )
        .await
        .map(|_verified| ())
        .map_err(larch_core::IssueMutationError::reason)
}

/// Prove the recorded graph landed, then publish the completion sentinel.
pub fn verify(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, VERIFY_USAGE) {
        return exit_code;
    }
    let mut permitted = vec!["--proposal", "--leaves"];
    permitted.extend_from_slice(&CompletionPaths::FLAGS);
    let Some(values) = parse_values(arguments, &permitted) else {
        return refuse_with_usage("usage", VERIFY_USAGE);
    };
    if !has_required(&values, &["--proposal", "--leaves"]) {
        return refuse_with_usage("usage", VERIFY_USAGE);
    }
    let completion = match CompletionPaths::read(&values) {
        Ok(completion) => completion,
        Err(reason) => return refuse_with_usage(reason, VERIFY_USAGE),
    };
    match verify_graph(
        &values["--proposal"],
        &values["--leaves"],
        completion.as_ref(),
    ) {
        Ok(()) => {
            emit_kv("GRAPH_VERIFIED", "true");
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, VERIFY_USAGE),
    }
}

/// Verify the record against the live leaf rows and write the sentinel.
fn verify_graph(
    proposal: &str,
    leaves: &str,
    completion: Option<&CompletionPaths<'_>>,
) -> Result<(), &'static str> {
    let record = load_record(proposal)?;
    verify_graph_state(&record, &read_remote_leaves(leaves)?)
        .map_err(larch_core::EpicRefusal::reason)?;
    let Some(paths) = completion else {
        return Ok(());
    };
    // Every filesystem failure below is reported as one reason. The sentinel is
    // the only artifact this verb publishes, so a caller that cannot read the
    // partition and a caller that cannot write the proof are in the same place.
    let reason = "sentinel-write-failed";
    let root = SentinelRoot::resolve(paths.sentinel_root, reason)?;
    let input_text = root.read(paths.prepared_input, reason)?;
    let deps_text = root.read(paths.prepared_deps, reason)?;
    let sentinel = completion_sentinel_for_record(&record, &input_text, &deps_text)
        .map_err(larch_core::EpicRefusal::reason)?;
    atomic_write_utf8(
        &root.confine(paths.sentinel_file, PathIntent::Write, reason)?,
        &sentinel.render(),
        RECORD_MODE,
    )
    .map_err(|_| reason)
}

/// Read the live leaf rows the recorded graph is verified against.
///
/// A field the row cannot supply as text is dropped rather than interpreted:
/// the comparison that follows is byte equality against a recorded leaf, so an
/// unusable field can only fail to match.
fn read_remote_leaves(path: &str) -> Result<Vec<RemoteLeaf>, &'static str> {
    let text = fs::read_to_string(path).map_err(|_| "invalid-proposal-record")?;
    let value: Value = serde_json::from_str(&text).map_err(|_| "invalid-proposal-record")?;
    let rows = value.as_array().ok_or("incomplete-graph-state")?;
    let mut leaves = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row.as_object().ok_or("incomplete-graph-state")?;
        let text = |key: &str| match row.get(key) {
            Some(Value::String(value)) => value.clone(),
            _ => String::new(),
        };
        leaves.push(RemoteLeaf {
            number: row_number(row.get("number")),
            title: text("title"),
            body: text("body"),
        });
    }
    Ok(leaves)
}

/// Render one row's issue number the way the Python comparison rendered it.
///
/// Python coerced the field with `str(row.get("number") or "")`, so every falsy
/// spelling — absent, null, `false`, zero, an empty string — became the empty
/// string that matches no recorded leaf.
fn row_number(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => String::from("True"),
        _ => String::new(),
    }
}

/// Prove one child's completion sentinel against the parent's own partition.
pub fn verify_completion(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, VERIFY_COMPLETION_USAGE) {
        return exit_code;
    }
    let mut permitted = vec!["--repo", "--issue"];
    permitted.extend_from_slice(&CompletionPaths::FLAGS);
    let Some(values) = parse_values(arguments, &permitted) else {
        return refuse_with_usage("usage", VERIFY_COMPLETION_USAGE);
    };
    let Ok(Some(paths)) = CompletionPaths::read(&values) else {
        return refuse_with_usage("usage", VERIFY_COMPLETION_USAGE);
    };
    if !has_required(&values, &["--repo", "--issue"]) {
        return refuse_with_usage("usage", VERIFY_COMPLETION_USAGE);
    }
    match check_completion(&values["--repo"], &values["--issue"], &paths) {
        Ok(epic) => {
            emit_kv("EPIC_COMPLETION_VERIFIED", "true");
            emit_kv("EPIC_REF", &epic);
            ExitCode::SUCCESS
        }
        Err(reason) => refuse_with_usage(reason, VERIFY_COMPLETION_USAGE),
    }
}

/// Rebuild the sentinel the live partition authorizes, compare every row, and
/// return the proven epic as its typed `owner/repo#N` reference.
fn check_completion(
    repository: &str,
    issue: &str,
    paths: &CompletionPaths<'_>,
) -> Result<String, &'static str> {
    if !is_positive_decimal(issue) {
        return Err("invalid-epic");
    }
    if !validate_repo_slug(repository) {
        return Err("invalid-repository");
    }
    let reason = "invalid-completion-sentinel";
    let root = SentinelRoot::resolve(paths.sentinel_root, reason)?;
    let stored = CompletionSentinel::parse(&root.read(paths.sentinel_file, reason)?)
        .map_err(larch_core::EpicRefusal::reason)?;
    let expected = expected_completion_sentinel(
        repository,
        issue,
        &root.read(paths.prepared_input, reason)?,
        &root.read(paths.prepared_deps, reason)?,
    )
    .map_err(larch_core::EpicRefusal::reason)?;
    if stored == expected {
        Ok(expected.epic)
    } else {
        Err(larch_core::STALE_COMPLETION_SENTINEL.reason())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CompletionPaths, EpicIssueMutation, EpicMutationMode, LiveSnapshotSource, OPEN_BLOCKERS,
        SnapshotRead, SnapshotSource, absolute, candidate_issue, check_completion, load_record,
        mark_in_flight, mutate, mutate_with, parse_values, persist_prepared_proposal,
        persist_proposal, persist_standard_proposal, prepare, prepare_with, reconcile,
        reconcile_in_flight_command, record_resolved, resolve_into, row_number, verify,
        verify_completion, verify_graph,
    };
    use crate::github_service::with_test_github_service;
    use larch_adapters::github::OctocrabGitHubService;
    use larch_core::{
        EpicSnapshot, ExpectedLeaf, LeafState, MANAGED_PARTITION_PREFIXES, ProposalRecord,
        RemoteLeaf, ResolvedLeaf, epic_leaf_opening_text, leaf_identity, mark_leaf_in_flight,
        prepare_proposal_from_batch, render_proposal, render_snapshot, umbrella_leaf_opening_text,
        verify_graph_state,
    };
    use larch_test_support::{IssueServiceExchange, IssueServiceStub};
    use serde_json::{Value, json};
    use std::{
        cell::RefCell,
        collections::BTreeMap,
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        process::ExitCode,
        sync::Arc,
    };
    use tempfile::TempDir;

    /// Resolve one temporary directory through every symlinked ancestor.
    ///
    /// The trusted-root readers refuse a symlinked component, and the platform
    /// temporary directory is reached through one on macOS, so a fixture names
    /// the resolved directory rather than the link that leads to it.
    fn root(directory: &TempDir) -> PathBuf {
        fs::canonicalize(directory.path()).expect("resolve the temporary root")
    }

    fn text_path(path: &Path) -> String {
        path.to_str().expect("utf-8 path").to_owned()
    }

    /// Compose one managed lifecycle title from the shared prefix owner.
    fn managed_title(rest: &str) -> String {
        format!("{}{rest}", MANAGED_PARTITION_PREFIXES[0])
    }

    /// Render one managed source snapshot with a caller-chosen issue number.
    fn managed_snapshot(number: &str) -> String {
        format!(
            "{{\"repository\": \"owner/repo\", \"number\": \"{number}\", \"title\": \"{}\", \"body\": \"Shared.\", \"state\": \"OPEN\", \"updated_at\": \"2026-08-03T00:00:00Z\"}}\n",
            managed_title("Split")
        )
    }

    struct FixedSource(Result<EpicSnapshot, &'static str>, bool);

    impl SnapshotSource for FixedSource {
        fn read(&self, _repository: &str, _issue: &str) -> Result<SnapshotRead, &'static str> {
            Ok(SnapshotRead {
                snapshot: self.0.clone()?,
                adoption_safe: self.1,
            })
        }
    }

    fn arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn snapshot(title: &str, body: &str, state: &str) -> EpicSnapshot {
        EpicSnapshot {
            repository: "owner/repo".to_owned(),
            number: "12".to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            state: state.to_owned(),
            updated_at: "2026-08-03T00:00:00Z".to_owned(),
            adopted_epic: false,
        }
    }

    /// Build one complete typed issue response for the loopback GitHub service.
    fn issue_response(number: u64, id: u64, title: &str, body: &str) -> Value {
        let mut value: Value = serde_json::from_str(include_str!(
            "../../larch-adapters/fixtures/github_issue.json"
        ))
        .expect("valid issue fixture");
        value["id"] = json!(id);
        value["number"] = json!(number);
        value["title"] = json!(title);
        value["body"] = json!(body);
        value["state"] = json!("open");
        value["url"] = json!(format!(
            "https://example.test/repos/owner/repo/issues/{number}"
        ));
        let repository_url = value["repository_url"]
            .as_str()
            .expect("fixture repository");
        value["repository_url"] = json!(repository_url.replace("/repos/o/r", "/repos/owner/repo"));
        value["html_url"] = json!(format!("https://github.com/owner/repo/issues/{number}"));
        value["labels"] = json!([]);
        value["updated_at"] = json!("2026-08-03T00:00:00Z");
        value
    }

    /// Start one loopback-only typed GitHub service for a command unit test.
    fn service(
        exchanges: impl IntoIterator<Item = IssueServiceExchange>,
    ) -> (
        Arc<dyn Fn() -> OctocrabGitHubService + Send + Sync>,
        IssueServiceStub,
    ) {
        let server = IssueServiceStub::start(exchanges).expect("start issue service stub");
        let base_url = server.base_url().to_owned();
        let factory: Arc<dyn Fn() -> OctocrabGitHubService + Send + Sync> =
            Arc::new(move || OctocrabGitHubService::with_test_base(&base_url));
        (factory, server)
    }

    /// Exercise preparation through the injected live GitHub service.
    fn prepare_live(
        github: Arc<dyn Fn() -> OctocrabGitHubService + Send + Sync>,
        output: &str,
    ) -> ExitCode {
        with_test_github_service(github, || {
            prepare(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--output",
                output,
            ]))
        })
    }

    /// Allocate one durable output path for a preparation test.
    fn snapshot_output() -> (TempDir, String) {
        let directory = TempDir::new().expect("temporary directory");
        let output = text_path(&root(&directory).join("snapshot.json"));
        (directory, output)
    }

    fn record() -> ProposalRecord {
        let body = format!(
            "{}\n\nImplement the leaf.",
            umbrella_leaf_opening_text("12")
        );
        let title = "[LEAF OF 12] One".to_owned();
        ProposalRecord {
            epic: "12".to_owned(),
            repository: "owner/repo".to_owned(),
            expected_updated_at: "2026-07-26T00:00:00Z".to_owned(),
            common_context: "context".to_owned(),
            leaves: vec![ExpectedLeaf {
                identity: leaf_identity(&title, &body),
                title,
                body,
                ..ExpectedLeaf::default()
            }],
            ..ProposalRecord::default()
        }
    }

    fn write(directory: &Path, name: &str, text: &str) -> String {
        let path = directory.join(name);
        fs::write(&path, text).expect("seed file");
        text_path(&path)
    }

    #[test]
    fn a_command_line_must_be_strict_flag_value_pairs() {
        assert_eq!(
            parse_values(&arguments(&["--a", "1"]), &["--a"]),
            Some(BTreeMap::from([("--a".to_owned(), "1".to_owned())]))
        );
        assert_eq!(parse_values(&arguments(&["--a"]), &["--a"]), None);
        assert_eq!(
            parse_values(&arguments(&["--a", "1", "--a", "2"]), &["--a"]),
            None
        );
        assert_eq!(parse_values(&arguments(&["--b", "1"]), &["--a"]), None);
        assert_eq!(parse_values(&arguments(&["--a=1"]), &["--a"]), None);
        assert!(
            absolute("relative", "proposal-write-failed")
                .expect("resolves")
                .is_absolute()
        );
    }

    #[test]
    fn preparation_publishes_only_an_eligible_source() {
        let directory = TempDir::new().expect("temporary directory");
        let output = text_path(&root(&directory).join("snapshot.json"));
        let source = FixedSource(Ok(snapshot("Regular issue", "Body.", "OPEN")), false);
        assert_eq!(
            prepare_with(&source, "owner/repo", "12", &output, false),
            Ok("2026-08-03T00:00:00Z".to_owned())
        );
        assert!(
            fs::read_to_string(&output)
                .expect("snapshot published")
                .starts_with("{\"body\": \"Body.\", \"number\": \"12\"")
        );
        for (source, managed, reason) in [
            (
                snapshot("Regular", "Body.", "CLOSED"),
                false,
                "closed-input",
            ),
            (
                snapshot("[PR] Thing", "Body.", "OPEN"),
                false,
                "incompatible-input",
            ),
            (
                snapshot(&managed_title("Work"), "<!-- larch:plan -->", "OPEN"),
                false,
                "incompatible-input",
            ),
            (
                snapshot("Regular", "Body.", "OPEN"),
                true,
                "incompatible-managed-partition",
            ),
            (
                snapshot("[UMBRELLA] Work", "Body.", "OPEN"),
                false,
                "incompatible-epic",
            ),
        ] {
            assert_eq!(
                prepare_with(
                    &FixedSource(Ok(source), false),
                    "owner/repo",
                    "12",
                    &output,
                    managed
                ),
                Err(reason)
            );
        }
        assert_eq!(
            prepare_with(
                &FixedSource(Err("read-failed"), false),
                "owner/repo",
                "12",
                &output,
                false
            ),
            Err("read-failed")
        );
        assert_eq!(
            prepare_with(
                &FixedSource(
                    Ok(snapshot(
                        &managed_title("Work"),
                        "<!-- larch:plan -->",
                        "OPEN"
                    )),
                    false
                ),
                "owner/repo",
                "12",
                "/larch-epic-missing-root/snapshot.json",
                true
            ),
            Err("snapshot-failed")
        );

        let adopted = FixedSource(
            Ok(snapshot(
                "[UMBRELLA] External split",
                "External context.",
                "OPEN",
            )),
            true,
        );
        assert_eq!(
            prepare_with(&adopted, "owner/repo", "12", &output, false),
            Ok("2026-08-03T00:00:00Z".to_owned())
        );
        assert_eq!(
            fs::read_to_string(&output).expect("adoption snapshot published"),
            "{\"body\": \"External context.\", \"number\": \"12\", \"repository\": \"owner/repo\", \"source\": \"adopted-epic\", \"state\": \"OPEN\", \"title\": \"[UMBRELLA] External split\", \"updated_at\": \"2026-08-03T00:00:00Z\"}\n"
        );
    }

    #[test]
    fn live_preparation_adopts_only_a_recordless_epic_without_children_or_open_blockers() {
        let (_directory, output) = snapshot_output();
        let source = issue_response(12, 120, "[UMBRELLA] External split", "External context.");

        let (github, server) = service([
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12",
                200,
                source.to_string(),
            )
            .expect("source response"),
            IssueServiceExchange::json("GET", "/repos/owner/repo/issues/12/sub_issues", 200, "[]")
                .expect("empty children response"),
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12/dependencies/blocked_by",
                200,
                "[]",
            )
            .expect("empty blockers response"),
        ]);
        assert_eq!(prepare_live(github, &output), ExitCode::SUCCESS);
        assert!(
            fs::read_to_string(&output)
                .expect("adoption snapshot")
                .contains("\"source\": \"adopted-epic\"")
        );
        server.join().expect("empty graph was fully read");

        let (github, server) = service([
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12",
                200,
                source.to_string(),
            )
            .expect("source response"),
            IssueServiceExchange::json("GET", "/repos/owner/repo/issues/12/sub_issues", 200, "[]")
                .expect("empty children response"),
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12/dependencies/blocked_by",
                200,
                "[{\"number\":34,\"id\":340,\"state\":\"closed\"}]",
            )
            .expect("closed blocker response"),
        ]);
        assert_eq!(prepare_live(github, &output), ExitCode::SUCCESS);
        server
            .join()
            .expect("closed blocker is satisfied without a blocker read");

        let (github, server) = service([
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12",
                200,
                source.to_string(),
            )
            .expect("source response"),
            IssueServiceExchange::json("GET", "/repos/owner/repo/issues/12/sub_issues", 200, "[]")
                .expect("empty children response"),
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12/dependencies/blocked_by",
                200,
                "[{\"number\":34,\"id\":340,\"state\":\"open\"}]",
            )
            .expect("open blocker response"),
        ]);
        match with_test_github_service(github, || LiveSnapshotSource.read("owner/repo", "12")) {
            Err(reason) => assert_eq!(reason, OPEN_BLOCKERS),
            Ok(_) => panic!("an open blocker must refuse adoption"),
        }
        server
            .join()
            .expect("open blocker refuses before any blocker read");

        let direct_child = serde_json::json!([{ "number": 34, "id": 340, "state": "open" }]);
        let (github, server) = service([
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12",
                200,
                source.to_string(),
            )
            .expect("source response"),
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12/sub_issues",
                200,
                direct_child.to_string(),
            )
            .expect("direct child response"),
        ]);
        assert_eq!(prepare_live(github, &output), ExitCode::from(2));
        server.join().expect("direct child was fully read");
    }

    #[test]
    fn a_leaf_moves_through_the_record_on_disk() {
        let directory = TempDir::new().expect("temporary directory");
        let identity = record().leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&record(), &identity).expect("marks in flight");
        // Named through the platform's own spelling, which reaches the
        // temporary root through a root-owned symlink on macOS.
        let path = write(directory.path(), "proposal.json", &render_proposal(&marked));
        let resolved = ResolvedLeaf {
            identity,
            number: "34".to_owned(),
            url: "https://example.test/issues/34".to_owned(),
            issue_id: "99".to_owned(),
        };
        assert_eq!(resolve_into(&path, &resolved), Ok(()));
        let stored = load_record(&path).expect("record reloads");
        assert_eq!(stored.leaves[0].state, LeafState::Resolved);
        assert_eq!(stored.leaves[0].number, "34");
        assert_eq!(
            resolve_into(
                &path,
                &ResolvedLeaf {
                    number: "0".to_owned(),
                    ..resolved.clone()
                }
            ),
            Err("invalid-leaf")
        );
        assert_eq!(
            resolve_into(
                &path,
                &ResolvedLeaf {
                    url: "https://example.test\nFORGED=true".to_owned(),
                    ..resolved.clone()
                }
            ),
            Err("invalid-resolved-leaf")
        );
        assert_eq!(
            resolve_into(
                &path,
                &ResolvedLeaf {
                    identity: "absent".to_owned(),
                    ..resolved
                }
            ),
            Err("unknown-leaf-identity")
        );
        assert_eq!(
            load_record("/larch-epic-absent.json"),
            Err("invalid-proposal-record")
        );
        let foreign = write(
            &root(&directory),
            "foreign.json",
            &render_proposal(&ProposalRecord {
                repository: "owner".to_owned(),
                ..record()
            }),
        );
        assert_eq!(load_record(&foreign), Err("invalid-proposal-record"));
    }

    #[test]
    fn recovery_persists_only_a_single_exact_match() {
        let directory = TempDir::new().expect("temporary directory");
        let identity = record().leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&record(), &identity).expect("marks in flight");
        let leaf = marked.leaves[0].clone();
        let path = write(
            &root(&directory),
            "proposal.json",
            &render_proposal(&marked),
        );
        let row = format!(
            "{{\"number\":34,\"url\":\"https://example.test/issues/34\",\"id\":99,\"title\":{},\"body\":{}}}",
            serde_json::to_string(&leaf.title).expect("title renders"),
            serde_json::to_string(&leaf.body).expect("body renders")
        );
        let candidates = write(&root(&directory), "candidates.json", &format!("[{row}]"));
        let resolved = reconcile(&path, &identity, &candidates).expect("recovers one issue");
        assert_eq!(
            (resolved.number.as_str(), resolved.issue_id.as_str()),
            ("34", "99")
        );
        assert_eq!(
            load_record(&path).expect("record reloads").leaves[0].state,
            LeafState::Resolved
        );
        let duplicated = write(&root(&directory), "two.json", &format!("[{row},{row}]"));
        assert_eq!(
            reconcile(&path, &identity, &duplicated),
            Err("ambiguous-in-flight-recovery")
        );
        let malformed = write(&root(&directory), "bad.json", "[3]");
        assert_eq!(
            reconcile(&path, &identity, &malformed),
            Err("ambiguous-in-flight-recovery")
        );
        let unusable = write(&root(&directory), "object.json", "{}");
        assert_eq!(
            reconcile(&path, &identity, &unusable),
            Err("ambiguous-in-flight-recovery")
        );
        assert_eq!(
            reconcile(&path, &identity, "/larch-epic-absent.json"),
            Err("invalid-proposal-record")
        );
        assert_eq!(
            candidate_issue(&serde_json::json!({"number": -3}))
                .expect("row parses")
                .number,
            None
        );
    }

    #[test]
    fn recovery_reaches_candidates_beyond_the_shared_dedup_limit() {
        let directory = TempDir::new().expect("temporary directory");
        let identity = record().leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&record(), &identity).expect("marks in flight");
        let leaf = marked.leaves[0].clone();
        let path = write(
            &root(&directory),
            "proposal.json",
            &render_proposal(&marked),
        );
        let mut rows: Vec<Value> = (1..=larch_core::ISSUE_DEDUP_LIMIT)
            .map(|number| {
                json!({
                    "number": number,
                    "url": format!("https://example.test/issues/{number}"),
                    "id": number,
                    "title": format!("unrelated {number}"),
                    "body": "different",
                })
            })
            .collect();
        let omitted_number = larch_core::ISSUE_DEDUP_LIMIT + 1;
        rows.push(json!({
            "number": omitted_number,
            "url": format!("https://example.test/issues/{omitted_number}"),
            "id": omitted_number,
            "title": leaf.title,
            "body": leaf.body,
        }));
        let candidates = write(
            &root(&directory),
            "over-limit.json",
            &serde_json::to_string(&rows).expect("candidate rows render"),
        );

        assert_eq!(
            reconcile(&path, &identity, &candidates)
                .expect("recovered")
                .number,
            omitted_number.to_string()
        );
        assert_eq!(
            load_record(&path).expect("record reloads").leaves[0].state,
            LeafState::Resolved
        );
    }

    /// Drive each published entrypoint through its own argument vector.
    ///
    /// The five `pub fn` boundaries own the scanner, the required-flag check,
    /// and the contract rows a caller parses, so each is exercised here rather
    /// than only through the black-box parity cases.
    #[test]
    fn every_entrypoint_scans_its_own_command_line() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);
        let identity = record().leaves[0].identity.clone();
        let marked = mark_leaf_in_flight(&record(), &identity).expect("marks in flight");
        let leaf = marked.leaves[0].clone();
        let path = write(&sandbox, "proposal.json", &render_proposal(&marked));
        let candidates = write(
            &sandbox,
            "candidates.json",
            &format!(
                "[{{\"number\":34,\"url\":\"https://example.test/issues/34\",\"id\":99,\"title\":{},\"body\":{}}}]",
                serde_json::to_string(&leaf.title).expect("title renders"),
                serde_json::to_string(&leaf.body).expect("body renders")
            ),
        );
        let refused = ExitCode::from(2);

        assert_eq!(prepare(&arguments(&["--repo", "owner/repo"])), refused);
        assert_eq!(prepare(&arguments(&["--repo"])), refused);
        assert_eq!(
            prepare(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--output",
                "out.json",
                "--managed-partition",
                "maybe",
            ])),
            refused
        );
        assert_eq!(persist_proposal(&arguments(&[])), refused);
        assert_eq!(
            persist_proposal(&arguments(&[
                "--proposal",
                &path,
                "--output-root",
                &text_path(&sandbox)
            ])),
            refused
        );
        assert_eq!(
            persist_proposal(&arguments(&["--snapshot", &path])),
            refused
        );
        assert_eq!(mark_in_flight(&arguments(&["--proposal", &path])), refused);
        assert_eq!(
            record_resolved(&arguments(&["--proposal", &path, "--identity", &identity])),
            refused
        );
        assert_eq!(
            reconcile_in_flight_command(&arguments(&["--proposal", &path])),
            refused
        );

        let published = text_path(&sandbox.join("published.json"));
        assert_eq!(
            persist_proposal(&arguments(&["--proposal", &path, "--output", &published])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            reconcile_in_flight_command(&arguments(&[
                "--proposal",
                &path,
                "--identity",
                &identity,
                "--candidates",
                &candidates,
            ])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            load_record(&path).expect("record reloads").leaves[0].number,
            "34"
        );
        assert_eq!(
            mark_in_flight(&arguments(&["--proposal", &path, "--identity", &identity])),
            refused
        );
        assert_eq!(
            record_resolved(&arguments(&[
                "--proposal",
                &path,
                "--identity",
                &identity,
                "--number",
                "35",
                "--url",
                "https://example.test/issues/35",
            ])),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn a_prepared_partition_publishes_three_artifacts_below_its_roots() {
        let parent_directory = TempDir::new().expect("parent root");
        let child_directory = TempDir::new().expect("child root");
        let parent = root(&parent_directory);
        let child = root(&child_directory);
        let sentinel = parent.join("epic-complete.sentinel");
        let mut values = BTreeMap::from([
            (
                "--snapshot".to_owned(),
                write(&child, "snapshot.json", &managed_snapshot("12")),
            ),
            ("--prepared-root".to_owned(), text_path(&parent)),
            (
                "--prepared-input".to_owned(),
                write(
                    &parent,
                    "input.txt",
                    "### One\n\nFirst.\n\n### Two\n\nSecond.\n",
                ),
            ),
            (
                "--prepared-deps".to_owned(),
                write(&parent, "deps.tsv", "1\t2\n"),
            ),
            ("--completion-sentinel".to_owned(), text_path(&sentinel)),
            ("--output-root".to_owned(), text_path(&child)),
            (
                "--output".to_owned(),
                text_path(&child.join("proposal.json")),
            ),
            (
                "--issue-input-output".to_owned(),
                text_path(&child.join("issue-input.txt")),
            ),
            (
                "--deps-output".to_owned(),
                text_path(&child.join("deps.tsv")),
            ),
        ]);
        assert_eq!(persist_prepared_proposal(&values), Ok(2));
        let published = load_record(&values["--output"]).expect("record reloads");
        assert_eq!(published.leaves.len(), 2);
        assert_eq!(published.common_context, "Shared.");
        assert_eq!(
            fs::read_to_string(&values["--deps-output"]).expect("edge list copied"),
            "1\t2\n"
        );
        fs::write(&sentinel, "done\n").expect("seed the sentinel");
        assert_eq!(
            persist_prepared_proposal(&values),
            Err("stale-completion-sentinel")
        );
        fs::remove_file(&sentinel).expect("clear the sentinel");
        let _ = values.insert("--prepared-input".to_owned(), "relative.txt".to_owned());
        assert_eq!(
            persist_prepared_proposal(&values),
            Err("invalid-prepared-path")
        );
        let _ = values.insert(
            "--prepared-input".to_owned(),
            write(
                &parent,
                "outside.txt",
                "### One\n\nFirst.\n\n### Two\n\nSecond.\n",
            ),
        );
        let _ = values.insert(
            "--snapshot".to_owned(),
            write(
                &child,
                "unmanaged.json",
                "{\"repository\": \"owner/repo\", \"number\": \"12\", \"title\": \"Regular\", \"body\": \"Shared.\", \"state\": \"OPEN\", \"updated_at\": \"2026-08-03T00:00:00Z\"}\n",
            ),
        );
        assert_eq!(persist_prepared_proposal(&values), Err("invalid-snapshot"));
        let _ = values.insert(
            "--snapshot".to_owned(),
            write(&child, "zero.json", &managed_snapshot("0")),
        );
        assert_eq!(persist_prepared_proposal(&values), Err("invalid-epic"));
        let _ = values.insert(
            "--snapshot".to_owned(),
            write(&child, "malformed.json", "[]"),
        );
        assert_eq!(
            persist_prepared_proposal(&values),
            Err("invalid-prepared-partition")
        );
    }

    #[test]
    fn a_standard_batch_composes_exact_record_and_issue_input_bytes() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);
        let snapshot = write(
            &sandbox,
            "snapshot.json",
            &render_snapshot(&snapshot("Regular", "Shared.", "OPEN")),
        );
        let batch = write(
            &sandbox,
            "batch.md",
            "### One\n\nFirst.\n\n### Two\n\nSecond.",
        );
        let output = text_path(&sandbox.join("proposal.json"));
        let issue_input = text_path(&sandbox.join("issue-input.txt"));
        let deps_output = text_path(&sandbox.join("deps.tsv"));
        let mut values = BTreeMap::from([
            ("--snapshot".to_owned(), snapshot),
            ("--batch-input".to_owned(), batch),
            ("--output".to_owned(), output.clone()),
            ("--issue-input-output".to_owned(), issue_input.clone()),
            ("--deps-output".to_owned(), deps_output.clone()),
        ]);

        assert_eq!(persist_standard_proposal(&values), Ok(2));
        let record = load_record(&output).expect("record reloads");
        assert_eq!(
            record
                .leaves
                .iter()
                .map(|leaf| leaf.title.as_str())
                .collect::<Vec<_>>(),
            ["[LEAF OF 12] One", "[LEAF OF 12] Two"]
        );
        assert_eq!(
            record.leaves[1].body,
            format!("{}\n\nSecond.", epic_leaf_opening_text("12"))
        );
        assert_eq!(
            fs::read_to_string(&issue_input).expect("issue input"),
            format!(
                "### One\n\n{}\n\nFirst.\n### Two\n\n{}\n\nSecond.\n",
                epic_leaf_opening_text("12"),
                epic_leaf_opening_text("12")
            )
        );
        assert_eq!(fs::read_to_string(&deps_output).expect("deps output"), "");

        let mut resolved = record;
        let rows: Vec<RemoteLeaf> = resolved
            .leaves
            .iter_mut()
            .enumerate()
            .map(|(index, leaf)| {
                leaf.state = LeafState::Resolved;
                leaf.number = (20 + index).to_string();
                leaf.url = format!("https://example.test/issues/{}", 20 + index);
                RemoteLeaf {
                    number: leaf.number.clone(),
                    title: leaf.title.clone(),
                    body: leaf.body.clone(),
                }
            })
            .collect();
        assert_eq!(verify_graph_state(&resolved, &rows), Ok(()));

        let _ = values.insert("--deps-output".to_owned(), issue_input);
        assert_eq!(
            persist_standard_proposal(&values),
            Err("invalid-standard-path")
        );

        let outside = TempDir::new().expect("outside directory");
        let _ = values.insert("--deps-output".to_owned(), deps_output);
        let _ = values.insert(
            "--batch-input".to_owned(),
            write(
                &root(&outside),
                "outside.md",
                "### One\n\nFirst.\n\n### Two\n\nSecond.\n",
            ),
        );
        assert_eq!(
            persist_standard_proposal(&values),
            Err("invalid-standard-path")
        );
    }

    /// A prepared artifact must be a real regular file inside its own root.
    ///
    /// The three shapes below are the ones a parent partition could be
    /// redirected through: a link out of the declared root, a link inside it,
    /// and a directory standing where a file belongs.
    #[test]
    fn a_prepared_artifact_must_be_a_contained_regular_file() {
        let parent_directory = TempDir::new().expect("parent root");
        let child_directory = TempDir::new().expect("child root");
        let parent = root(&parent_directory);
        let child = root(&child_directory);
        let batch = "### One\n\nFirst.\n\n### Two\n\nSecond.\n";
        let outside = write(&child, "outside-input.txt", batch);
        let _ = write(&parent, "real-input.txt", batch);
        std::os::unix::fs::symlink(&outside, parent.join("escaping.txt")).expect("escaping link");
        std::os::unix::fs::symlink(parent.join("real-input.txt"), parent.join("inside.txt"))
            .expect("contained link");
        fs::create_dir(parent.join("directory.txt")).expect("directory in a file's place");
        let mut values = BTreeMap::from([
            (
                "--snapshot".to_owned(),
                write(&child, "snapshot.json", &managed_snapshot("12")),
            ),
            ("--prepared-root".to_owned(), text_path(&parent)),
            ("--prepared-input".to_owned(), String::new()),
            ("--prepared-deps".to_owned(), write(&parent, "deps.tsv", "")),
            (
                "--completion-sentinel".to_owned(),
                text_path(&parent.join("epic-complete.sentinel")),
            ),
            ("--output-root".to_owned(), text_path(&child)),
            (
                "--output".to_owned(),
                text_path(&child.join("proposal.json")),
            ),
            (
                "--issue-input-output".to_owned(),
                text_path(&child.join("issue-input.txt")),
            ),
            (
                "--deps-output".to_owned(),
                text_path(&child.join("deps.tsv")),
            ),
        ]);
        for name in ["escaping.txt", "inside.txt", "directory.txt"] {
            let _ = values.insert("--prepared-input".to_owned(), text_path(&parent.join(name)));
            assert_eq!(
                persist_prepared_proposal(&values),
                Err("invalid-prepared-partition"),
                "prepared input {name}"
            );
        }
        let _ = values.insert("--prepared-input".to_owned(), outside);
        assert_eq!(
            persist_prepared_proposal(&values),
            Err("invalid-prepared-partition")
        );
        let _ = values.insert(
            "--prepared-input".to_owned(),
            text_path(&parent.join("real-input.txt")),
        );
        assert_eq!(persist_prepared_proposal(&values), Ok(2));
    }
    /// The exact parent-approved batch every completion case is built from.
    const PREPARED_BATCH: &str = "### One\n\nFirst.\n\n### Two\n\nSecond.\n";

    /// The six paths one completed `/epic` run leaves behind.
    struct Completion {
        proposal: String,
        leaves: String,
        sentinel: String,
        root: String,
        input: String,
        deps: String,
    }

    impl Completion {
        /// Confine the three completion artifacts to the fixture's own root.
        fn paths(&self) -> CompletionPaths<'_> {
            CompletionPaths {
                sentinel_file: &self.sentinel,
                sentinel_root: &self.root,
                prepared_input: &self.input,
                prepared_deps: &self.deps,
            }
        }

        /// The argument vector `verify-completion` reads this run through.
        fn completion_arguments(&self) -> Vec<OsString> {
            arguments(&[
                "--sentinel-file",
                &self.sentinel,
                "--sentinel-root",
                &self.root,
                "--prepared-input",
                &self.input,
                "--prepared-deps",
                &self.deps,
                "--repo",
                "owner/repo",
                "--issue",
                "12",
            ])
        }
    }

    /// Publish one prepared partition whose two leaves are already resolved.
    fn completion_fixture(parent: &Path) -> Completion {
        let source = EpicSnapshot {
            repository: "owner/repo".to_owned(),
            number: "12".to_owned(),
            title: managed_title("Split"),
            body: "Shared.".to_owned(),
            state: "OPEN".to_owned(),
            updated_at: "2026-08-03T00:00:00Z".to_owned(),
            adopted_epic: false,
        };
        let (mut record, _issue_input) =
            prepare_proposal_from_batch(&source, PREPARED_BATCH, "1\t2\n")
                .expect("prepares the partition");
        let mut rows = Vec::with_capacity(record.leaves.len());
        for (index, leaf) in record.leaves.iter_mut().enumerate() {
            let number = 21 + index;
            leaf.state = LeafState::Resolved;
            leaf.number = number.to_string();
            leaf.url = format!("https://example.test/issues/{number}");
            rows.push(serde_json::json!({
                "number": number,
                "title": leaf.title,
                "body": leaf.body,
            }));
        }
        Completion {
            proposal: write(parent, "proposal.json", &render_proposal(&record)),
            leaves: write(
                parent,
                "leaves.json",
                &serde_json::Value::Array(rows).to_string(),
            ),
            sentinel: text_path(&parent.join("complete.sentinel")),
            root: text_path(parent),
            input: write(parent, "input.txt", PREPARED_BATCH),
            deps: write(parent, "deps.tsv", "1\t2\n"),
        }
    }

    /// One finalization sink that records the contract it was handed.
    struct RecordingMutation(RefCell<Vec<String>>);

    impl EpicIssueMutation for RecordingMutation {
        fn finalize(
            &self,
            repository: &str,
            issue: &str,
            title: &str,
            body: &str,
            mode: EpicMutationMode,
        ) -> Result<(), &'static str> {
            self.0
                .borrow_mut()
                .push(format!("{repository} {issue} {title} {body} {mode:?}"));
            Ok(())
        }
    }

    /// One finalization sink standing in for a refused live mutation.
    struct RefusedMutation;

    impl EpicIssueMutation for RefusedMutation {
        fn finalize(
            &self,
            _repository: &str,
            _issue: &str,
            _title: &str,
            _body: &str,
            _mode: EpicMutationMode,
        ) -> Result<(), &'static str> {
            Err("stale-identity")
        }
    }

    fn inline_proposal(context: &str) -> String {
        format!(
            "{context}\n<!-- larch:epic-proposal v1 -->\n{}",
            render_proposal(&record())
        )
    }

    #[test]
    fn compatibility_writes_reject_unverified_parts_under_every_boundary() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);
        let sink = RecordingMutation(RefCell::new(Vec::new()));
        let invalid = r#"{"version":2,"parts":[{"id":"11"}]}"#;
        for body in [
            format!("<!-- larch:epic-proposal v1 -->\n{invalid}"),
            format!(
                "<!-- larch:epic-proposal:start -->\n{invalid}\n<!-- larch:epic-proposal:end -->\n"
            ),
            "<!-- larch:epic-proposal v1 -->\n".into(),
        ] {
            let path = write(&sandbox, "body.md", &body);
            assert_eq!(
                mutate_with(
                    &sink,
                    "owner/repo",
                    "12",
                    "[EPIC] Split",
                    &path,
                    EpicMutationMode::Standard
                ),
                Err("invalid-proposal-record")
            );
        }
        assert!(sink.0.borrow().is_empty());
    }

    #[test]
    fn finalization_writes_only_a_body_that_keeps_the_epic_contract() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);
        let final_body = inline_proposal("Context");
        let body = write(&sandbox, "body.md", &final_body);
        let bare = write(&sandbox, "bare.md", "Context only\n");
        let sink = RecordingMutation(RefCell::new(Vec::new()));

        assert_eq!(
            mutate_with(
                &sink,
                "owner/repo",
                "12",
                "[EPIC] Split",
                &body,
                EpicMutationMode::ManagedPartition,
            ),
            Ok(())
        );
        assert_eq!(
            sink.0.borrow().as_slice(),
            [format!(
                "owner/repo 12 [EPIC] Split {final_body} ManagedPartition"
            )]
        );
        // Adoption keeps the exact external title, so a legacy prefix survives.
        assert_eq!(
            mutate_with(
                &sink,
                "owner/repo",
                "12",
                "[UMBRELLA] External split",
                &body,
                EpicMutationMode::AdoptedEpic,
            ),
            Ok(())
        );
        assert_eq!(
            mutate_with(
                &sink,
                "owner/repo",
                "12",
                &managed_title("Split"),
                &body,
                EpicMutationMode::Standard
            ),
            Err("invalid-final-epic")
        );
        assert_eq!(
            mutate_with(
                &sink,
                "owner/repo",
                "12",
                "[EPIC] Split",
                &bare,
                EpicMutationMode::Standard,
            ),
            Err("invalid-final-epic")
        );
        assert_eq!(
            mutate_with(
                &sink,
                "owner/repo",
                "12",
                "[EPIC] Split",
                "/larch-epic-absent-body.md",
                EpicMutationMode::Standard
            ),
            Err("mutation-failed")
        );
        assert_eq!(
            mutate_with(
                &RefusedMutation,
                "owner/repo",
                "12",
                "[EPIC] Split",
                &body,
                EpicMutationMode::Standard
            ),
            Err("stale-identity")
        );
        // Only the two accepted contracts reached the sink.
        assert_eq!(sink.0.borrow().len(), 2);
    }

    #[test]
    fn finalization_never_writes_the_legacy_form() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);
        let final_body = inline_proposal("Context");
        let body = write(&sandbox, "body.md", &final_body);
        let legacy = write(
            &sandbox,
            "legacy.md",
            "Context\n<!-- larch:umbrella-proposal v1 -->\n",
        );
        let sink = RecordingMutation(RefCell::new(Vec::new()));
        for (title, body) in [("[UMBRELLA] Split", &body), ("[EPIC] Split", &legacy)] {
            for mode in [
                EpicMutationMode::Standard,
                EpicMutationMode::ManagedPartition,
            ] {
                assert_eq!(
                    mutate_with(&sink, "owner/repo", "12", title, body, mode),
                    Err("invalid-final-epic"),
                    "{title} {mode:?}"
                );
            }
        }
        assert_eq!(
            mutate_with(
                &sink,
                "owner/repo",
                "12",
                "[UMBRELLA] External split",
                &legacy,
                EpicMutationMode::AdoptedEpic,
            ),
            Err("invalid-final-epic")
        );
        assert!(sink.0.borrow().is_empty());
    }

    #[test]
    fn a_verified_graph_publishes_the_sentinel_the_parent_rechecks() {
        let directory = TempDir::new().expect("temporary directory");
        let parent = root(&directory);
        let fixture = completion_fixture(&parent);
        let paths = fixture.paths();

        assert_eq!(
            verify_graph(&fixture.proposal, &fixture.leaves, Some(&paths)),
            Ok(())
        );
        let published = fs::read_to_string(&fixture.sentinel).expect("sentinel published");
        assert!(published.starts_with(
            "EPIC_SENTINEL_VERSION=3\nREPOSITORY=owner/repo\nEPIC_REF=owner/repo#12\n"
        ));
        assert!(published.ends_with("GRAPH_VERIFIED=true\n"));
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Ok("owner/repo#12".to_owned())
        );

        // The parent rebuilds the proof from its own artifacts, so editing one
        // after the fact invalidates the sentinel without touching it.
        fs::write(&fixture.deps, "").expect("rewrite the edge list");
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Err("stale-completion-sentinel")
        );
        assert_eq!(
            verify_graph(&fixture.proposal, &fixture.leaves, Some(&paths)),
            Err("stale-prepared-partition")
        );
        fs::write(&fixture.deps, "1\t2\n").expect("restore the edge list");
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Ok("owner/repo#12".to_owned())
        );
    }

    #[test]
    fn verification_refuses_every_incomplete_or_unreadable_graph() {
        let directory = TempDir::new().expect("temporary directory");
        let parent = root(&directory);
        let fixture = completion_fixture(&parent);
        let paths = fixture.paths();

        assert_eq!(
            verify_graph(&fixture.proposal, "/larch-epic-absent.json", None),
            Err("invalid-proposal-record")
        );
        let unusable = write(&parent, "object.json", "{}\n");
        assert_eq!(
            verify_graph(&fixture.proposal, &unusable, None),
            Err("incomplete-graph-state")
        );
        let scalar_rows = write(&parent, "scalars.json", "[3]\n");
        assert_eq!(
            verify_graph(&fixture.proposal, &scalar_rows, None),
            Err("incomplete-graph-state")
        );
        let renumbered = write(
            &parent,
            "renumbered.json",
            "[{\"number\": 0, \"title\": \"t\", \"body\": \"b\"}]\n",
        );
        assert_eq!(
            verify_graph(&fixture.proposal, &renumbered, None),
            Err("incomplete-graph-state")
        );
        // A record whose leaves never resolved cannot authorize a sentinel.
        let pending = write(&parent, "pending.json", &render_proposal(&record()));
        assert_eq!(
            verify_graph(&pending, &fixture.leaves, None),
            Err("incomplete-graph-state")
        );
        assert!(!Path::new(&fixture.sentinel).exists());

        let missing_root = CompletionPaths {
            sentinel_root: "/larch-epic-missing-root",
            ..paths
        };
        assert_eq!(
            verify_graph(&fixture.proposal, &fixture.leaves, Some(&missing_root)),
            Err("sentinel-write-failed")
        );
        let escaping = CompletionPaths {
            prepared_input: "/larch-epic-outside/input.txt",
            ..paths
        };
        assert_eq!(
            verify_graph(&fixture.proposal, &fixture.leaves, Some(&escaping)),
            Err("sentinel-write-failed")
        );
    }

    #[test]
    fn a_completion_proof_is_refused_unless_every_row_is_rebuilt() {
        let directory = TempDir::new().expect("temporary directory");
        let parent = root(&directory);
        let fixture = completion_fixture(&parent);
        let paths = fixture.paths();
        assert_eq!(
            verify_graph(&fixture.proposal, &fixture.leaves, Some(&paths)),
            Ok(())
        );

        assert_eq!(
            check_completion("owner/repo", "0", &paths),
            Err("invalid-epic")
        );
        assert_eq!(
            check_completion("owner", "12", &paths),
            Err("invalid-repository")
        );
        assert_eq!(
            check_completion("owner/repo", "13", &paths),
            Err("stale-completion-sentinel")
        );
        let published = fs::read_to_string(&fixture.sentinel).expect("sentinel published");
        fs::write(&fixture.sentinel, published.replace('\n', "\r\n")).expect("rewrite the proof");
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Err("invalid-completion-sentinel")
        );
        fs::write(&fixture.sentinel, "GRAPH_VERIFIED=true\n").expect("truncate the proof");
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Err("invalid-completion-sentinel")
        );
        fs::remove_file(&fixture.sentinel).expect("drop the proof");
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Err("invalid-completion-sentinel")
        );
        fs::write(&fixture.input, "### Only\n\nOne item.\n").expect("shrink the batch");
        assert_eq!(
            check_completion("owner/repo", "12", &paths),
            Err("invalid-completion-sentinel")
        );
    }

    #[test]
    fn every_completion_entrypoint_scans_its_own_command_line() {
        let directory = TempDir::new().expect("temporary directory");
        let parent = root(&directory);
        let fixture = completion_fixture(&parent);
        let refused = ExitCode::from(2);

        assert_eq!(mutate(&arguments(&["--repo", "owner/repo"])), refused);
        assert_eq!(mutate(&arguments(&["--repo"])), refused);
        assert_eq!(
            mutate(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                "[UMBRELLA] Split",
                "--body-file",
                &fixture.input,
                "--managed-partition",
                "maybe",
            ])),
            refused
        );
        assert_eq!(
            verify(&arguments(&["--proposal", &fixture.proposal])),
            refused
        );
        assert_eq!(verify(&arguments(&["--leaves"])), refused);
        // A partial completion group is a usage refusal, not a missing proof.
        assert_eq!(
            verify(&arguments(&[
                "--proposal",
                &fixture.proposal,
                "--leaves",
                &fixture.leaves,
                "--sentinel-file",
                &fixture.sentinel,
            ])),
            refused
        );
        assert_eq!(
            verify(&arguments(&[
                "--proposal",
                &fixture.proposal,
                "--leaves",
                &fixture.leaves
            ])),
            ExitCode::SUCCESS
        );
        assert!(!Path::new(&fixture.sentinel).exists());
        assert_eq!(
            verify_completion(&arguments(&["--repo", "owner/repo"])),
            refused
        );
        assert_eq!(
            verify_completion(&arguments(&[
                "--sentinel-file",
                &fixture.sentinel,
                "--sentinel-root",
                &fixture.root,
                "--prepared-input",
                &fixture.input,
                "--prepared-deps",
                &fixture.deps,
            ])),
            refused
        );
        assert_eq!(verify_completion(&fixture.completion_arguments()), refused);

        assert_eq!(
            verify(&arguments(&[
                "--proposal",
                &fixture.proposal,
                "--leaves",
                &fixture.leaves,
                "--sentinel-file",
                &fixture.sentinel,
                "--sentinel-root",
                &fixture.root,
                "--prepared-input",
                &fixture.input,
                "--prepared-deps",
                &fixture.deps,
            ])),
            ExitCode::SUCCESS
        );
        assert_eq!(
            verify_completion(&fixture.completion_arguments()),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn mutate_rejects_invalid_or_conflicting_mode_flags() {
        let refused = ExitCode::from(2);
        assert_eq!(
            mutate(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                "[UMBRELLA] Split",
                "--body-file",
                "/larch-epic-body.md",
                "--adopted-epic",
                "maybe",
            ])),
            refused
        );
        assert_eq!(
            mutate(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                "[UMBRELLA] Split",
                "--body-file",
                "/larch-epic-body.md",
                "--managed-partition",
                "true",
                "--adopted-epic",
                "true",
            ])),
            refused
        );
    }

    /// One issue response whose freshness field is `updated_at`.
    fn issue_at(title: &str, body: &str, updated_at: &str) -> IssueServiceExchange {
        let mut value = issue_response(12, 120, title, body);
        value["updated_at"] = json!(updated_at);
        IssueServiceExchange::any_json(200, value.to_string()).expect("issue response")
    }

    fn proposal_comment(
        source: &EpicSnapshot,
        record: &ProposalRecord,
        title: &str,
    ) -> (String, Value) {
        let mut plan =
            larch_core::epic_parts::Publication::plan(record, &source.body).expect("plan");
        plan.set_flight_anchor(Some(12));
        let part = plan.parts()[0].clone();
        let body = plan
            .render(&source.body, &["77".into()])
            .expect("description");
        let comments = json!([{
            "id":77, "node_id":"C_77", "body":part,
            "url":"https://example.test/repos/owner/repo/issues/comments/77",
            "html_url":"https://github.com/owner/repo/issues/12#issuecomment-77",
            "user":issue_response(12,120,title,"")["user"],
            "created_at":source.updated_at, "updated_at":source.updated_at,
        }]);
        (body, comments)
    }

    #[test]
    fn github_first_publish_retries_keep_every_source_byte_and_reuse_the_verified_part() {
        let title = "[EPIC] Split";
        let managed = managed_title("Split");
        for (original, flag) in [
            ("Split", ""),
            (&managed, "--managed-partition"),
            (title, "--adopted-epic"),
        ] {
            let directory = TempDir::new().expect("scratch");
            let sandbox = root(&directory);
            let mut source = snapshot(original, "Context.\n\n\n", "OPEN");
            source.adopted_epic = original == title;
            let approved = write(&sandbox, "snapshot.json", &render_snapshot(&source));
            let (mut record, _) =
                prepare_proposal_from_batch(&source, PREPARED_BATCH, "").expect("partition");
            for leaf in &mut record.leaves {
                leaf.state = LeafState::InFlight;
            }
            let file = write(&sandbox, "approved.json", &render_proposal(&record));
            let (body, comments) = proposal_comment(&source, &record, title);
            assert!(body.starts_with(&source.body));
            let posted = "2026-08-03T00:00:01Z";
            let old = || issue_at(original, &source.body, posted);
            let new = || issue_at(title, &body, "2026-08-03T00:00:02Z");
            let response = |value: &Value| {
                IssueServiceExchange::any_json(200, value.to_string()).expect("JSON")
            };
            let mut command = vec![
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                title,
                "--proposal",
                &file,
                "--snapshot",
                &approved,
            ];
            if !flag.is_empty() {
                command.extend([flag, "true"]);
            }
            let run = || mutate(&arguments(&command));
            // A timestamp change with no part, or a title change even
            // with the snapshot, is not proof of a previous attempt.
            for responses in [
                vec![old(), response(&json!([]))],
                vec![issue_at("Edited", &source.body, posted)],
            ] {
                let (github, server) = service(responses);
                assert_eq!(with_test_github_service(github, run), ExitCode::from(2));
                assert!(
                    server
                        .finish()
                        .expect("refused")
                        .iter()
                        .all(|request| request.method == "GET")
                );
            }
            let mut responses = vec![old(), response(&comments)];
            if source.adopted_epic {
                responses.extend([response(&json!([])), response(&json!([]))]);
            }
            responses.extend([
                response(&comments),
                response(&json!([issue_response(12, 120, original, &source.body)])),
                response(&comments),
                old(),
                old(),
                new(),
                new(),
            ]);
            let (github, server) = service(responses);
            assert_eq!(with_test_github_service(github, run), ExitCode::SUCCESS);
            let requests = server.finish().expect("retried");
            assert_eq!(
                requests
                    .iter()
                    .filter(|request| request.method == "PATCH")
                    .count(),
                1
            );
            assert!(!requests.iter().any(|request| request.method == "POST"));
        }
    }

    #[test]
    fn github_refuses_a_pull_request_before_staging_parts() {
        let directory = TempDir::new().expect("scratch");
        let file = write(
            &root(&directory),
            "proposal.json",
            &render_proposal(&record()),
        );
        let mut pr = issue_response(12, 120, "Split", "context");
        pr["updated_at"] = json!(record().expected_updated_at);
        pr["pull_request"] = json!({
            "url": "https://example.test/repos/owner/repo/pulls/12",
            "html_url": "https://github.com/owner/repo/pull/12",
            "diff_url": "https://github.com/owner/repo/pull/12.diff",
            "patch_url": "https://github.com/owner/repo/pull/12.patch",
        });
        let (github, server) =
            service([IssueServiceExchange::any_json(200, pr.to_string()).expect("pull request")]);
        assert_eq!(
            with_test_github_service(github, || mutate(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                "[EPIC] Split",
                "--proposal",
                &file
            ]))),
            ExitCode::from(2)
        );
        assert_eq!(server.finish().expect("only the issue read").len(), 1);
    }

    #[test]
    fn github_compatibility_writer_never_replaces_an_existing_checkpoint() {
        let directory = TempDir::new().expect("scratch");
        let file = write(&root(&directory), "body.md", &inline_proposal("Updated"));
        for marker in ["epic-proposal", "umbrella-proposal"] {
            for header in [
                format!("<!-- larch:{marker} v1 -->\n{{}}"),
                format!("<!-- larch:{marker}:start -->\n{{}}\n<!-- larch:{marker}:end -->\n"),
            ] {
                let (github, server) =
                    service([issue_at("[EPIC] Split", &header, "2026-08-03T00:00:00Z")]);
                assert_eq!(
                    with_test_github_service(github, || mutate(&arguments(&[
                        "--repo",
                        "owner/repo",
                        "--issue",
                        "12",
                        "--title",
                        "[EPIC] Split",
                        "--body-file",
                        &file
                    ]))),
                    ExitCode::from(2)
                );
                assert!(
                    server
                        .finish()
                        .expect("refused")
                        .iter()
                        .all(|request| request.method == "GET")
                );
            }
        }
    }

    #[test]
    fn github_publishes_verified_parts_before_conversion_and_recovers_without_files() {
        let directory = TempDir::new().expect("scratch");
        let sandbox = root(&directory);
        let source = snapshot("Split", "Context.", "OPEN");
        let (record, _) =
            prepare_proposal_from_batch(&source, PREPARED_BATCH, "1\t2\n").expect("partition");
        let file = write(&sandbox, "approved.json", &render_proposal(&record));
        assert_eq!(
            mark_in_flight(&arguments(&["--proposal", &file, "--all-pending", "true"])),
            ExitCode::SUCCESS
        );
        let record = load_record(&file).expect("in flight");
        assert!(
            record
                .leaves
                .iter()
                .all(|leaf| leaf.state == LeafState::InFlight)
        );

        let title = "[EPIC] Split";
        let (body, comments) = proposal_comment(&source, &record, title);
        let response =
            |value: &Value| IssueServiceExchange::any_json(200, value.to_string()).expect("JSON");
        let posted = "2026-08-03T00:00:01Z";
        let patched = "2026-08-03T00:00:02Z";
        let (github, server) = service([
            issue_at(&source.title, &source.body, &source.updated_at),
            response(&json!([])),
            response(&json!([issue_response(12, 120, "Split", "Context.")])),
            IssueServiceExchange::json(
                "POST",
                "/repos/owner/repo/issues/12/comments",
                201,
                comments[0].to_string(),
            )
            .expect("new comment"),
            response(&comments),
            response(&comments),
            issue_at("Split", "Context.", posted),
            issue_at("Split", "Context.", posted),
            issue_at(title, &body, patched),
            issue_at(title, &body, patched),
        ]);
        assert_eq!(
            with_test_github_service(github, || mutate(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                title,
                "--proposal",
                &file,
            ]))),
            ExitCode::SUCCESS
        );
        let writes: Vec<_> = server
            .finish()
            .expect("write")
            .into_iter()
            .filter(|r| r.method != "GET")
            .collect();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[1].method, "PATCH");
        assert_eq!(
            serde_json::from_slice::<Value>(&writes[1].body.bytes).expect("patch")["body"],
            body
        );
        drop(directory);

        let fresh = TempDir::new().expect("empty scratch");
        let proposal = text_path(&root(&fresh).join("proposal.json"));
        let pending = text_path(&root(&fresh).join("pending.txt"));
        let first = &record.leaves[0];
        let (github, server) = service([
            issue_at(title, &body, patched),
            response(&comments),
            response(&json!([
                issue_response(13, 130, &first.title, &first.body),
                issue_response(12, 120, title, &body)
            ])),
        ]);
        assert_eq!(
            with_test_github_service(github, || reconcile_in_flight_command(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--output",
                &proposal,
                "--issue-input-output",
                &pending,
            ]))),
            ExitCode::SUCCESS
        );
        server.join().expect("read only");
        let restored = load_record(&proposal).expect("record");
        assert_eq!(restored.leaves[0].number, "13");
        assert_eq!(restored.leaves[1].state, LeafState::Pending);
        let batch = fs::read_to_string(&pending).expect("batch");
        assert!(!batch.contains(&first.body));
        assert!(batch.contains(&record.leaves[1].body));
    }

    #[test]
    fn a_prepared_resume_checks_both_files_without_writing_a_completion_sentinel() {
        let directory = TempDir::new().expect("scratch");
        let sandbox = root(&directory);
        let sentinel = sandbox.join("complete");
        let flags = BTreeMap::from([
            ("--sentinel-root".to_owned(), text_path(&sandbox)),
            ("--sentinel-file".to_owned(), text_path(&sentinel)),
            (
                "--prepared-input".to_owned(),
                write(&sandbox, "input", PREPARED_BATCH),
            ),
            (
                "--prepared-deps".to_owned(),
                write(&sandbox, "deps", "1\t2\n"),
            ),
        ]);
        let (record, _) = prepare_proposal_from_batch(
            &snapshot("Split", "Context.", "OPEN"),
            PREPARED_BATCH,
            "1\t2\n",
        )
        .expect("partition");
        assert_eq!(super::check_resumed_partition(&flags, &record), Ok(()));
        assert!(!sentinel.exists());
        fs::write(&flags["--prepared-deps"], "2\t1\n").expect("change dependency");
        assert_eq!(
            super::check_resumed_partition(&flags, &record),
            Err("stale-prepared-partition")
        );
        fs::write(&sentinel, "old").expect("stale marker");
        assert_eq!(
            super::check_resumed_partition(&flags, &record),
            Err("stale-completion-sentinel")
        );
    }

    /// A partition a parent `/design` approved, and a caller-drafted record,
    /// cannot start a new epic with a lift section either.
    #[test]
    fn a_new_record_with_a_lift_section_is_refused_on_every_path() {
        let directory = TempDir::new().expect("scratch");
        let sandbox = root(&directory);
        let lifted = lifted_record();
        let draft = write(&sandbox, "draft.json", &render_proposal(&lifted));
        let output = text_path(&sandbox.join("proposal.json"));
        assert_eq!(
            persist_proposal(&arguments(&["--proposal", &draft, "--output", &output])),
            ExitCode::from(2)
        );
        let path = |name: &str| text_path(&sandbox.join(name));
        let source = snapshot(&managed_title("Split"), "Context.", "OPEN");
        let values = BTreeMap::from([
            (
                "--snapshot".to_owned(),
                write(&sandbox, "snapshot.json", &render_snapshot(&source)),
            ),
            ("--prepared-root".to_owned(), text_path(&sandbox)),
            (
                "--prepared-input".to_owned(),
                write(&sandbox, "batch.md", &lifted_batch()),
            ),
            ("--prepared-deps".to_owned(), write(&sandbox, "deps", "")),
            ("--completion-sentinel".to_owned(), path("complete")),
            ("--output-root".to_owned(), text_path(&sandbox)),
            ("--output".to_owned(), output.clone()),
            ("--issue-input-output".to_owned(), path("input.txt")),
            ("--deps-output".to_owned(), path("deps.tsv")),
        ]);
        assert_eq!(
            persist_prepared_proposal(&values),
            Err("approvals-lift-section")
        );
        assert!(!Path::new(&output).exists());
    }

    fn lifted_batch() -> String {
        use larch_core::implement_epic::forge::ForgeKind;
        let owed = "code owners on main";
        let lift = larch_test_support::legacy_lift_section(ForgeKind::GitHub, owed, 2);
        format!("### One\n\nFirst.\n\n### Two\n\nSecond.\n\n{lift}\n")
    }

    /// A pending record an earlier `/epic --approvals-lift` published.
    fn lifted_record() -> ProposalRecord {
        let source = snapshot("Split", "Context.", "OPEN");
        prepare_proposal_from_batch(&source, &lifted_batch(), "")
            .expect("partition")
            .0
    }

    /// `epic mutate` hands `--approved-batch` to the publisher, which writes
    /// nothing without the digest of the changed batch.
    #[test]
    fn github_replaces_a_lifted_record_only_with_the_approved_digest() {
        use larch_core::epic_lift_removal::{pending_batch_digest, remove_unfiled_lifts};
        let directory = TempDir::new().expect("scratch");
        let title = "[EPIC] Split";
        let old = lifted_record();
        let next = remove_unfiled_lifts(&old)
            .expect("removable")
            .expect("changed")
            .record;
        let file = write(&root(&directory), "proposal.json", &render_proposal(&next));
        let checkpoint = |record: &ProposalRecord, before: &str, id: u64| {
            let plan = larch_core::epic_parts::Publication::plan(record, before).expect("plan");
            let part = plan.parts()[0].clone();
            let body = plan.render(before, &[id.to_string()]).expect("description");
            let comment = json!({
                "id": id, "node_id": format!("C_{id}"), "body": part,
                "url": format!("https://example.test/repos/owner/repo/issues/comments/{id}"),
                "html_url": format!("https://github.com/owner/repo/issues/12#issuecomment-{id}"),
                "issue_url": "https://example.test/repos/owner/repo/issues/12",
                "user": issue_response(12, 120, title, "")["user"],
                "created_at": "2026-08-03T00:00:00Z", "updated_at": "2026-08-03T00:00:00Z",
                "author_association": "OWNER",
            });
            (body, comment)
        };
        let (before, first) = checkpoint(&old, "Context.", 77);
        let (after, second) = checkpoint(&next, &before, 78);
        let opening = epic_leaf_opening_text("12");
        let digest = pending_batch_digest(&format!(
            "### One\n\n{opening}\n\nFirst.\n### Two\n\n{opening}\n\nSecond.\n"
        ));
        let response =
            |value: &Value| IssueServiceExchange::any_json(200, value.to_string()).expect("JSON");
        let read = |body: &str| issue_at(title, body, "2026-08-03T00:00:01Z");
        let line = |extra: &[&str]| {
            let base = ["--repo", "owner/repo", "--issue", "12", "--title", title];
            arguments(&[&base[..], extra].concat())
        };
        for approved in [&[][..], &["--approved-batch", "0"]] {
            let (github, server) = service([read(&before), response(&json!([first]))]);
            let command = line(&[&["--proposal", &file], approved].concat());
            assert_eq!(
                with_test_github_service(github, || mutate(&command)),
                ExitCode::from(2)
            );
            let requests = server.finish().expect("refused after the reads");
            assert_eq!(requests.len(), 2);
            assert!(requests.iter().all(|request| request.method == "GET"));
        }
        let (github, server) = service([
            read(&before),
            response(&json!([first])),
            IssueServiceExchange::json(
                "POST",
                "/repos/owner/repo/issues/12/comments",
                201,
                second.to_string(),
            )
            .expect("new comment"),
            response(&json!([first, second])),
            response(&json!([first, second])),
            read(&before),
            read(&before),
            issue_at(title, &after, "2026-08-03T00:00:02Z"),
            issue_at(title, &after, "2026-08-03T00:00:02Z"),
        ]);
        let command = line(&["--proposal", &file, "--approved-batch", &digest]);
        assert_eq!(
            with_test_github_service(github, || mutate(&command)),
            ExitCode::SUCCESS
        );
        let requests = server.finish().expect("published");
        assert!(requests.iter().any(|request| request.method == "PATCH"));
        // The digest approves a proposal, never a free body.
        assert_eq!(
            mutate(&line(&["--body-file", &file, "--approved-batch", &digest])),
            ExitCode::from(2)
        );
    }

    /// Run `epic mutate` against the fake GitHub service and return the
    /// one PATCH it sent: the before-read, the owner's fresh read, the edit,
    /// and the read-back of `title` and `body`.
    fn mutate_live(before: (&str, &str), title: &str, body: &str, mode_flag: &[&str]) -> Value {
        let directory = TempDir::new().expect("temporary directory");
        let body_file = write(&root(&directory), "final-body.md", body);
        let (github, server) = service([
            issue_at(before.0, before.1, "2026-08-03T00:00:00Z"),
            issue_at(before.0, before.1, "2026-08-03T00:00:00Z"),
            issue_at(title, body, "2026-08-03T00:00:01Z"),
            issue_at(title, body, "2026-08-03T00:00:01Z"),
        ]);
        let mut command = vec![
            "--repo",
            "owner/repo",
            "--issue",
            "12",
            "--title",
            title,
            "--body-file",
            &body_file,
        ];
        command.extend_from_slice(mode_flag);
        assert_eq!(
            with_test_github_service(github, || mutate(&arguments(&command))),
            ExitCode::SUCCESS
        );
        let requests = server.finish().expect("stub finished");
        let patches: Vec<Value> = requests
            .iter()
            .filter(|request| request.method == "PATCH")
            .map(|request| serde_json::from_slice(&request.body.bytes).expect("edit JSON"))
            .collect();
        assert_eq!(patches.len(), 1);
        patches[0].clone()
    }

    /// Prepare issue 12 through the fake GitHub service and return its snapshot.
    fn prepare_snapshot(title: &str, body: &str, recordless_epic: bool) -> EpicSnapshot {
        let (_directory, output) = snapshot_output();
        let mut exchanges = vec![
            IssueServiceExchange::json(
                "GET",
                "/repos/owner/repo/issues/12",
                200,
                issue_response(12, 120, title, body).to_string(),
            )
            .expect("source response"),
        ];
        if recordless_epic {
            exchanges.push(
                IssueServiceExchange::json(
                    "GET",
                    "/repos/owner/repo/issues/12/sub_issues",
                    200,
                    "[]",
                )
                .expect("empty children response"),
            );
            exchanges.push(
                IssueServiceExchange::json(
                    "GET",
                    "/repos/owner/repo/issues/12/dependencies/blocked_by",
                    200,
                    "[]",
                )
                .expect("empty blockers response"),
            );
        }
        let (github, server) = service(exchanges);
        assert_eq!(prepare_live(github, &output), ExitCode::SUCCESS);
        server.join().expect("source was fully read");
        let text = fs::read_to_string(&output).expect("snapshot published");
        super::parse_snapshot(&text, false).expect("snapshot reloads")
    }

    /// Resolve every unresolved recorded leaf to issue 21, 22, ... by its
    /// position and return the live rows of the whole graph.
    fn resolve_all(proposal: &str) -> String {
        let record = load_record(proposal).expect("record reloads");
        let mut rows = Vec::new();
        for (index, leaf) in record.leaves.iter().enumerate() {
            let number = 21 + index;
            rows.push(json!({"number": number, "title": leaf.title, "body": leaf.body}));
            if leaf.state == LeafState::Resolved {
                assert_eq!(leaf.number, number.to_string());
                continue;
            }
            assert_eq!(
                mark_in_flight(&arguments(&[
                    "--proposal",
                    proposal,
                    "--identity",
                    &leaf.identity
                ])),
                ExitCode::SUCCESS
            );
            assert_eq!(
                resolve_into(
                    proposal,
                    &ResolvedLeaf {
                        identity: leaf.identity.clone(),
                        number: number.to_string(),
                        url: format!("https://github.com/owner/repo/issues/{number}"),
                        issue_id: (900 + index).to_string(),
                    }
                ),
                Ok(())
            );
        }
        Value::Array(rows).to_string()
    }

    #[test]
    fn a_new_epic_is_created_filed_finalized_resumed_and_verified_on_github_fakes() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);

        // Create: a regular issue is prepared, and its leaves are composed.
        let source = prepare_snapshot("Ship the thing", "Shared.", false);
        assert!(!source.adopted_epic);
        let snapshot_path = write(&sandbox, "snapshot.json", &render_snapshot(&source));
        let batch = write(&sandbox, "batch.md", PREPARED_BATCH);
        let deps = write(&sandbox, "deps.tsv", "1\t2\n");
        let proposal = text_path(&sandbox.join("proposal.json"));
        let issue_input = text_path(&sandbox.join("issue-input.txt"));
        let values = BTreeMap::from([
            ("--snapshot".to_owned(), snapshot_path),
            ("--batch-input".to_owned(), batch),
            ("--deps".to_owned(), deps),
            ("--output".to_owned(), proposal.clone()),
            ("--issue-input-output".to_owned(), issue_input.clone()),
            (
                "--deps-output".to_owned(),
                text_path(&sandbox.join("persisted-deps.tsv")),
            ),
        ]);
        assert_eq!(persist_standard_proposal(&values), Ok(2));

        // Leaf filing: `/issue` reads leaves that open in the epic form.
        let opening = epic_leaf_opening_text("12");
        assert_eq!(
            fs::read_to_string(&issue_input).expect("issue input"),
            format!("### One\n\n{opening}\n\nFirst.\n### Two\n\n{opening}\n\nSecond.\n")
        );
        let record = load_record(&proposal).expect("record reloads");
        assert!(
            record
                .leaves
                .iter()
                .all(|leaf| leaf.body.starts_with(&opening))
        );

        // In-flight recovery binds an epic-form leaf to its one exact issue.
        let identity = record.leaves[0].identity.clone();
        assert_eq!(
            mark_in_flight(&arguments(&[
                "--proposal",
                &proposal,
                "--identity",
                &identity
            ])),
            ExitCode::SUCCESS
        );
        let candidates = write(
            &sandbox,
            "candidates.json",
            &json!([{
                "number": 21,
                "url": "https://github.com/owner/repo/issues/21",
                "id": 900,
                "title": record.leaves[0].title,
                "body": record.leaves[0].body,
            }])
            .to_string(),
        );
        assert_eq!(
            reconcile(&proposal, &identity, &candidates).map(|leaf| leaf.number),
            Ok("21".to_owned())
        );
        let leaves = write(&sandbox, "leaves.json", &resolve_all(&proposal));

        // Finalize: the one live write titles the issue `[EPIC]` and embeds
        // the epic proposal marker.
        let body = inline_proposal("Shared.");
        let edit = mutate_live(
            ("Ship the thing", "Shared."),
            "[EPIC] Ship the thing",
            &body,
            &[],
        );
        assert_eq!(edit["title"], "[EPIC] Ship the thing");
        assert_eq!(edit["body"], body);

        // Final verification proves the recorded graph.
        assert_eq!(verify_graph(&proposal, &leaves, None), Ok(()));

        // Resume: the finalized `[EPIC]` resumes from its record, not as a
        // fresh conversion or an adoption.
        let resumed = prepare_snapshot("[EPIC] Ship the thing", &body, false);
        assert!(!resumed.adopted_epic);
        assert_eq!(resumed.title, "[EPIC] Ship the thing");
    }

    #[test]
    fn a_managed_partition_converts_to_an_epic_on_github_fakes() {
        let body = inline_proposal("Original body");
        let edit = mutate_live(
            (&managed_title("Split"), "Original body\n"),
            "[EPIC] Split",
            &body,
            &["--managed-partition", "true"],
        );
        assert_eq!(edit["title"], "[EPIC] Split");
        assert_eq!(edit["body"], body);
    }

    #[test]
    fn a_recordless_epic_is_adopted_with_its_exact_title_on_github_fakes() {
        for title in ["[UMBRELLA] External split", "[EPIC] External split"] {
            let source = prepare_snapshot(title, "External context.", true);
            assert!(source.adopted_epic, "{title}");
            assert!(render_snapshot(&source).contains("\"source\": \"adopted-epic\""));
            let body = inline_proposal("External context.");
            let edit = mutate_live(
                (title, "External context."),
                title,
                &body,
                &["--adopted-epic", "true"],
            );
            assert_eq!(edit["title"], title);
            assert_eq!(edit["body"], body);
        }
    }

    #[test]
    fn a_mutation_keeps_every_implement_epic_block_or_is_refused() {
        let title = "[EPIC] External split";
        let state =
            "<!-- implement-epic:state:begin -->\nstate\n<!-- implement-epic:state:end -->\n";
        let before = format!("External context.\n{state}");
        let kept = inline_proposal(&before);
        let edit = mutate_live((title, &before), title, &kept, &["--adopted-epic", "true"]);
        assert_eq!(edit["body"], kept.as_str());

        let directory = TempDir::new().expect("temporary directory");
        let dropped = write(
            &root(&directory),
            "final-body.md",
            &inline_proposal("External context."),
        );
        let (github, server) = service([issue_at(title, &before, "2026-08-03T00:00:00Z")]);
        assert_eq!(
            with_test_github_service(github, || mutate(&arguments(&[
                "--repo",
                "owner/repo",
                "--issue",
                "12",
                "--title",
                title,
                "--body-file",
                &dropped,
                "--adopted-epic",
                "true",
            ]))),
            ExitCode::from(2)
        );
        let requests = server.finish().expect("stub finished");
        assert!(requests.iter().all(|request| request.method != "PATCH"));
    }

    #[test]
    fn a_snapshot_reads_both_adoption_source_values() {
        let adopted = EpicSnapshot {
            adopted_epic: true,
            ..snapshot("[UMBRELLA] External split", "External context.", "OPEN")
        };
        let written = render_snapshot(&adopted);
        assert!(written.contains("\"source\": \"adopted-epic\""));
        let legacy = written.replace("adopted-epic", "adopted-umbrella");
        for text in [&written, &legacy] {
            assert_eq!(super::parse_snapshot(text, false), Ok(adopted.clone()));
        }
        assert_eq!(
            super::parse_snapshot(&written.replace("adopted-epic", "adopted-other"), false),
            Err("invalid-snapshot")
        );
    }

    #[test]
    fn a_legacy_epic_from_before_the_upgrade_resumes_and_verifies() {
        let directory = TempDir::new().expect("temporary directory");
        let sandbox = root(&directory);
        let legacy_body = "Shared.\n<!-- larch:umbrella-proposal v1 -->\n";
        let resumed = prepare_snapshot("[UMBRELLA] Ship the thing", legacy_body, false);
        assert!(!resumed.adopted_epic);

        // Its stored record still carries the legacy leaf opening.
        let proposal = write(&sandbox, "proposal.json", &render_proposal(&record()));
        assert!(
            load_record(&proposal)
                .expect("legacy record reloads")
                .leaves[0]
                .body
                .starts_with(&umbrella_leaf_opening_text("12"))
        );
        let leaves = write(&sandbox, "leaves.json", &resolve_all(&proposal));
        assert_eq!(verify_graph(&proposal, &leaves, None), Ok(()));
    }

    #[test]
    fn a_row_number_matches_only_what_python_rendered() {
        assert_eq!(row_number(Some(&serde_json::json!(34))), "34");
        assert_eq!(row_number(Some(&serde_json::json!("34"))), "34");
        assert_eq!(row_number(Some(&serde_json::json!(true))), "True");
        for falsy in [
            serde_json::json!(0),
            serde_json::json!(false),
            serde_json::json!(null),
            serde_json::json!(""),
            serde_json::json!([34]),
        ] {
            assert_eq!(row_number(Some(&falsy)), "", "value {falsy}");
        }
        assert_eq!(row_number(None), "");
    }
}
