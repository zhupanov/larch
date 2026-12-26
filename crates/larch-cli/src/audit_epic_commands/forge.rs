//! `/audit-epic` through the forge-neutral epic interface.
//!
//! On a GitLab `origin` the audit snapshots through its own verb,
//! `gitlab-snapshot`, which reads a group epic and its direct children, in any
//! project of the group. `persist-proposal` and `apply` select GitLab from the
//! `origin` remote and run their remote work on [`on_gitlab`]'s host: apply files every new leaf in the `origin` project with
//! the authenticated user assigned, makes it a child of the epic, applies the
//! batch's blocking links, and proves the whole graph by read-back.
//!
//! The engine below runs on any [`EpicForge`] through an [`AuditForgeHost`],
//! so the same scenarios run on GitHub's and GitLab's in-memory forges, and
//! the live GitHub `persist-proposal` and `apply` run through it too. On
//! GitLab an issue's `number` is its global id, because iids repeat across a
//! group's projects, and its `reference` names it. Issue text, ledger and
//! proposal JSON, and forge answers are untrusted data: they are hashed,
//! compared, and re-rendered, never interpreted.

use super::{
    SnapshotOutput, fingerprints, is_legacy_managed_epic, number_graph_has_cycle,
    operator_authorization, proposal_violation_diagnostic, verify_expected_fingerprints,
    verify_snapshot_source_content, verify_snapshot_sources_fresh,
};
use crate::{
    github_service::ServiceFailure,
    gitlab_service::{current_gitlab_origin, with_gitlab_client},
    issue_mutation_support::{CreateRollback, create_gitlab_with_rollback},
};
use clap::Args;
use larch_adapters::{
    forge::GitLabOrigin,
    gitlab::{GitLabClient, GitLabEpicForge, GitLabIssueCreateRequest, GitLabIssueMutationOwner},
    runtime::Cancellation,
};
use larch_core::{
    AuditDependency, AuditDependencyNode, AuditGraphState, AuditIssue, AuditLeaf, AuditLeafState,
    AuditLedger, AuditProposal, AuditSnapshot, AuditSource, DONE_PREFIX, IMPLEMENTING_PREFIX,
    MAX_AUDIT_SOURCES, ProcessCancellation, audit_epic_label, audit_leaf_prefix,
    audit_leaf_requiring_redaction, audit_proposal_existing_numbers,
    epic_forge::{EpicChildren, EpicForge, EpicForgeErrorKind, ForgeProject},
    first_line_opens_leaf,
    forge::{EpicChildRef, EpicRef},
    gitlab::{
        GitLabIssue, GitLabLifecycleConfig, GitLabProject, GitLabReference, GitLabState,
        GitLabWorkItemState, GitLabWorkItemType, escape_quick_actions,
    },
    has_proposal_marker, is_protected_dependency_target, mark_audit_graph_in_flight,
    mark_audit_leaf_in_flight, mark_audit_proposal_complete, record_audit_leaf_resolved_at,
    render_audit_snapshot, replace_audit_issue_fingerprints, reset_audit_leaf_pending,
    validate_audit_proposal_binding,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::PathBuf,
};

/// How many newest `origin` issues deduplication and recovery read, as on GitHub.
const DEDUP_CANDIDATES: usize = 100;

/// The refusal for a leaf-to-leaf edge whose dependent is protected.
pub(super) const PROTECTED_TARGET: &str =
    "dependency mutation refused: protected dependency target";

#[derive(Args)]
pub struct GitlabSnapshotArguments {
    /// The GitLab epic, `group&iid`.
    #[arg(long)]
    epic: String,
    #[arg(long)]
    repo_root: PathBuf,
    #[arg(long)]
    output_root: PathBuf,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    worktree: PathBuf,
}

/// Why filing one leaf failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FilingFailure {
    /// Nothing was sent: the authenticated user could not be read.
    NotStarted(String),
    /// The create may have happened but could not be proven.
    Unproven(String),
}

/// An issue read just before a dependency mutation on it.
pub(super) struct DependencyTarget {
    pub issue: AuditIssue,
    pub labels: Vec<String>,
    /// A larch run owns the item through a lifecycle the forge records
    /// outside its title: a GitLab work-item status or lifecycle label.
    pub managed: bool,
}

/// Classify a failed create: nothing was sent when only the authenticated
/// user could not be read and no orphan was left; anything else is unproven.
pub(super) fn filing_failure((failure, rollback): CreateRollback) -> FilingFailure {
    let detail = format!("{}: {}", failure.error.reason(), failure.detail);
    if failure.error.reason() == "assignee-read-failed"
        && failure.orphan.is_none()
        && rollback.is_none()
    {
        FilingFailure::NotStarted(detail)
    } else {
        FilingFailure::Unproven(detail)
    }
}

