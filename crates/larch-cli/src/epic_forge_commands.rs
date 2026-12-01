//! The `/epic` verbs that run through the forge-neutral epic interface.
//!
//! * `wire` makes every recorded leaf a child of the epic and every recorded
//!   edge a blocking link between leaves, through [`EpicForge`] on GitHub or
//!   GitLab, then proves the whole graph by read-back.
//!
//! On a GitLab `origin`, `/epic` creates a new group epic instead of turning
//! an issue into one, so five more verbs carry that path:
//!
//! * `gitlab-prepare` checks the source issue and the epic group's
//!   capabilities, and publishes a snapshot.
//! * `gitlab-create` creates the epic with the source's body as context,
//!   composes the leaves that name it, puts the proposal record in its
//!   description, and closes the source with a link to the epic.
//! * `gitlab-sync` writes the local record back into the epic's description.
//! * `gitlab-resume` reads a trusted record back from an epic's description
//!   and recovers every in-flight leaf.
//! * `gitlab-finish` wires the graph and proves every leaf's title and body.
//!
//! Every refusal publishes `EPIC_FAILED=true` and one `REASON=` token at exit
//! code 2, as the other `epic` verbs do. Issue text, descriptions, and stored
//! records are untrusted data: they are hashed, compared, and re-rendered,
//! never interpreted.

use crate::{
    epic_commands::{
        RECORD_MODE, StandardRoot, has_required, help_requested, load_record, parse_values,
        persist_record, publish, refuse_with_usage,
    },
    github_repository_resolution::{RemoteRepoResult, repository_ref, resolve_remote_repo},
    github_service::{ServiceFailure, with_github_service},
    gitlab_service::{current_gitlab_origin, with_gitlab_client},
    issue_mutation_support::authorization_request,
    issue_wire_commands::named_block_mutation_request,
};
use larch_adapters::{
    ConfinedPath, GixRepository, PathIntent, atomic_write_utf8,
    forge::GitLabOrigin,
    github::GitHubEpicForge,
    gitlab::{GitLabClient, GitLabEpicForge, GitLabIssueMutationOwner},
    read_utf8,
    runtime::Cancellation,
};
use larch_core::{
    CandidateIssue, DescriptionWriter, EPIC_PROPOSAL_BLOCK_MARKER, EpicSnapshot, ExpectedLeaf,
    LeafState, ProcessCancellation, ProposalRecord, RemoteLeaf, check_shared_description_write,
    compose_gitlab_epic_description, emit_kv,
    epic_forge::{
        EpicChildren, EpicForge, EpicForgeError, EpicForgeErrorKind, ForgeProject, ItemState,
    },
    epic_proposal_block, first_line_opens_leaf,
    forge::{EpicChildRef, EpicRef},
    gitlab::{
        GitLabAccessLevel, GitLabLifecycle, GitLabLifecycleConfig, GitLabNamespacePath,
        GitLabProjectPath, GitLabReference, GitLabState, parse_iid,
    },
    has_implement_epic_marker, has_proposal_token, is_epic_leaf_title, parse_gitlab_proposal,
    prepare_gitlab_proposal, reconcile_in_flight, record_leaf_resolved, redact, render_proposal,
    verify_graph_state, with_epic_proposal_block,
};
use serde_json::{Value, json};
use std::{env, ffi::OsString, future::Future, path::Path, process::ExitCode};

const WIRE_USAGE: &str = "Usage: epic wire --proposal PATH";
const PREPARE_USAGE: &str =
    "Usage: epic gitlab-prepare --issue IID --output PATH [--group GROUP_PATH]";
const CREATE_USAGE: &str = "Usage: epic gitlab-create --snapshot PATH --batch-input PATH [--deps PATH] --output PATH --issue-input-output PATH --deps-output PATH";
const SYNC_USAGE: &str = "Usage: epic gitlab-sync --proposal PATH";
const RESUME_USAGE: &str =
    "Usage: epic gitlab-resume --epic GROUP&IID --output PATH --issue-input-output PATH";
const FINISH_USAGE: &str = "Usage: epic gitlab-finish --proposal PATH";

/// The marker that starts a `/design` plan block, which no source may carry.
const PLAN_BLOCK_TOKEN: &str = "<!-- larch:plan";
/// The snapshot grammar version `gitlab-prepare` writes.
const SNAPSHOT_VERSION: u64 = 1;
/// The most characters GitLab stores in one description.
const GITLAB_DESCRIPTION_LIMIT: usize = 1_048_576;
/// How many newest project issues in-flight recovery reads, as on GitHub.
const RECOVERY_CANDIDATES: usize = 100;

/// A refused step: its stable reason and the forge's own detail, if any.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Refusal {
    reason: &'static str,
    detail: String,
}

impl Refusal {
    const fn new(reason: &'static str) -> Self {
        Self {
            reason,
            detail: String::new(),
        }
    }

    fn with_detail(reason: &'static str, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: detail.into(),
        }
    }

    /// Name a forge failure. The kinds a caller can act on keep their own
    /// reason; every other kind reports the step that failed.
    fn forge(step: &'static str, error: &EpicForgeError) -> Self {
        let reason = match error.kind() {
            EpicForgeErrorKind::PersonalNamespace => "personal-namespace",
            EpicForgeErrorKind::ChildOfAnotherEpic => "child-of-another-epic",
            EpicForgeErrorKind::NestedEpic => "nested-epic",
            _ => step,
        };
        Self::with_detail(reason, error.to_string())
    }

    fn exit(&self, usage: &str) -> ExitCode {
        if !self.detail.is_empty() {
            eprintln!("ERROR={}", self.detail.replace(['\r', '\n'], " "));
        }
        refuse_with_usage(self.reason, usage)
    }
}