/// Everything the audit needs from one forge beyond the epic interface.
///
/// The live hosts read and file through each forge's client and
/// issue-mutation owner; the scenario tests use in-memory hosts on both forges.
pub(super) trait AuditForgeHost: Sync {
    fn forge(&self) -> &dyn EpicForge;
    /// The `origin` project, where corrective leaves are filed.
    fn project(&self) -> &ForgeProject;
    fn cancellation(&self) -> &dyn ProcessCancellation;
    /// Read the project's default branch.
    fn default_branch(&self) -> impl Future<Output = Result<String, String>> + Send;
    /// Collect the audit snapshot of `epic` the way the `snapshot` verb did,
    /// so persist and apply can prove it unchanged before a public mutation.
    fn snapshot(
        &self,
        epic: &EpicRef,
        default_branch: &str,
        audited_sha: &str,
    ) -> impl Future<Output = Result<AuditSnapshot, String>> + Send;
    /// Read the epic as an audit source.
    fn epic(&self, epic: &EpicRef) -> impl Future<Output = Result<AuditIssue, String>> + Send;
    /// Read the issues that keep `epic` from closing, as forge references,
    /// or `None` where the hierarchy itself gates the close. On GitHub every
    /// child blocks its epic; GitLab's close guard refuses while a child is open.
    fn epic_blockers(
        &self,
        epic: &EpicRef,
    ) -> impl Future<Output = Result<Option<BTreeSet<String>>, String>> + Send;
    /// Read one issue in any project of the epic's group.
    fn issue(&self, item: &EpicChildRef)
    -> impl Future<Output = Result<AuditIssue, String>> + Send;
    /// Read one issue, its labels, and its lifecycle before a dependency
    /// mutation on it.
    fn dependency_target(
        &self,
        item: &EpicChildRef,
    ) -> impl Future<Output = Result<DependencyTarget, String>> + Send;
    /// Read the open issues among the project's newest, at most 100.
    fn newest_open_issues(&self) -> impl Future<Output = Result<Vec<AuditIssue>, String>> + Send;
    /// File one issue in the project with the authenticated user assigned,
    /// proven by read-back, and return it as the forge now stores it.
    fn file_leaf(
        &self,
        title: &str,
        body: &str,
    ) -> impl Future<Output = Result<AuditIssue, FilingFailure>> + Send;
}

/// Why a corrective batch cannot be published.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Unpublishable {
    /// A leaf's text carries a live secret, so the gap is security-sensitive
    /// and stays private. Holds the one-based leaf index.
    SecuritySensitive(usize),
    /// Any other rule the batch breaks.
    Refused(String),
}

/// Check that every leaf can be filed exactly as proposed.
///
/// A leaf whose text outbound redaction would change is a security-sensitive
/// gap and is never filed. On GitLab a description line GitLab would run as a
/// quick action would be escaped and stored differently, so it is refused for
/// a redraft. The epic interface links leaves only, so an edge to or from the
/// epic is refused too, except `epic <- direct leaf`, which the child
/// relation already owns, and so is an edge to or from any other issue that
/// is neither a historical nor a new leaf, such as a GitHub control epic.
pub(super) fn check_publishable(proposal: &AuditProposal) -> Result<(), Unpublishable> {
    if let Some((index, _)) = audit_leaf_requiring_redaction(proposal) {
        return Err(Unpublishable::SecuritySensitive(index));
    }
    if let Some(index) = proposal.leaves.iter().position(|leaf| {
        !proposal.epic_reference.is_empty() && escape_quick_actions(&leaf.body) != leaf.body
    }) {
        return Err(Unpublishable::Refused(format!(
            "proposal-violation constraint=leaf-quick-action leaf={}",
            index + 1
        )));
    }
    let epic = AuditDependencyNode::Existing {
        number: proposal.epic,
    };
    if let Some(index) = proposal
        .dependencies
        .iter()
        .chain(&proposal.remove_dependencies)
        .position(|edge| {
            (edge.dependent == epic || edge.prerequisite == epic)
                && !is_epic_child_edge(proposal, edge)
        })
    {
        return Err(Unpublishable::Refused(format!(
            "proposal-violation constraint=epic-dependency dependency={}",
            index + 1
        )));
    }
    let leaf = |node: &AuditDependencyNode| match node {
        AuditDependencyNode::Existing { number } => {
            proposal.historical_leaf_numbers.contains(number)
        }
        AuditDependencyNode::New { .. } => true,
    };
    if let Some(index) = proposal
        .dependencies
        .iter()
        .chain(&proposal.remove_dependencies)
        .position(|edge| {
            !is_epic_child_edge(proposal, edge)
                && (!leaf(&edge.dependent) || !leaf(&edge.prerequisite))
        })
    {
        return Err(Unpublishable::Refused(format!(
            "proposal-violation constraint=non-leaf-dependency dependency={}",
            index + 1
        )));
    }
    Ok(())
}

/// Report whether `edge` is `epic <- direct leaf`, which the child relation
/// already owns, so the dependency phase skips it.
fn is_epic_child_edge(proposal: &AuditProposal, edge: &AuditDependency) -> bool {
    if !proposal.dependencies.contains(edge) {
        return false;
    }
    match (&edge.dependent, &edge.prerequisite) {
        (AuditDependencyNode::Existing { number }, prerequisite) if *number == proposal.epic => {
            match prerequisite {
                AuditDependencyNode::Existing { number } => {
                    proposal.historical_leaf_numbers.contains(number)
                }
                AuditDependencyNode::New { identity } => proposal
                    .leaves
                    .iter()
                    .any(|leaf| leaf.identity == *identity),
            }
        }
        _ => false,
    }
}

/// The epic reference a snapshot or proposal names in `project`.
fn epic_ref(project: &ForgeProject, number: u64, reference: &str) -> Result<EpicRef, String> {
    match project {
        ForgeProject::GitHub(repository) if reference.is_empty() => Ok(EpicRef::GitHub {
            repository: repository.clone(),
            number,
        }),
        ForgeProject::GitLab(_) => match GitLabReference::parse(reference) {
            Ok(GitLabReference::Epic { group, iid }) => Ok(EpicRef::GitLab { group, iid }),
            _ => Err("audit epic has no usable GitLab reference".to_owned()),
        },
        ForgeProject::GitHub(_) => Err("audit epic names a GitLab reference on GitHub".to_owned()),
    }
}

/// The child reference of one audited issue in `project`.
fn child_ref(project: &ForgeProject, number: u64, reference: &str) -> Result<EpicChildRef, String> {
    match project {
        ForgeProject::GitHub(repository) if reference.is_empty() => Ok(EpicChildRef::GitHub {
            repository: repository.clone(),
            number,
        }),
        ForgeProject::GitLab(_) => match GitLabReference::parse(reference) {
            Ok(GitLabReference::Issue { project, iid }) => {
                Ok(EpicChildRef::GitLab { project, iid })
            }
            _ => Err("audit issue has no usable GitLab reference".to_owned()),
        },
        ForgeProject::GitHub(_) => Err("audit issue names a GitLab reference on GitHub".to_owned()),
    }
}

/// The forge identity of the epic and of every issue a proposal may touch.
struct ItemRefs {
    epic: EpicRef,
    epic_number: u64,
    items: BTreeMap<u64, EpicChildRef>,
}

impl ItemRefs {
    fn new(
        project: &ForgeProject,
        snapshot: &AuditSnapshot,
        proposal: &AuditProposal,
    ) -> Result<Self, String> {
        let mut items = BTreeMap::new();
        for source in &snapshot.sources {
            if source.issue.number != snapshot.epic.number {
                let reference = child_ref(project, source.issue.number, &source.issue.reference)?;
                let _ = items.insert(source.issue.number, reference);
            }
        }
        for leaf in &proposal.leaves {
            if leaf.state == AuditLeafState::Resolved {
                let reference = child_ref(project, leaf.number, &leaf.reference)?;
                let _ = items.insert(leaf.number, reference);
            }
        }
        Ok(Self {
            epic: epic_ref(project, snapshot.epic.number, &snapshot.epic.reference)?,
            epic_number: snapshot.epic.number,
            items,
        })
    }

    fn item(&self, number: u64) -> Result<&EpicChildRef, String> {
        self.items
            .get(&number)
            .ok_or_else(|| "an audit-bound issue has no forge identity".to_owned())
    }

    fn node(
        &self,
        proposal: &AuditProposal,
        node: &AuditDependencyNode,
    ) -> Result<EpicChildRef, String> {
        match node {
            AuditDependencyNode::Existing { number } => self.item(*number).cloned(),
            AuditDependencyNode::New { identity } => {
                let leaf = proposal
                    .leaves
                    .iter()
                    .find(|leaf| {
                        leaf.identity == *identity && leaf.state == AuditLeafState::Resolved
                    })
                    .ok_or_else(|| "cannot wire an unresolved audit leaf".to_owned())?;
                self.item(leaf.number).cloned()
            }
        }
    }
}

/// Refuse an epic that is closed or that `/epic` does not manage. A GitHub
/// epic that predates the proposal marker is managed when it lists its
/// leaves; GitLab epics never predate it.
fn validate_epic(host: &impl AuditForgeHost, epic: &AuditIssue) -> Result<(), String> {
    if epic.state != "open" {
        return Err("epic target is not open".to_owned());
    }
    let legacy =
        matches!(host.project(), ForgeProject::GitHub(_)) && is_legacy_managed_epic(&epic.body);
    if !has_proposal_marker(&epic.body) && !legacy {
        return Err("epic target is not a managed epic".to_owned());
    }
    Ok(())
}

/// Report whether `title` names a leaf of `epic`, behind any lifecycle prefix.
pub(super) fn title_names_leaf(title: &str, epic: &str) -> bool {
    title
        .strip_prefix(IMPLEMENTING_PREFIX)
        .or_else(|| title.strip_prefix(DONE_PREFIX))
        .unwrap_or(title)
        .strip_prefix(&audit_leaf_prefix(epic))
        .is_some_and(|rest| !rest.trim().is_empty())
}

async fn read_children(host: &impl AuditForgeHost, epic: &EpicRef) -> Result<EpicChildren, String> {
    let children = host
        .forge()
        .list_children(epic, host.cancellation())
        .await
        .map_err(|error| format!("cannot read the epic's children: {error}"))?;
    if children.nested_epics.is_empty() {
        Ok(children)
    } else {
        Err("nested epics are not supported".to_owned())
    }
}

/// Read the epic and every direct child, in any project, into one snapshot.
pub(super) async fn collect_snapshot(
    host: &impl AuditForgeHost,
    epic: &EpicRef,
    default_branch: &str,
    audited_sha: &str,
) -> Result<AuditSnapshot, String> {
    if host.default_branch().await? != default_branch {
        return Err("repository default branch changed during snapshot".to_owned());
    }
    let parent = host.epic(epic).await?;
    validate_epic(host, &parent)?;
    let children = read_children(host, epic).await?;
    if children.leaves.len() >= MAX_AUDIT_SOURCES {
        return Err("audit history exceeds the bounded source contract".to_owned());
    }
    let label = audit_epic_label(&parent);
    let mut sources = vec![AuditSource {
        id: format!("epic:{}", parent.number),
        roles: vec!["epic".to_owned()],
        issue: parent.clone(),
    }];
    let mut historical = BTreeSet::new();
    for child in &children.leaves {
        let issue = host.issue(&child.reference).await?;
        if issue.number == parent.number || !historical.insert(issue.number) {
            return Err("the forge returned duplicate child identities".to_owned());
        }
        let mut roles = vec!["native".to_owned()];
        if title_names_leaf(&issue.title, &label) {
            roles.push("title".to_owned());
        }
        if first_line_opens_leaf(&issue.body, &label) {
            roles.push("backlink".to_owned());
        }
        roles.sort();
        sources.push(AuditSource {
            id: format!("leaf:{}", issue.number),
            roles,
            issue,
        });
    }
    sources.sort_by(|left, right| left.id.cmp(&right.id));
    let snapshot = AuditSnapshot {
        version: larch_core::AUDIT_SNAPSHOT_VERSION,
        repository: host.project().to_string(),
        default_branch: default_branch.to_owned(),
        audited_sha: audited_sha.to_owned(),
        epic: parent,
        sources,
        historical_leaf_numbers: historical.into_iter().collect(),
    };
    render_audit_snapshot(&snapshot).map_err(|error| error.reason().to_owned())?;
    Ok(snapshot)
}