impl From<&'static str> for Refusal {
    fn from(reason: &'static str) -> Self {
        Self::new(reason)
    }
}

impl From<larch_core::EpicRefusal> for Refusal {
    fn from(refusal: larch_core::EpicRefusal) -> Self {
        Self::new(refusal.reason())
    }
}

/// The forge references one record names.
#[derive(Clone, Debug, Eq, PartialEq)]
struct RecordRefs {
    project: ForgeProject,
    epic: EpicRef,
}

impl RecordRefs {
    /// Read the epic and project a record names: a `group&iid` epic on
    /// GitLab, an issue number on GitHub.
    fn read(record: &ProposalRecord) -> Result<Self, Refusal> {
        if let Ok(GitLabReference::Epic { group, iid }) = GitLabReference::parse(&record.epic) {
            let project = GitLabProjectPath::parse(&record.repository)
                .map_err(|_| Refusal::new("invalid-proposal-record"))?;
            return Ok(Self {
                project: ForgeProject::GitLab(project),
                epic: EpicRef::GitLab { group, iid },
            });
        }
        let repository = repository_ref(&record.repository)
            .map_err(|()| Refusal::new("invalid-proposal-record"))?;
        let number = record
            .epic
            .parse()
            .map_err(|_| Refusal::new("invalid-epic"))?;
        Ok(Self {
            project: ForgeProject::GitHub(repository.clone()),
            epic: EpicRef::GitHub { repository, number },
        })
    }

    /// The child reference of one resolved leaf.
    fn leaf(&self, leaf: &ExpectedLeaf) -> Result<EpicChildRef, Refusal> {
        let number = parse_iid(&leaf.number).map_err(|_| Refusal::new("incomplete-graph-state"))?;
        Ok(match &self.project {
            ForgeProject::GitHub(repository) => EpicChildRef::GitHub {
                repository: repository.clone(),
                number,
            },
            ForgeProject::GitLab(project) => EpicChildRef::GitLab {
                project: project.clone(),
                iid: number,
            },
        })
    }

    /// The GitLab project and epic group, or a refusal for a GitHub record.
    const fn gitlab(&self) -> Result<(&GitLabProjectPath, &GitLabNamespacePath), Refusal> {
        match (&self.project, &self.epic) {
            (ForgeProject::GitLab(project), EpicRef::GitLab { group, .. }) => Ok((project, group)),
            _ => Err(Refusal::new("not-gitlab-record")),
        }
    }
}

/// Make every recorded leaf a child of the epic and every recorded edge a
/// blocking link, then prove the whole graph by read-back.
///
/// Both changes are idempotent, so a resumed run repeats them safely. The
/// read-back requires the epic's children to be exactly the recorded leaves,
/// no nested epic, and every recorded edge among each leaf's blockers.
async fn wire_epic(
    forge: &dyn EpicForge,
    refs: &RecordRefs,
    record: &ProposalRecord,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), Refusal> {
    let mut leaves = Vec::with_capacity(record.leaves.len());
    for leaf in &record.leaves {
        if leaf.state != LeafState::Resolved {
            return Err(Refusal::new("incomplete-graph-state"));
        }
        leaves.push((leaf.identity.as_str(), refs.leaf(leaf)?));
    }
    let child = |identity: &str| {
        leaves
            .iter()
            .find(|(candidate, _)| *candidate == identity)
            .map(|(_, child)| child)
            .ok_or_else(|| Refusal::new("invalid-proposal-record"))
    };
    if !record.dependency_edges.is_empty() {
        let usable = match forge.capabilities(&refs.project, cancellation).await {
            Ok(capabilities) => capabilities.blocking_links,
            // GitLab 18.1 and 18.2 cannot say, so the links are not proven usable.
            Err(error) if error.kind() == EpicForgeErrorKind::Unavailable => false,
            Err(error) => return Err(Refusal::forge("capability-read-failed", &error)),
        };
        if !usable {
            return Err(Refusal::new("blocking-links-unavailable"));
        }
    }
    for (_, leaf) in &leaves {
        forge
            .add_child(&refs.epic, leaf, cancellation)
            .await
            .map_err(|error| Refusal::forge("graph-mutation-failed", &error))?;
    }
    for edge in &record.dependency_edges {
        forge
            .add_leaf_blocker(child(&edge.blocked)?, child(&edge.blocker)?, cancellation)
            .await
            .map_err(|error| Refusal::forge("graph-mutation-failed", &error))?;
    }
    let children = forge
        .list_children(&refs.epic, cancellation)
        .await
        .map_err(|error| Refusal::forge("graph-read-failed", &error))?;
    prove_graph(&children, &leaves, record)
}

/// Compare the read-back children with the recorded leaves and edges.
fn prove_graph(
    children: &EpicChildren,
    leaves: &[(&str, EpicChildRef)],
    record: &ProposalRecord,
) -> Result<(), Refusal> {
    if !children.nested_epics.is_empty() {
        return Err(Refusal::new("nested-epic"));
    }
    if children
        .leaves
        .iter()
        .any(|found| !leaves.iter().any(|(_, leaf)| *leaf == found.reference))
    {
        return Err(Refusal::new("unexpected-epic-child"));
    }
    let found = |identity: &str| {
        let (_, reference) = leaves
            .iter()
            .find(|(candidate, _)| *candidate == identity)?;
        children
            .leaves
            .iter()
            .find(|leaf| leaf.reference == *reference)
    };
    let proven = record
        .leaves
        .iter()
        .all(|leaf| found(&leaf.identity).is_some())
        && record.dependency_edges.iter().all(|edge| {
            let blocker = leaves
                .iter()
                .find(|(identity, _)| *identity == edge.blocker)
                .map(|(_, reference)| reference);
            found(&edge.blocked).is_some_and(|leaf| {
                leaf.blockers
                    .iter()
                    .any(|linked| Some(&linked.reference) == blocker)
            })
        });
    if proven {
        Ok(())
    } else {
        Err(Refusal::new("incomplete-graph-state"))
    }
}

/// Run the epic graph's wiring through the forge `origin` names.
pub fn wire(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, WIRE_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(arguments, &["--proposal"]) else {
        return refuse_with_usage("usage", WIRE_USAGE);
    };
    if !has_required(&values, &["--proposal"]) {
        return refuse_with_usage("usage", WIRE_USAGE);
    }
    let outcome = load_record(&values["--proposal"])
        .map_err(Refusal::new)
        .and_then(|record| {
            let refs = RecordRefs::read(&record)?;
            match current_gitlab_origin() {
                Some(origin) => {
                    let (project, group) = refs.gitlab()?;
                    if *project != origin.project {
                        return Err(Refusal::new("stale-proposal-record"));
                    }
                    let group = group.clone();
                    on_gitlab(&origin, Some(group), async |host| {
                        wire_epic(host.forge(), &refs, &record, host.cancellation()).await
                    })
                }
                None => wire_github(&refs, &record),
            }
            .map(|()| record)
        });
    match outcome {
        Ok(record) => {
            emit_kv("GRAPH_WIRED", "true");
            emit_kv("LEAF_COUNT", &record.leaves.len().to_string());
            emit_kv("EDGE_COUNT", &record.dependency_edges.len().to_string());
            ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(WIRE_USAGE),
    }
}

/// Wire a GitHub epic through the GitHub epic forge, as the operator.
fn wire_github(refs: &RecordRefs, record: &ProposalRecord) -> Result<(), Refusal> {
    let ForgeProject::GitHub(repository) = &refs.project else {
        return Err(Refusal::new("not-gitlab-origin"));
    };
    let origin = env::current_dir()
        .ok()
        .and_then(|directory| GixRepository::discover(&directory).ok())
        .map(|local| resolve_remote_repo("origin", Some(&local)));
    let Some(RemoteRepoResult::Ok { repo }) = origin else {
        return Err(Refusal::new("invalid-identity"));
    };
    if !repo.eq_ignore_ascii_case(&format!("{}/{}", repository.owner(), repository.name())) {
        return Err(Refusal::new("stale-proposal-record"));
    }
    let outcome = with_github_service(async |service, cancellation| {
        let forge = GitHubEpicForge::new(service, authorization_request("", "", "", true));
        Ok(wire_epic(&forge, refs, record, cancellation).await)
    });
    match outcome {
        Ok(result) => result,
        Err(ServiceFailure::Setup(detail) | ServiceFailure::Operation(detail)) => {
            Err(Refusal::with_detail("forge-unavailable", detail))
        }
    }
}

/// One issue of the `origin` project as `/epic` reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct ProjectIssue {
    iid: u64,
    id: u64,
    title: String,
    body: String,
    open: bool,
    url: String,
}

/// Everything `/epic` needs from GitLab beyond the epic interface.
///
/// The live host reads and writes through the GitLab client and the
/// issue-mutation owner; the scenario tests use an in-memory one.
trait GitLabEpicHost: Sync {
    fn forge(&self) -> &dyn EpicForge;
    fn project(&self) -> &GitLabProjectPath;
    fn cancellation(&self) -> &dyn ProcessCancellation;
    /// Read one issue of the project.
    fn issue(&self, iid: u64) -> impl Future<Output = Result<ProjectIssue, String>> + Send;
    /// Read the project's newest issues, newest first.
    fn newest_issues(&self) -> impl Future<Output = Result<Vec<ProjectIssue>, String>> + Send;
    /// Replace an epic's description, refusing when it is no longer `before`.
    fn replace_description(
        &self,
        epic: &EpicRef,
        before: &str,
        after: &str,
    ) -> impl Future<Output = Result<(), String>> + Send;
    /// Read an epic's description together with its last editor (or, when
    /// unedited, its author) in one answer, and return the description only
    /// when that user may author a trusted proposal record: a member of the
    /// project with the Developer role or higher.
    fn trusted_description(
        &self,
        epic: &EpicRef,
    ) -> impl Future<Output = Result<Option<String>, String>> + Send;
    /// Report whether an issue's lifecycle marks it as owned by a larch run.
    fn issue_managed(&self, iid: u64) -> impl Future<Output = Result<bool, String>> + Send;
    /// Post `note` on an issue of the project and close it.
    fn close_source(&self, iid: u64, note: &str)
    -> impl Future<Output = Result<(), String>> + Send;
}