/// Re-read the whole snapshot before the batch's first public mutation.
async fn verify_snapshot_unchanged(
    host: &impl AuditForgeHost,
    snapshot: &AuditSnapshot,
) -> Result<(), String> {
    let epic = epic_ref(
        host.project(),
        snapshot.epic.number,
        &snapshot.epic.reference,
    )?;
    let live = host
        .snapshot(&epic, &snapshot.default_branch, &snapshot.audited_sha)
        .await?;
    if live == *snapshot {
        Ok(())
    } else {
        Err("audit snapshot changed before public mutation".to_owned())
    }
}

/// Read every issue the proposal binds, keyed by its audit number.
async fn read_live(
    host: &impl AuditForgeHost,
    snapshot: &AuditSnapshot,
    proposal: &AuditProposal,
) -> Result<BTreeMap<u64, AuditIssue>, String> {
    let refs = ItemRefs::new(host.project(), snapshot, proposal)?;
    let mut current = BTreeMap::new();
    for number in audit_proposal_existing_numbers(proposal) {
        let issue = if number == refs.epic_number {
            host.epic(&refs.epic).await?
        } else {
            host.issue(refs.item(number)?).await?
        };
        if issue.number != number {
            return Err("an audit-bound issue changed its identity".to_owned());
        }
        let _ = current.insert(number, issue);
    }
    Ok(current)
}

fn exact_open_matches<'issues>(
    leaf: &AuditLeaf,
    issues: &'issues [AuditIssue],
) -> Vec<&'issues AuditIssue> {
    issues
        .iter()
        .filter(|issue| {
            issue.state == "open" && issue.title == leaf.title && issue.body == leaf.body
        })
        .collect()
}

/// Bind a checked corrective batch to the live forge before its first public
/// mutation, and count the pending leaves an exact open issue already files.
pub(super) async fn persist_remote(
    host: &impl AuditForgeHost,
    snapshot: &AuditSnapshot,
    proposal: &mut AuditProposal,
) -> Result<usize, String> {
    verify_snapshot_unchanged(host, snapshot).await?;
    let current = read_live(host, snapshot, proposal).await?;
    verify_snapshot_sources_fresh(snapshot, &current)?;
    let open = host.newest_open_issues().await?;
    let mut reused = 0;
    for leaf in &proposal.leaves {
        match exact_open_matches(leaf, &open).len() {
            0 => {}
            1 => reused += 1,
            _ => return Err("exact audit-leaf reuse is ambiguous".to_owned()),
        }
    }
    replace_audit_issue_fingerprints(proposal, fingerprints(&current))
        .map_err(|error| error.reason().to_owned())?;
    Ok(reused)
}

/// One apply run: the host, the bound artifacts, and where the proposal is saved.
pub(super) struct ApplyRun<'a, H> {
    pub host: &'a H,
    pub snapshot: &'a AuditSnapshot,
    pub ledger: &'a AuditLedger,
    pub save: &'a (dyn Fn(&AuditProposal) -> Result<(), String> + Sync),
}

impl<H: AuditForgeHost> ApplyRun<'_, H> {
    fn refs(&self, proposal: &AuditProposal) -> Result<ItemRefs, String> {
        ItemRefs::new(self.host.project(), self.snapshot, proposal)
    }

    /// Re-read every bound issue, record its fingerprint, and save.
    async fn refresh(
        &self,
        proposal: &mut AuditProposal,
    ) -> Result<BTreeMap<u64, AuditIssue>, String> {
        let current = read_live(self.host, self.snapshot, proposal).await?;
        replace_audit_issue_fingerprints(proposal, fingerprints(&current))
            .map_err(|error| error.reason().to_owned())?;
        (self.save)(proposal)?;
        Ok(current)
    }

    /// Apply one persisted batch, resuming whatever an earlier run left.
    pub(super) async fn apply(&self, proposal: &mut AuditProposal) -> Result<(), String> {
        let current = self.prepare(proposal).await?;
        if proposal.complete {
            return self.verify_final(proposal, &current).await;
        }
        check_publishable(proposal).map_err(|refusal| match refusal {
            Unpublishable::SecuritySensitive(leaf) => {
                format!("security-sensitive leaf {leaf} must stay private")
            }
            Unpublishable::Refused(detail) => detail,
        })?;
        if proposal.graph_state == AuditGraphState::Pending {
            self.guard_existing_dependents(proposal).await?;
        }
        for leaf in proposal.leaves.clone() {
            match leaf.state {
                AuditLeafState::Pending => self.file_pending(proposal, &leaf).await?,
                AuditLeafState::InFlight => self.recover_in_flight(proposal, &leaf).await?,
                AuditLeafState::Resolved => self.verify_leaf(proposal, &leaf).await?,
            }
        }
        self.enter_graph(proposal).await?;
        self.wire(proposal).await?;
        let current = self.refresh(proposal).await?;
        self.verify_final(proposal, &current).await?;
        validate_audit_proposal_binding(proposal, self.snapshot, self.ledger)
            .map_err(|error| error.reason().to_owned())?;
        mark_audit_proposal_complete(proposal)
            .map_err(|violation| proposal_violation_diagnostic(&violation))?;
        (self.save)(proposal)
    }

    async fn prepare(&self, proposal: &AuditProposal) -> Result<BTreeMap<u64, AuditIssue>, String> {
        let created_leaf_exists = proposal.leaves.iter().any(|leaf| {
            leaf.state != AuditLeafState::Pending
                && !self.snapshot.historical_leaf_numbers.contains(&leaf.number)
        });
        if proposal.graph_state == AuditGraphState::Pending && !created_leaf_exists {
            verify_snapshot_unchanged(self.host, self.snapshot).await?;
        }
        let current = read_live(self.host, self.snapshot, proposal).await?;
        if proposal.complete {
            return Ok(current);
        }
        let in_flight = proposal.graph_state == AuditGraphState::InFlight;
        if in_flight {
            verify_snapshot_source_content(self.snapshot, &current)?;
        } else {
            verify_snapshot_sources_fresh(self.snapshot, &current)?;
            verify_expected_fingerprints(proposal, &current)?;
        }
        self.verify_live_epic(proposal, &current, !in_flight)
            .await?;
        Ok(current)
    }

    /// Check the epic and its children against the persisted batch.
    async fn verify_live_epic(
        &self,
        proposal: &AuditProposal,
        current: &BTreeMap<u64, AuditIssue>,
        require_fresh: bool,
    ) -> Result<(), String> {
        let refs = self.refs(proposal)?;
        let parent = self.host.epic(&refs.epic).await?;
        validate_epic(self.host, &parent)?;
        if current.get(&proposal.epic) != Some(&parent) {
            return Err("epic changed during the pre-mutation graph check".to_owned());
        }
        let direct = read_children(self.host, &refs.epic)
            .await?
            .leaves
            .into_iter()
            .map(|leaf| leaf.reference.to_string())
            .collect::<BTreeSet<_>>();
        let mut allowed = BTreeSet::new();
        for number in &self.snapshot.historical_leaf_numbers {
            let _ = allowed.insert(refs.item(*number)?.to_string());
        }
        for leaf in &proposal.leaves {
            if leaf.state == AuditLeafState::Resolved {
                let _ = allowed.insert(refs.item(leaf.number)?.to_string());
            }
        }
        let mut native = BTreeSet::new();
        for source in &self.snapshot.sources {
            if source.roles.iter().any(|role| role == "native") {
                let _ = native.insert(refs.item(source.issue.number)?.to_string());
            }
        }
        if !native.is_subset(&direct) || !direct.is_subset(&allowed) {
            return Err("the epic's children changed outside the persisted audit batch".to_owned());
        }
        if require_fresh && fingerprints(current) != proposal.expected_issues {
            return Err("audit-bound issue changed before mutation".to_owned());
        }
        Ok(())
    }

    async fn file_pending(
        &self,
        proposal: &mut AuditProposal,
        leaf: &AuditLeaf,
    ) -> Result<(), String> {
        let open = self.host.newest_open_issues().await?;
        let matching = exact_open_matches(leaf, &open);
        if matching.len() > 1 {
            return Err(
                "exact audit-leaf reuse is ambiguous after proposal persistence".to_owned(),
            );
        }
        mark_audit_leaf_in_flight(proposal, &leaf.identity)
            .map_err(|violation| proposal_violation_diagnostic(&violation))?;
        if let Some(existing) = matching.first() {
            return self.resolve(proposal, &leaf.identity, existing).await;
        }
        (self.save)(proposal)?;
        match self.host.file_leaf(&leaf.title, &leaf.body).await {
            Ok(created) => self.resolve(proposal, &leaf.identity, &created).await,
            Err(FilingFailure::NotStarted(detail)) => {
                reset_audit_leaf_pending(proposal, &leaf.identity)
                    .map_err(|violation| proposal_violation_diagnostic(&violation))?;
                (self.save)(proposal)?;
                Err(format!(
                    "audit leaf assignee could not be resolved; the durable proposal was reset to pending: {detail}"
                ))
            }
            Err(FilingFailure::Unproven(detail)) => Err(format!(
                "audit leaf creation was not proven; the durable proposal remains in-flight: {detail}"
            )),
        }
    }

    async fn recover_in_flight(
        &self,
        proposal: &mut AuditProposal,
        leaf: &AuditLeaf,
    ) -> Result<(), String> {
        let open = self.host.newest_open_issues().await?;
        let matching = exact_open_matches(leaf, &open);
        let [resolved] = matching.as_slice() else {
            return Err(
                "in-flight audit leaf cannot be reconciled to exactly one public issue".to_owned(),
            );
        };
        let resolved = (*resolved).clone();
        self.resolve(proposal, &leaf.identity, &resolved).await
    }

    async fn resolve(
        &self,
        proposal: &mut AuditProposal,
        identity: &str,
        issue: &AuditIssue,
    ) -> Result<(), String> {
        record_audit_leaf_resolved_at(
            proposal,
            identity,
            (issue.number, issue.id, &issue.url),
            &issue.reference,
        )
        .map_err(|violation| proposal_violation_diagnostic(&violation))?;
        let _ = self.refresh(proposal).await?;
        Ok(())
    }

    /// Prove one resolved leaf still has its exact identity and text.
    async fn verify_leaf(&self, proposal: &AuditProposal, leaf: &AuditLeaf) -> Result<(), String> {
        let refs = self.refs(proposal)?;
        let live = self.host.issue(refs.item(leaf.number)?).await?;
        let expected_id = leaf.issue_id;
        if live.id == expected_id
            && live.url == leaf.url
            && live.state == "open"
            && live.title == leaf.title
            && live.body == leaf.body
        {
            Ok(())
        } else {
            Err("resolved audit leaf no longer has its exact identity".to_owned())
        }
    }

    async fn enter_graph(&self, proposal: &mut AuditProposal) -> Result<(), String> {
        if proposal.graph_state != AuditGraphState::Pending {
            return Ok(());
        }
        let current = read_live(self.host, self.snapshot, proposal).await?;
        verify_snapshot_sources_fresh(self.snapshot, &current)?;
        verify_expected_fingerprints(proposal, &current)?;
        self.verify_live_epic(proposal, &current, true).await?;
        mark_audit_graph_in_flight(proposal)
            .map_err(|violation| proposal_violation_diagnostic(&violation))?;
        (self.save)(proposal)
    }

    /// Make every historical and new leaf a child of the epic, then apply the
    /// declared blocking links. Every change is idempotent, so a resumed run
    /// repeats them safely.
    async fn wire(&self, proposal: &mut AuditProposal) -> Result<(), String> {
        let refs = self.refs(proposal)?;
        let mut children = self.snapshot.historical_leaf_numbers.clone();
        children.extend(proposal.leaves.iter().map(|leaf| leaf.number));
        for number in children {
            let _ = self
                .host
                .forge()
                .add_child(&refs.epic, refs.item(number)?, self.host.cancellation())
                .await
                .map_err(|error| {
                    format!("cannot make an audit leaf a child of its epic: {error}")
                })?;
            let _ = self.refresh(proposal).await?;
        }
        for (edge, add) in proposal
            .remove_dependencies
            .iter()
            .map(|edge| (edge, false))
            .chain(proposal.dependencies.iter().map(|edge| (edge, true)))
        {
            if add && is_epic_child_edge(proposal, edge) {
                continue;
            }
            let dependent = refs.node(proposal, &edge.dependent)?;
            let prerequisite = refs.node(proposal, &edge.prerequisite)?;
            self.guard_dependency_target(proposal, &edge.dependent, &dependent)
                .await?;
            let forge = self.host.forge();
            let result = if add {
                forge
                    .add_leaf_blocker(&dependent, &prerequisite, self.host.cancellation())
                    .await
            } else {
                forge
                    .remove_leaf_blocker(&dependent, &prerequisite, self.host.cancellation())
                    .await
            };
            let _ = result.map_err(|error| {
                if error.kind() == EpicForgeErrorKind::Ambiguous {
                    "dependency mutation was not proven by read-back".to_owned()
                } else {
                    format!("dependency mutation failed: {error}")
                }
            })?;
        }
        Ok(())
    }

    /// Refuse to rewire a leaf that changed identity, closed, or is being
    /// designed, implemented, or clarified, whether its forge records that
    /// in the title, a label, a status, or a body marker.
    async fn guard_dependency_target(
        &self,
        proposal: &AuditProposal,
        node: &AuditDependencyNode,
        item: &EpicChildRef,
    ) -> Result<(), String> {
        let expected_id = match node {
            AuditDependencyNode::Existing { number } => proposal
                .expected_issues
                .iter()
                .find(|issue| issue.number == *number)
                .map(|issue| issue.id),
            AuditDependencyNode::New { identity } => proposal
                .leaves
                .iter()
                .find(|leaf| leaf.identity == *identity)
                .map(|leaf| leaf.issue_id),
        };
        let target = self.host.dependency_target(item).await?;
        let issue = &target.issue;
        if expected_id != Some(issue.id) || issue.state != "open" {
            return Err("dependency target changed before mutation".to_owned());
        }
        if target.managed
            || is_protected_dependency_target(true, &target.labels, &issue.title, &issue.body)
        {
            return Err(PROTECTED_TARGET.to_owned());
        }
        Ok(())
    }

    /// Check every existing dependent of the batch before anything is filed,
    /// so a protected leaf refuses the batch before its first public mutation.
    async fn guard_existing_dependents(&self, proposal: &AuditProposal) -> Result<(), String> {
        let refs = self.refs(proposal)?;
        for edge in proposal
            .remove_dependencies
            .iter()
            .chain(&proposal.dependencies)
        {
            if is_epic_child_edge(proposal, edge)
                || !matches!(edge.dependent, AuditDependencyNode::Existing { .. })
            {
                continue;
            }
            let item = refs.node(proposal, &edge.dependent)?;
            self.guard_dependency_target(proposal, &edge.dependent, &item)
                .await?;
        }
        Ok(())
    }

    /// Prove the final graph by read-back: exactly the expected children, each
    /// gating the epic's close, every resolved leaf's text, every declared
    /// link present and every removed one absent, no blocker on an
    /// independent new leaf, and no cycle.
    async fn verify_final(
        &self,
        proposal: &AuditProposal,
        current: &BTreeMap<u64, AuditIssue>,
    ) -> Result<(), String> {
        let refs = self.refs(proposal)?;
        validate_epic(self.host, &self.host.epic(&refs.epic).await?)?;
        verify_snapshot_source_content(self.snapshot, current)?;
        verify_expected_fingerprints(proposal, current)?;
        let mut expected = BTreeSet::new();
        for number in &self.snapshot.historical_leaf_numbers {
            let _ = expected.insert(refs.item(*number)?.to_string());
        }
        for leaf in &proposal.leaves {
            if leaf.state != AuditLeafState::Resolved {
                return Err("final graph contains unresolved audit leaves".to_owned());
            }
            self.verify_leaf(proposal, leaf).await?;
            let _ = expected.insert(refs.item(leaf.number)?.to_string());
        }
        let children = read_children(self.host, &refs.epic).await?;
        let blockers = children
            .leaves
            .iter()
            .map(|leaf| {
                (
                    leaf.reference.to_string(),
                    leaf.blockers
                        .iter()
                        .map(|blocker| blocker.reference.to_string())
                        .collect::<BTreeSet<_>>(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        if blockers.keys().cloned().collect::<BTreeSet<_>>() != expected {
            return Err("the epic's final children differ from the persisted batch".to_owned());
        }
        if let Some(gate) = self.host.epic_blockers(&refs.epic).await?
            && !expected.is_subset(&gate)
        {
            return Err("every direct audit leaf must block its epic".to_owned());
        }
        let blocks = |edge: &AuditDependency| -> Result<bool, String> {
            let dependent = refs.node(proposal, &edge.dependent)?.to_string();
            let prerequisite = refs.node(proposal, &edge.prerequisite)?.to_string();
            Ok(blockers
                .get(&dependent)
                .is_some_and(|set| set.contains(&prerequisite)))
        };
        for edge in &proposal.remove_dependencies {
            if blocks(edge)? {
                return Err(
                    "proposal dependency read-back differs from the persisted graph".to_owned(),
                );
            }
        }
        let mut dependents = BTreeSet::new();
        for edge in &proposal.dependencies {
            if is_epic_child_edge(proposal, edge) {
                continue;
            }
            if !blocks(edge)? {
                return Err(
                    "proposal dependency read-back differs from the persisted graph".to_owned(),
                );
            }
            let _ = dependents.insert(refs.node(proposal, &edge.dependent)?.to_string());
        }
        for leaf in &proposal.leaves {
            let reference = refs.item(leaf.number)?.to_string();
            if !dependents.contains(&reference)
                && blockers.get(&reference).is_some_and(|set| !set.is_empty())
            {
                return Err(
                    "an intentionally independent audit leaf has an incoming blocker".to_owned(),
                );
            }
        }
        let numbers = refs
            .items
            .iter()
            .map(|(number, reference)| (reference.to_string(), *number))
            .collect::<BTreeMap<_, _>>();
        let mut graph = BTreeMap::<u64, BTreeSet<u64>>::new();
        for (leaf, set) in &blockers {
            let Some(dependent) = numbers.get(leaf) else {
                continue;
            };
            let _ = graph.entry(*dependent).or_default();
            for blocker in set {
                if let Some(prerequisite) = numbers.get(blocker) {
                    let _ = graph.entry(*prerequisite).or_default().insert(*dependent);
                }
            }
        }
        if number_graph_has_cycle(&graph) {
            Err("final audit dependency graph contains a cycle".to_owned())
        } else {
            Ok(())
        }
    }
}

/// The live GitLab host for one `origin`.
pub(super) struct LiveAuditHost<'a> {
    client: &'a GitLabClient,
    owner: GitLabIssueMutationOwner<'a>,
    forge: GitLabEpicForge<'a>,
    origin: &'a GitLabOrigin,
    project: ForgeProject,
    cancellation: &'a Cancellation,
}

impl LiveAuditHost<'_> {
    /// Read one issue with its labels, refusing one less visible than `origin`.
    async fn read(&self, item: &EpicChildRef) -> Result<(AuditIssue, Vec<String>), String> {
        let EpicChildRef::GitLab { project, iid } = item else {
            return Err("not a GitLab issue".to_owned());
        };
        let issue = self
            .client
            .issue(project, *iid, self.cancellation)
            .await
            .map_err(|error| error.to_string())?;
        if issue.iid != *iid {
            return Err(format!("GitLab answered {item} with another issue"));
        }
        // Corrective leaves quoting this issue are filed in the `origin`
        // project, so its text must already be visible to everyone who can
        // read that project.
        if issue.confidential {
            return Err(format!("{item} is confidential; audit this epic privately"));
        }
        if *project != self.origin.project {
            let visibility = async |path| {
                self.client
                    .project(path, self.cancellation)
                    .await
                    .map(|project| issue_visibility(&project))
                    .map_err(|error| error.to_string())
            };
            let origin = visibility(&self.origin.project).await?;
            let child = visibility(project).await?;
            if !visible_from(origin, child) {
                return Err(format!(
                    "{item} is in a project less visible than {}; audit this epic privately",
                    self.origin.project
                ));
            }
        }
        let labels = issue.labels.clone();
        let mut audited = self.audit_issue(issue);
        audited.reference = item.to_string();
        Ok((audited, labels))
    }

    fn audit_issue(&self, issue: GitLabIssue) -> AuditIssue {
        AuditIssue {
            number: issue.id,
            id: issue.id,
            reference: format!("{}#{}", self.origin.project, issue.iid),
            title: issue.title,
            body: issue.description.unwrap_or_default(),
            state: if issue.state == GitLabState::Closed {
                "closed"
            } else {
                "open"
            }
            .to_owned(),
            updated_at: issue.updated_at,
            url: issue.web_url,
        }
    }
}

impl AuditForgeHost for LiveAuditHost<'_> {
    fn forge(&self) -> &dyn EpicForge {
        &self.forge
    }

    fn project(&self) -> &ForgeProject {
        &self.project
    }

    fn cancellation(&self) -> &dyn ProcessCancellation {
        self.cancellation
    }

    async fn default_branch(&self) -> Result<String, String> {
        self.client
            .project(&self.origin.project, self.cancellation)
            .await
            .map_err(|error| error.to_string())?
            .default_branch
            .filter(|branch| !branch.is_empty())
            .ok_or_else(|| "GitLab reported no default branch".to_owned())
    }

    async fn snapshot(
        &self,
        epic: &EpicRef,
        default_branch: &str,
        audited_sha: &str,
    ) -> Result<AuditSnapshot, String> {
        collect_snapshot(self, epic, default_branch, audited_sha).await
    }

    fn epic_blockers(
        &self,
        _epic: &EpicRef,
    ) -> impl Future<Output = Result<Option<BTreeSet<String>>, String>> + Send {
        std::future::ready(Ok(None))
    }

    async fn epic(&self, epic: &EpicRef) -> Result<AuditIssue, String> {
        let EpicRef::GitLab { group, iid } = epic else {
            return Err("not a GitLab epic".to_owned());
        };
        let item = self
            .client
            .work_item(group, *iid, self.cancellation)
            .await
            .map_err(|error| error.to_string())?;
        if item.work_item_type != GitLabWorkItemType::Epic || item.iid != *iid {
            return Err(format!("{epic} is not an epic"));
        }
        // Corrective leaves quote the epic in the `origin` project.
        if item.confidential {
            return Err(format!("{epic} is confidential; audit this epic privately"));
        }
        Ok(AuditIssue {
            number: item.id.number(),
            id: item.id.number(),
            title: item.title,
            body: item
                .description
                .ok_or_else(|| "GitLab returned an epic without a description".to_owned())?,
            state: if item.state == GitLabWorkItemState::Closed {
                "closed"
            } else {
                "open"
            }
            .to_owned(),
            updated_at: item.updated_at,
            url: format!(
                "{}/groups/{group}/-/epics/{iid}",
                self.origin.host.https_origin()
            ),
            reference: epic.to_string(),
        })
    }

    async fn issue(&self, item: &EpicChildRef) -> Result<AuditIssue, String> {
        Ok(self.read(item).await?.0)
    }

    async fn dependency_target(&self, item: &EpicChildRef) -> Result<DependencyTarget, String> {
        let EpicChildRef::GitLab { project, iid } = item else {
            return Err("not a GitLab issue".to_owned());
        };
        let (issue, labels) = self.read(item).await?;
        let managed = self
            .owner
            .read_lifecycle(project.as_namespace(), *iid, self.cancellation)
            .await
            .map_err(|error| format!("cannot read {item}'s lifecycle: {}", error.reason()))?
            .is_managed();
        Ok(DependencyTarget {
            issue,
            labels,
            managed,
        })
    }

    async fn newest_open_issues(&self) -> Result<Vec<AuditIssue>, String> {
        let page = self
            .client
            .newest_open_issues(&self.origin.project, DEDUP_CANDIDATES, self.cancellation)
            .await
            .map_err(|error| error.to_string())?;
        if page.truncated {
            eprintln!(
                "WARN: audit-epic dedup snapshot was capped at the {DEDUP_CANDIDATES} most recent open issues; older open issues were omitted"
            );
        }
        Ok(page
            .issues
            .into_iter()
            .map(|issue| self.audit_issue(issue))
            .filter(|issue| issue.state == "open")
            .collect())
    }

    async fn file_leaf(&self, title: &str, body: &str) -> Result<AuditIssue, FilingFailure> {
        let request = GitLabIssueCreateRequest {
            project: self.origin.project.clone(),
            title: title.to_owned(),
            body: body.to_owned(),
            labels: Vec::new(),
            assign_authenticated_user: true,
        };
        let created = create_gitlab_with_rollback(
            &self.owner,
            self.cancellation,
            &operator_authorization(),
            &request,
        )
        .await
        .map_err(filing_failure)?;
        self.issue(&EpicChildRef::GitLab {
            project: self.origin.project.clone(),
            iid: created.number,
        })
        .await
        .map_err(FilingFailure::Unproven)
    }
}