/// The source of a new GitLab epic, as `gitlab-prepare` checked it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct GitLabSource {
    project: GitLabProjectPath,
    group: Option<GitLabNamespacePath>,
    issue: u64,
    title: String,
    body: String,
    blocking_links: bool,
}

impl GitLabSource {
    fn render(&self) -> String {
        let mut text = json!({
            "version": SNAPSHOT_VERSION,
            "forge": "gitlab",
            "project": self.project.as_str(),
            "group": self.group.as_ref().map_or("", GitLabNamespacePath::as_str),
            "source": self.issue,
            "title": self.title,
            "body": self.body,
            "blocking_links": self.blocking_links,
        })
        .to_string();
        text.push('\n');
        text
    }

    fn parse(text: &str) -> Result<Self, Refusal> {
        let invalid = || Refusal::new("invalid-snapshot");
        let value: Value = serde_json::from_str(text).map_err(|_| invalid())?;
        let field = |key: &str| value.get(key).and_then(Value::as_str).ok_or_else(invalid);
        if value.get("version").and_then(Value::as_u64) != Some(SNAPSHOT_VERSION)
            || field("forge")? != "gitlab"
        {
            return Err(invalid());
        }
        let group = field("group")?;
        let source = Self {
            project: GitLabProjectPath::parse(field("project")?).map_err(|_| invalid())?,
            group: if group.is_empty() {
                None
            } else {
                Some(GitLabNamespacePath::parse(group).map_err(|_| invalid())?)
            },
            issue: value
                .get("source")
                .and_then(Value::as_u64)
                .filter(|iid| *iid > 0)
                .ok_or_else(invalid)?,
            title: field("title")?.to_owned(),
            body: field("body")?.to_owned(),
            blocking_links: value
                .get("blocking_links")
                .and_then(Value::as_bool)
                .ok_or_else(invalid)?,
        };
        if source.title.trim().is_empty() {
            return Err(invalid());
        }
        Ok(source)
    }

    /// The snapshot the leaf composer reads, for the epic `epic`.
    ///
    /// The record's common context stays empty: on GitLab the context is the
    /// epic's description itself, so the record does not repeat it.
    fn snapshot(&self, epic: &str) -> EpicSnapshot {
        EpicSnapshot {
            repository: self.project.as_str().to_owned(),
            number: epic.to_owned(),
            title: self.title.clone(),
            body: String::new(),
            state: String::from("OPEN"),
            updated_at: String::new(),
            adopted_epic: false,
        }
    }
}

/// Check one source issue and the epic group's capabilities.
async fn prepare_source(
    host: &impl GitLabEpicHost,
    issue: u64,
    group: Option<GitLabNamespacePath>,
) -> Result<GitLabSource, Refusal> {
    let source = host
        .issue(issue)
        .await
        .map_err(|detail| Refusal::with_detail("read-failed", detail))?;
    if !source.open {
        return Err(Refusal::new("closed-input"));
    }
    if host
        .issue_managed(issue)
        .await
        .map_err(|detail| Refusal::with_detail("read-failed", detail))?
    {
        return Err(Refusal::new("incompatible-input"));
    }
    let title = source.title.trim();
    if title.is_empty()
        || has_proposal_token(&source.body)
        || source.body.contains(PLAN_BLOCK_TOKEN)
        || has_implement_epic_marker(&source.body)
    {
        return Err(Refusal::new("incompatible-input"));
    }
    let project = ForgeProject::GitLab(host.project().clone());
    let blocking_links = match host
        .forge()
        .capabilities(&project, host.cancellation())
        .await
    {
        Ok(capabilities) if !capabilities.epics => return Err(Refusal::new("epics-unavailable")),
        Ok(capabilities) => capabilities.blocking_links,
        // GitLab 18.1 and 18.2 cannot say. Creation proves epics; links stay unproven.
        Err(error) if error.kind() == EpicForgeErrorKind::Unavailable => false,
        Err(error) => return Err(Refusal::forge("capability-read-failed", &error)),
    };
    Ok(GitLabSource {
        project: host.project().clone(),
        group,
        issue,
        title: title.to_owned(),
        body: source.body,
        blocking_links,
    })
}

/// What `gitlab-create` made.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Created {
    epic: EpicRef,
    leaves: usize,
}

/// Create the epic, persist its record locally and in its description, and
/// close the source.
///
/// The batch is composed once before anything is created, so a batch that
/// cannot become leaves never makes an epic. `persist` publishes the local
/// record and the `/issue` inputs before the epic's description is written.
/// Creating an epic is not idempotent, so `EPIC_REF` is published as soon as
/// the epic exists and every later failure leaves a record to resume from.
async fn create_epic(
    host: &impl GitLabEpicHost,
    source: &GitLabSource,
    (batch, deps): (&str, &str),
    mark: impl FnOnce() -> Result<(), &'static str> + Send,
    persist: impl FnOnce(&ProposalRecord, &str) -> Result<(), &'static str> + Send,
) -> Result<Created, Refusal> {
    let current = host
        .issue(source.issue)
        .await
        .map_err(|detail| Refusal::with_detail("read-failed", detail))?;
    if !current.open || current.title.trim() != source.title || current.body != source.body {
        return Err(Refusal::new("stale-snapshot"));
    }
    // Every later description write redacts sensitive paths as well as
    // secrets, so the context is published already redacted, and a record
    // that redaction would change is refused before anything exists.
    let source = &GitLabSource {
        body: redact(&source.body).text().to_owned(),
        ..source.clone()
    };
    let (draft, _) = prepare_gitlab_proposal(&source.snapshot("group&1"), batch, deps)?;
    if !draft.dependency_edges.is_empty() && !source.blocking_links {
        return Err(Refusal::new("blocking-links-unavailable"));
    }
    let description = compose_gitlab_epic_description(&source.body)?;
    let preview = with_epic_proposal_block(&description, &render_proposal(&draft))?;
    if preview.chars().count() > GITLAB_DESCRIPTION_LIMIT || redact(&preview).text() != preview {
        return Err(Refusal::new("record-not-publishable"));
    }
    mark()?;
    let project = ForgeProject::GitLab(source.project.clone());
    let created = host
        .forge()
        .create_epic(&project, &source.title, &description, host.cancellation())
        .await
        .map_err(|error| {
            let step = if error.kind() == EpicForgeErrorKind::Unavailable {
                "epics-unavailable"
            } else {
                "epic-create-failed"
            };
            Refusal::forge(step, &error)
        })?;
    let epic = created.reference;
    emit_kv("EPIC_REF", &epic.to_string());
    let (record, issue_input) =
        prepare_gitlab_proposal(&source.snapshot(&epic.to_string()), batch, deps)?;
    // Both copies are attempted, so either one is left to continue from.
    let synced = sync_record(host, &epic, &record).await;
    persist(&record, &issue_input)?;
    synced?;
    let note =
        format!("This issue became the epic {epic}. Its leaves and their progress live there now.");
    host.close_source(source.issue, &note)
        .await
        .map_err(|detail| Refusal::with_detail("source-close-failed", detail))?;
    Ok(Created {
        epic,
        leaves: record.leaves.len(),
    })
}

/// Write `record` into the epic's proposal block, keeping every other block,
/// and prove by read-back that the block holds exactly the record.
async fn sync_record(
    host: &impl GitLabEpicHost,
    epic: &EpicRef,
    record: &ProposalRecord,
) -> Result<(), Refusal> {
    let read = async || {
        host.forge()
            .read_epic(epic, host.cancellation())
            .await
            .map(|epic| epic.body)
            .map_err(|error| Refusal::forge("read-failed", &error))
    };
    let text = render_proposal(record);
    let before = read().await?;
    let after = with_epic_proposal_block(&before, &text)?;
    if after != before {
        host.replace_description(epic, &before, &after)
            .await
            .map_err(|detail| Refusal::with_detail("record-sync-failed", detail))?;
    }
    let published = read().await?;
    check_shared_description_write(&before, &published, DescriptionWriter::Epic)?;
    if epic_proposal_block(&published)?.as_deref() == Some(text.as_str()) {
        Ok(())
    } else {
        Err(Refusal::new("record-sync-failed"))
    }
}

/// Read a trusted record back from an epic and recover its in-flight leaves.
async fn resume_epic(
    host: &impl GitLabEpicHost,
    epic: &EpicRef,
) -> Result<ProposalRecord, Refusal> {
    let current = host
        .forge()
        .read_epic(epic, host.cancellation())
        .await
        .map_err(|error| match error.kind() {
            EpicForgeErrorKind::NotAnEpic => Refusal::new("incompatible-epic"),
            _ => Refusal::forge("read-failed", &error),
        })?;
    if current.state != ItemState::Open {
        return Err(Refusal::new("closed-input"));
    }
    let description = host
        .trusted_description(epic)
        .await
        .map_err(|detail| Refusal::with_detail("read-failed", detail))?
        .ok_or(Refusal::new("untrusted-proposal-record"))?;
    let text = epic_proposal_block(&description)?
        .filter(|text| !text.trim().is_empty())
        .ok_or(Refusal::new("incompatible-epic"))?;
    let mut record = parse_gitlab_proposal(&text)?;
    let reference = epic.to_string();
    if record.epic != reference
        || record.repository != host.project().as_str()
        || record.leaves.iter().any(|leaf| {
            !is_epic_leaf_title(&leaf.title, &reference)
                || !first_line_opens_leaf(&leaf.body, &reference)
        })
    {
        return Err(Refusal::new("incompatible-epic"));
    }
    if record
        .leaves
        .iter()
        .any(|leaf| leaf.state == LeafState::InFlight)
    {
        let candidates: Vec<CandidateIssue> = host
            .newest_issues()
            .await
            .map_err(|detail| Refusal::with_detail("read-failed", detail))?
            .into_iter()
            .take(RECOVERY_CANDIDATES)
            .map(|issue| CandidateIssue {
                number: Some(issue.iid),
                url: issue.url,
                title: issue.title,
                body: issue.body,
                issue_id: issue.id.to_string(),
            })
            .collect();
        let in_flight: Vec<String> = record
            .leaves
            .iter()
            .filter(|leaf| leaf.state == LeafState::InFlight)
            .map(|leaf| leaf.identity.clone())
            .collect();
        for identity in in_flight {
            let resolved = reconcile_in_flight(&record, &identity, &candidates)?;
            record = record_leaf_resolved(&record, &resolved)?;
        }
    }
    Ok(record)
}