/// Return who can see a project's issues: its visibility, or `private` when
/// its issues are members-only or turned off, or `None` when GitLab did not say.
fn issue_visibility(project: &GitLabProject) -> Option<&'static str> {
    match project.issues_access_level.as_deref() {
        Some("private" | "disabled") => Some("private"),
        Some("enabled") => match project.visibility.as_deref() {
            Some("public") => Some("public"),
            Some("internal") => Some("internal"),
            Some("private") => Some("private"),
            _ => None,
        },
        _ => None,
    }
}

/// Report whether a project with `child` visibility is at least as visible as
/// the `origin` project. An unknown `child` counts as private and an unknown
/// `origin` as public, so a missing answer never admits an issue.
fn visible_from(origin: Option<&str>, child: Option<&str>) -> bool {
    let rank = |visibility: Option<&str>, unknown: u8| match visibility {
        Some("public") => 2,
        Some("internal") => 1,
        Some("private") => 0,
        _ => unknown,
    };
    rank(child, 0) >= rank(origin, 2)
}

/// Run one step on the live GitLab host for `origin`. The host reads
/// lifecycle state through the configured status and label names, so a
/// malformed setting refuses the run.
pub(super) fn on_gitlab<T>(
    origin: &GitLabOrigin,
    step: impl AsyncFnOnce(&LiveAuditHost<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let lifecycle = GitLabLifecycleConfig::from_lookup(|name| std::env::var(name).ok())
        .map_err(|error| error.to_string())?;
    with_gitlab_client(origin, async |client, cancellation| {
        let host = LiveAuditHost {
            client,
            forge: GitLabEpicForge::new(client).with_lifecycle(lifecycle.clone()),
            owner: GitLabIssueMutationOwner::new(client, lifecycle),
            origin,
            project: ForgeProject::GitLab(origin.project.clone()),
            cancellation,
        };
        step(&host).await
    })
    .map_err(ServiceFailure::into_detail)
}

fn gitlab_origin() -> Result<GitLabOrigin, String> {
    current_gitlab_origin().ok_or_else(|| "not-gitlab-origin: origin is not on GitLab".to_owned())
}

/// Snapshot one GitLab group epic and its children.
pub(super) fn gitlab_snapshot(arguments: &GitlabSnapshotArguments) -> Result<(), String> {
    let Ok(GitLabReference::Epic { group, iid }) = GitLabReference::parse(&arguments.epic) else {
        return Err("--epic must name one GitLab epic as group&iid".to_owned());
    };
    let epic = EpicRef::GitLab { group, iid };
    if epic.to_string() != arguments.epic {
        return Err("--epic must name one GitLab epic as group&iid".to_owned());
    }
    let output = SnapshotOutput::confine(
        &arguments.repo_root,
        &arguments.output_root,
        &arguments.output,
        &arguments.worktree,
    )?;
    let origin = gitlab_origin()?;
    let default_branch = on_gitlab(&origin, async |host| host.default_branch().await)?;
    output.publish(&default_branch, |audited_sha| {
        on_gitlab(&origin, async |host| {
            collect_snapshot(host, &epic, &default_branch, audited_sha).await
        })
    })
}

/// Apply one persisted batch through `host`, saving the proposal after each step.
pub(super) async fn apply_batch(
    host: &impl AuditForgeHost,
    (snapshot, ledger): (&AuditSnapshot, &AuditLedger),
    proposal: &mut AuditProposal,
    save: &(dyn Fn(&AuditProposal) -> Result<(), String> + Sync),
) -> Result<(), String> {
    ApplyRun {
        host,
        snapshot,
        ledger,
        save,
    }
    .apply(proposal)
    .await
}

#[cfg(test)]
mod scenarios;
#[cfg(test)]
mod tests;