/// Render the `/issue` batch for every leaf still to be filed.
fn pending_batch(record: &ProposalRecord) -> String {
    let prefix = format!("[LEAF OF {}] ", record.epic);
    let items: Vec<String> = record
        .leaves
        .iter()
        .filter(|leaf| leaf.state != LeafState::Resolved)
        .map(|leaf| {
            let title = leaf.title.strip_prefix(&prefix).unwrap_or(&leaf.title);
            format!("### {title}\n\n{}", leaf.body)
        })
        .collect();
    if items.is_empty() {
        String::new()
    } else {
        format!("{}\n", items.join("\n"))
    }
}

/// Prove every leaf's title and body, then wire the graph and sync the record.
///
/// The leaves are proven before anything is linked, so a record that names an
/// unrelated issue as a resolved leaf changes nothing.
async fn finish_epic(host: &impl GitLabEpicHost, record: &ProposalRecord) -> Result<(), Refusal> {
    let refs = RecordRefs::read(record)?;
    let (project, _) = refs.gitlab()?;
    if project != host.project() {
        return Err(Refusal::new("stale-proposal-record"));
    }
    let mut rows = Vec::with_capacity(record.leaves.len());
    for leaf in &record.leaves {
        let iid = parse_iid(&leaf.number).map_err(|_| Refusal::new("incomplete-graph-state"))?;
        let issue = host
            .issue(iid)
            .await
            .map_err(|detail| Refusal::with_detail("read-failed", detail))?;
        rows.push(RemoteLeaf {
            number: issue.iid.to_string(),
            title: issue.title,
            body: issue.body,
        });
    }
    verify_graph_state(record, &rows)?;
    wire_epic(host.forge(), &refs, record, host.cancellation()).await?;
    sync_record(host, &refs.epic, record).await
}

/// The live GitLab host for one `origin`.
struct LiveGitLabHost<'a> {
    client: &'a GitLabClient,
    owner: GitLabIssueMutationOwner<'a>,
    forge: GitLabEpicForge<'a>,
    project: &'a GitLabProjectPath,
    cancellation: &'a Cancellation,
}

impl LiveGitLabHost<'_> {
    fn project_issue(issue: larch_core::gitlab::GitLabIssue) -> ProjectIssue {
        ProjectIssue {
            iid: issue.iid,
            id: issue.id,
            title: issue.title,
            body: issue.description.unwrap_or_default(),
            open: issue.state != GitLabState::Closed,
            url: issue.web_url,
        }
    }
}

impl GitLabEpicHost for LiveGitLabHost<'_> {
    fn forge(&self) -> &dyn EpicForge {
        &self.forge
    }

    fn project(&self) -> &GitLabProjectPath {
        self.project
    }

    fn cancellation(&self) -> &dyn ProcessCancellation {
        self.cancellation
    }

    async fn issue(&self, iid: u64) -> Result<ProjectIssue, String> {
        self.client
            .issue(self.project, iid, self.cancellation)
            .await
            .map(Self::project_issue)
            .map_err(|error| error.to_string())
    }

    async fn newest_issues(&self) -> Result<Vec<ProjectIssue>, String> {
        Ok(self
            .client
            .newest_issues(self.project, RECOVERY_CANDIDATES, self.cancellation)
            .await
            .map_err(|error| error.to_string())?
            .issues
            .into_iter()
            .map(Self::project_issue)
            .collect())
    }

    async fn replace_description(
        &self,
        epic: &EpicRef,
        before: &str,
        after: &str,
    ) -> Result<(), String> {
        let EpicRef::GitLab { group, iid } = epic else {
            return Err(String::from("not a GitLab epic"));
        };
        let snapshot = self
            .owner
            .read_snapshot(group, *iid, self.cancellation)
            .await
            .map_err(|error| error.to_string())?;
        if snapshot.body != before {
            return Err(String::from("stale-epic-description"));
        }
        let request = named_block_mutation_request(
            group,
            *iid,
            &snapshot,
            EPIC_PROPOSAL_BLOCK_MARKER,
            after.to_owned(),
        );
        self.owner
            .apply(
                self.cancellation,
                &authorization_request("", "", "", true),
                &request,
            )
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    async fn trusted_description(&self, epic: &EpicRef) -> Result<Option<String>, String> {
        let EpicRef::GitLab { group, iid } = epic else {
            return Err(String::from("not a GitLab epic"));
        };
        let (description, editor) = self
            .client
            .work_item_editor(group, *iid, self.cancellation)
            .await
            .map_err(|error| error.to_string())?;
        let trusted = self
            .client
            .member(self.project, editor, self.cancellation)
            .await
            .map_err(|error| error.to_string())?
            .is_some_and(|member| member.access_level.0 >= GitLabAccessLevel::DEVELOPER.0);
        Ok(trusted.then_some(description))
    }

    async fn issue_managed(&self, iid: u64) -> Result<bool, String> {
        self.owner
            .read_lifecycle(self.project.as_namespace(), iid, self.cancellation)
            .await
            .map(GitLabLifecycle::is_managed)
            .map_err(|error| error.to_string())
    }

    async fn close_source(&self, iid: u64, note: &str) -> Result<(), String> {
        self.owner
            .close_with_note(
                self.cancellation,
                &authorization_request("", "", "", true),
                self.project,
                iid,
                note,
            )
            .await
            .map_err(|error| error.reason().to_owned())
    }
}

/// Run one step on the live GitLab host for `origin`, with epics in `group`
/// when it is named and in the project's own group otherwise.
fn on_gitlab<T>(
    origin: &GitLabOrigin,
    group: Option<GitLabNamespacePath>,
    step: impl AsyncFnOnce(&LiveGitLabHost<'_>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let lifecycle = GitLabLifecycleConfig::from_lookup(|name| env::var(name).ok())
        .map_err(|error| Refusal::with_detail("forge-unavailable", error.to_string()))?;
    let outcome = with_gitlab_client(origin, async |client, cancellation| {
        let forge = GitLabEpicForge::new(client);
        let host = LiveGitLabHost {
            client,
            owner: GitLabIssueMutationOwner::new(client, lifecycle),
            forge: match group {
                Some(group) => forge.in_group(group),
                None => forge,
            },
            project: &origin.project,
            cancellation,
        };
        Ok(step(&host).await)
    });
    match outcome {
        Ok(result) => result,
        Err(ServiceFailure::Setup(detail) | ServiceFailure::Operation(detail)) => {
            Err(Refusal::with_detail("forge-unavailable", detail))
        }
    }
}

/// The GitLab `origin`, or the refusal every GitLab-only verb gives without one.
fn gitlab_origin() -> Result<GitLabOrigin, Refusal> {
    current_gitlab_origin().ok_or(Refusal::new("not-gitlab-origin"))
}

/// Read a GitLab record and check that it names the `origin` project.
fn gitlab_record(
    path: &str,
    origin: &GitLabOrigin,
) -> Result<(ProposalRecord, RecordRefs), Refusal> {
    let record = load_record(path)?;
    let refs = RecordRefs::read(&record)?;
    if *refs.gitlab()?.0 != origin.project {
        return Err(Refusal::new("stale-proposal-record"));
    }
    Ok((record, refs))
}

/// Check one GitLab source issue and publish its snapshot.
pub fn gitlab_prepare(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, PREPARE_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(arguments, &["--issue", "--output", "--group"]) else {
        return refuse_with_usage("usage", PREPARE_USAGE);
    };
    if !has_required(&values, &["--issue", "--output"]) {
        return refuse_with_usage("usage", PREPARE_USAGE);
    }
    let outcome = (|| {
        let issue = parse_iid(&values["--issue"]).map_err(|_| Refusal::new("invalid-identity"))?;
        let group = values
            .get("--group")
            .map(|group| GitLabNamespacePath::parse(group))
            .transpose()
            .map_err(|_| Refusal::new("invalid-group"))?;
        let origin = gitlab_origin()?;
        let source = on_gitlab(&origin, group.clone(), async |host| {
            prepare_source(host, issue, group).await
        })?;
        publish(&values["--output"], &source.render(), "snapshot-failed")?;
        Ok::<_, Refusal>(source)
    })();
    match outcome {
        Ok(source) => {
            emit_kv("EPIC_READY", "true");
            emit_kv("BLOCKING_LINKS", bool_text(source.blocking_links));
            ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(PREPARE_USAGE),
    }
}

/// Create the GitLab epic from a prepared source and one approved batch.
pub fn gitlab_create(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, CREATE_USAGE) {
        return exit_code;
    }
    let required = [
        "--snapshot",
        "--batch-input",
        "--output",
        "--issue-input-output",
        "--deps-output",
    ];
    let mut permitted = required.to_vec();
    permitted.push("--deps");
    let Some(values) = parse_values(arguments, &permitted) else {
        return refuse_with_usage("usage", CREATE_USAGE);
    };
    if !has_required(&values, &required) {
        return refuse_with_usage("usage", CREATE_USAGE);
    }
    match create_with_paths(&values) {
        Ok(created) => {
            emit_kv("EPIC_CREATED", "true");
            emit_kv("PROPOSAL_PERSISTED", "true");
            emit_kv("LEAF_COUNT", &created.leaves.to_string());
            emit_kv("SOURCE_CLOSED", "true");
            ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(CREATE_USAGE),
    }
}

/// Confine every path below the snapshot's directory, then create the epic.
fn create_with_paths(
    values: &std::collections::BTreeMap<String, String>,
) -> Result<Created, Refusal> {
    let root = StandardRoot::from_snapshot(&values["--snapshot"])?;
    let snapshot = root.confine(&values["--snapshot"], PathIntent::Read)?;
    let batch = root.confine(&values["--batch-input"], PathIntent::Read)?;
    let deps = values
        .get("--deps")
        .map(|path| root.confine(path, PathIntent::Read))
        .transpose()?;
    let outputs = [
        root.confine(&values["--output"], PathIntent::Write)?,
        root.confine(&values["--issue-input-output"], PathIntent::Write)?,
        root.confine(&values["--deps-output"], PathIntent::Write)?,
    ];
    // Written just before the epic is created, so no later run in this
    // scratch directory can create a second epic for the same source.
    let attempt = root.confine(
        &format!("{}.creating", values["--output"]),
        PathIntent::Write,
    )?;
    let mut paths: Vec<&Path> = vec![snapshot.path(), batch.path()];
    paths.extend(deps.iter().map(ConfinedPath::path));
    for output in &outputs {
        if paths.contains(&output.path()) {
            return Err(Refusal::new("invalid-standard-path"));
        }
        paths.push(output.path());
    }
    if outputs[0].path().exists() {
        return Err(Refusal::new("proposal-exists"));
    }
    if attempt.path().exists() {
        return Err(Refusal::new("create-attempted"));
    }
    let source =
        GitLabSource::parse(&read_utf8(&snapshot).map_err(|_| Refusal::new("invalid-snapshot"))?)?;
    let batch_text = read_utf8(&batch).map_err(|_| Refusal::new("invalid-prepared-partition"))?;
    let deps_text = deps.as_ref().map_or_else(
        || Ok(String::new()),
        |path| read_utf8(path).map_err(|_| Refusal::new("invalid-prepared-partition")),
    )?;
    let origin = gitlab_origin()?;
    if source.project != origin.project {
        return Err(Refusal::new("stale-snapshot"));
    }
    let [proposal, issue_input, deps_output] = &outputs;
    on_gitlab(&origin, source.group.clone(), async |host| {
        create_epic(
            host,
            &source,
            (&batch_text, &deps_text),
            || atomic_write_utf8(&attempt, "", RECORD_MODE).map_err(|_| "proposal-write-failed"),
            |record, input| {
                // The record is the resume point, so it is published last.
                for (path, text) in [
                    (issue_input, input.to_owned()),
                    (deps_output, deps_text.clone()),
                    (proposal, render_proposal(record)),
                ] {
                    atomic_write_utf8(path, &text, RECORD_MODE)
                        .map_err(|_| "proposal-write-failed")?;
                }
                Ok(())
            },
        )
        .await
    })
}

/// Write the local record back into the GitLab epic's description.
pub fn gitlab_sync(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, SYNC_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(arguments, &["--proposal"]) else {
        return refuse_with_usage("usage", SYNC_USAGE);
    };
    if !has_required(&values, &["--proposal"]) {
        return refuse_with_usage("usage", SYNC_USAGE);
    }
    let outcome = gitlab_origin().and_then(|origin| {
        let (record, refs) = gitlab_record(&values["--proposal"], &origin)?;
        let group = refs.gitlab()?.1.clone();
        on_gitlab(&origin, Some(group), async |host| {
            sync_record(host, &refs.epic, &record).await
        })
    });
    match outcome {
        Ok(()) => {
            emit_kv("RECORD_SYNCED", "true");
            ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(SYNC_USAGE),
    }
}

/// Resume a GitLab epic from the trusted record in its description.
pub fn gitlab_resume(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, RESUME_USAGE) {
        return exit_code;
    }
    let required = ["--epic", "--output", "--issue-input-output"];
    let Some(values) = parse_values(arguments, &required) else {
        return refuse_with_usage("usage", RESUME_USAGE);
    };
    if !has_required(&values, &required) {
        return refuse_with_usage("usage", RESUME_USAGE);
    }
    let outcome = (|| {
        let Ok(GitLabReference::Epic { group, iid }) = GitLabReference::parse(&values["--epic"])
        else {
            return Err(Refusal::new("invalid-epic"));
        };
        let epic = EpicRef::GitLab {
            group: group.clone(),
            iid,
        };
        let origin = gitlab_origin()?;
        let record = on_gitlab(&origin, Some(group), async |host| {
            resume_epic(host, &epic).await
        })?;
        publish(
            &values["--issue-input-output"],
            &pending_batch(&record),
            "proposal-write-failed",
        )?;
        persist_record(&values["--output"], &record)?;
        Ok::<_, Refusal>((epic, record))
    })();
    match outcome {
        Ok((epic, record)) => {
            let pending = record
                .leaves
                .iter()
                .filter(|leaf| leaf.state != LeafState::Resolved)
                .count();
            emit_kv("EPIC_RESUMED", "true");
            emit_kv("EPIC_REF", &epic.to_string());
            emit_kv("PENDING_COUNT", &pending.to_string());
            emit_kv(
                "RESOLVED_COUNT",
                &(record.leaves.len() - pending).to_string(),
            );
            ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(RESUME_USAGE),
    }
}

/// Wire and prove a GitLab epic's whole graph, then sync its record.
pub fn gitlab_finish(arguments: &[OsString]) -> ExitCode {
    if let Some(exit_code) = help_requested(arguments, FINISH_USAGE) {
        return exit_code;
    }
    let Some(values) = parse_values(arguments, &["--proposal"]) else {
        return refuse_with_usage("usage", FINISH_USAGE);
    };
    if !has_required(&values, &["--proposal"]) {
        return refuse_with_usage("usage", FINISH_USAGE);
    }
    let outcome = gitlab_origin().and_then(|origin| {
        let (record, refs) = gitlab_record(&values["--proposal"], &origin)?;
        let group = refs.gitlab()?.1.clone();
        on_gitlab(&origin, Some(group), async |host| {
            finish_epic(host, &record).await
        })?;
        Ok(refs.epic)
    });
    match outcome {
        Ok(epic) => {
            emit_kv("GRAPH_VERIFIED", "true");
            emit_kv("EPIC_REF", &epic.to_string());
            ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(FINISH_USAGE),
    }
}

const fn bool_text(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

#[cfg(test)]
mod forge_scenarios;
#[cfg(test)]
mod tests;
