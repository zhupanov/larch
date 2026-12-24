//! Publish and recover the same proposal on both forges. Description writes
//! stay with each forge's protected mutation owner.

use super::{LiveGitLabHost, ProjectIssue, RecordRefs, Refusal, pending_batch};
use crate::issue_mutation_support::{authorization_request, authorized};
use larch_adapters::{
    github::{IssueMutationOwner, OctocrabGitHubService},
    runtime::Cancellation,
};
use larch_core::{
    CandidateIssue, GitHubIssueBodyMode, GitHubIssueList, GitHubIssueListMode, GitHubIssueState,
    GitHubRepositoryRef, GitHubService, InputMode, LeafState, ProposalRecord,
    epic_forge::{EpicForge, ItemState},
    epic_lift_removal::{
        LIFT_SECTION_NEEDS_APPROVAL, pending_batch_digest, remove_unfiled_lifts, unfiled_lift,
    },
    epic_parts::{PartComments, Publication, StoredProposal, description_record},
    first_line_opens_leaf,
    forge::EpicRef,
    gitlab::GitLabWorkItemId,
    parse_issue_input, reconcile_in_flight, record_leaf_resolved, redact,
};
use std::future::Future;

/// Independent of /issue's semantic duplicate shortlist. A partial window
/// that does not reach the pre-filing anchor is never proof of absence.
pub const RECOVERY_WINDOW: usize = 500;
const INCOMPLETE: &str = "incomplete-in-flight-recovery";
const NO_APPROVED_DIGEST: &str = "the epic's unfiled leaves carry approvals-lift sections: resume it, and publish the changed batch with the digest the operator approved";
const AMBIGUOUS: &str = larch_core::AMBIGUOUS_IN_FLIGHT_RECOVERY.reason();

pub(super) struct IssueWindow {
    pub issues: Vec<ProjectIssue>,
    pub truncated: bool,
}

pub(super) trait ProposalHost: Sync {
    fn issue(&self, iid: u64) -> impl Future<Output = Result<ProjectIssue, String>> + Send;
    /// Replace an epic's description, refusing when it is no longer `before`.
    fn comments(
        &self,
        epic: &EpicRef,
    ) -> impl Future<Output = Result<PartComments, Refusal>> + Send;
    fn post(
        &self,
        epic: &EpicRef,
        body: &str,
    ) -> impl Future<Output = Result<String, Refusal>> + Send;
    fn recent(&self, limit: usize) -> impl Future<Output = Result<IssueWindow, Refusal>> + Send;
}

struct GitHubHost<'a> {
    pub service: &'a OctocrabGitHubService,
    pub repository: &'a GitHubRepositoryRef,
    pub cancellation: &'a Cancellation,
}

impl ProposalHost for GitHubHost<'_> {
    async fn issue(&self, iid: u64) -> Result<ProjectIssue, String> {
        let issue = self
            .service
            .issue(self.repository, iid, self.cancellation)
            .await
            .map_err(|error| error.to_string())?;
        if issue.is_pull_request {
            return Err("not an issue".into());
        }
        Ok(ProjectIssue {
            iid: issue.number,
            id: issue.id,
            title: issue.title,
            body: issue.body,
            open: issue.state == GitHubIssueState::Open,
            url: issue.url,
        })
    }

    async fn comments(&self, epic: &EpicRef) -> Result<PartComments, Refusal> {
        let EpicRef::GitHub { repository, number } = epic else {
            return Err("invalid-epic".into());
        };
        Ok(self
            .service
            .list_comments(repository, *number, self.cancellation)
            .await
            .map_err(|error| Refusal::with_detail("proposal-part-read-failed", error.to_string()))?
            .into_iter()
            .map(|comment| (comment.id.to_string(), comment.body))
            .collect())
    }

    async fn post(&self, epic: &EpicRef, body: &str) -> Result<String, Refusal> {
        let EpicRef::GitHub { repository, number } = epic else {
            return Err("invalid-epic".into());
        };
        let comment = IssueMutationOwner::new(self.service)
            .create_comment(
                self.cancellation,
                &authorization_request("", "", "", true),
                repository,
                *number,
                body,
            )
            .await
            .map_err(|error| {
                Refusal::with_detail("proposal-part-write-failed", error.to_string())
            })?;
        Ok(comment.id.to_string())
    }

    async fn recent(&self, limit: usize) -> Result<IssueWindow, Refusal> {
        let page = self
            .service
            .list_issues(
                &GitHubIssueList {
                    repo: self.repository.clone(),
                    state: GitHubIssueState::All,
                    labels: Vec::new(),
                    limit,
                    mode: GitHubIssueListMode::BoundedPartial,
                    body_mode: GitHubIssueBodyMode::Include,
                },
                self.cancellation,
            )
            .await
            .map_err(|error| Refusal::with_detail(INCOMPLETE, error.to_string()))?;
        Ok(IssueWindow {
            truncated: page.truncated,
            issues: page
                .issues
                .into_iter()
                .map(|issue| ProjectIssue {
                    iid: issue.number,
                    id: issue.id,
                    title: issue.title,
                    body: issue.body,
                    open: issue.state == GitHubIssueState::Open,
                    url: issue.url,
                })
                .collect(),
        })
    }
}

impl LiveGitLabHost<'_> {
    async fn epic_id(&self, epic: &EpicRef) -> Result<GitLabWorkItemId, Refusal> {
        let EpicRef::GitLab { group, iid } = epic else {
            return Err("invalid-epic".into());
        };
        self.client
            .work_item(group, *iid, self.cancellation)
            .await
            .map(|item| item.id)
            .map_err(|error| Refusal::with_detail("read-failed", error.to_string()))
    }
}

impl ProposalHost for LiveGitLabHost<'_> {
    async fn issue(&self, iid: u64) -> Result<ProjectIssue, String> {
        self.client
            .issue(self.project, iid, self.cancellation)
            .await
            .map(Self::project_issue)
            .map_err(|error| error.to_string())
    }

    async fn comments(&self, epic: &EpicRef) -> Result<PartComments, Refusal> {
        Ok(self
            .client
            .work_item_notes(self.epic_id(epic).await?, self.cancellation)
            .await
            .map_err(|error| Refusal::with_detail("proposal-part-read-failed", error.to_string()))?
            .into_iter()
            .map(|note| (note.id, note.body))
            .collect())
    }

    async fn post(&self, epic: &EpicRef, body: &str) -> Result<String, Refusal> {
        authorized(&authorization_request("", "", "", true))?;
        self.client
            .create_work_item_note(self.epic_id(epic).await?, body, self.cancellation)
            .await
            .map_err(|error| Refusal::with_detail("proposal-part-write-failed", error.to_string()))
    }

    async fn recent(&self, limit: usize) -> Result<IssueWindow, Refusal> {
        let page = self
            .client
            .recent_issues(self.project, limit, self.cancellation)
            .await
            .map_err(|error| Refusal::with_detail(INCOMPLETE, error.to_string()))?;
        Ok(IssueWindow {
            issues: page.issues.into_iter().map(Self::project_issue).collect(),
            truncated: page.truncated,
        })
    }
}

/// A resolved binding becomes immutable. Prove it against the named
/// project before publishing it or using it to mutate the native graph.
async fn live_binding(
    host: &impl ProposalHost,
    leaf: &larch_core::ExpectedLeaf,
) -> Result<ProjectIssue, Refusal> {
    let iid = larch_core::gitlab::parse_iid(&leaf.number).map_err(|_| "incomplete-graph-state")?;
    let issue = host
        .issue(iid)
        .await
        .map_err(|detail| Refusal::with_detail("read-failed", detail))?;
    if issue.iid != iid
        || issue.id == 0
        || issue.title != leaf.title
        || issue.body != leaf.body
        || issue.url != leaf.url
    {
        return Err("incomplete-graph-state".into());
    }
    Ok(issue)
}

async fn verified_bindings(
    host: &impl ProposalHost,
    record: &ProposalRecord,
) -> Result<Vec<(u64, u64)>, Refusal> {
    let mut ids = Vec::new();
    for leaf in record
        .leaves
        .iter()
        .filter(|leaf| leaf.state == LeafState::Resolved)
    {
        let issue = live_binding(host, leaf).await?;
        if leaf.issue_id != issue.id.to_string() {
            return Err("incomplete-graph-state".into());
        }
        ids.push((issue.iid, issue.id));
    }
    Ok(ids)
}

/// Check raw text before JSON escaping and chunking can hide a secret.
pub(super) fn preflight(record: &ProposalRecord, before: &str) -> Result<Publication, Refusal> {
    let plan = Publication::plan(record, before)?;
    validate_pending(record)?;
    let safe = |text: &str| redact(text).text() == text;
    if !safe(before)
        || !safe(&plan.header())
        || record
            .leaves
            .iter()
            .any(|leaf| !safe(&leaf.title) || !safe(&leaf.body))
        || plan.parts().iter().any(|body| !safe(body))
    {
        return Err("record-not-publishable".into());
    }
    Ok(plan)
}

/// Require the operator's approval of exactly the batch still pending in
/// `record`, whose lift sections were taken out.
fn check_approval(record: &ProposalRecord, approved: Option<&str>) -> Result<(), Refusal> {
    if approved == Some(pending_batch_digest(&pending_batch(record)).as_str()) {
        return Ok(());
    }
    Err(Refusal::with_detail(
        LIFT_SECTION_NEEDS_APPROVAL.reason(),
        NO_APPROVED_DIGEST,
    ))
}

/// Verify the previous checkpoint before reusing parts or moving any leaf.
/// A failed write can leave unreferenced parts. Reuse exact copies on retry.
/// `approved` is the digest of the changed batch the operator approved, needed
/// only when `record` takes a lift section out of the published record.
pub(super) async fn staged_description(
    host: &impl ProposalHost,
    epic: &EpicRef,
    before: &str,
    record: &ProposalRecord,
    approved: Option<&str>,
) -> Result<String, Refusal> {
    if RecordRefs::read(record)?.epic != *epic {
        return Err("stale-proposal-record".into());
    }
    let mut plan = preflight(record, before)?;
    let comments = host.comments(epic).await?;
    let mut anchor =
        if let Some(text) = description_record(before)?.filter(|text| !text.trim().is_empty()) {
            let mut old = StoredProposal::read(&text, &comments)?;
            let lifted = !old.permits(record) && unfiled_lift(&old.record);
            if lifted {
                // A renewed approval replaced unfiled bodies that carried a
                // lift section. Settle the original filing first, so a leaf
                // that did reach the forge is never replaced.
                if old
                    .record
                    .leaves
                    .iter()
                    .any(|leaf| leaf.state == LeafState::InFlight)
                {
                    let window = host.recent(RECOVERY_WINDOW).await?;
                    recover(&mut old.record, window, old.flight_anchor)?;
                }
                if let Some(removal) = remove_unfiled_lifts(&old.record)? {
                    old.record = removal.record;
                }
            }
            if !old.permits(record) {
                return Err("stale-proposal-record".into());
            }
            if lifted {
                check_approval(&old.record, approved)?;
            }
            // A v1 flight cannot acquire a new anchor after the fact.
            if old.flight_anchor.is_none()
                && old
                    .record
                    .leaves
                    .iter()
                    .zip(&record.leaves)
                    .any(|(prev, next)| {
                        prev.state == LeafState::InFlight && next.state == LeafState::InFlight
                    })
            {
                return Err(INCOMPLETE.into());
            }
            old.flight_anchor
        } else {
            None
        };
    if !record
        .leaves
        .iter()
        .any(|leaf| leaf.state == LeafState::InFlight)
    {
        anchor = None;
    } else if anchor.is_none() {
        let newest = host.recent(1).await?;
        // The source issue already exists on both forges, including when
        // closed. An empty all-state listing cannot establish a baseline.
        anchor = Some(
            newest
                .issues
                .first()
                .filter(|row| row.iid != 0)
                .ok_or(INCOMPLETE)?
                .iid,
        );
    }
    verified_bindings(host, record).await?;
    plan.set_flight_anchor(anchor);
    let mut ids = Vec::new();
    for part in plan.parts() {
        let id = match comments.iter().find(|(_, body)| *body == part) {
            Some((id, _)) => id.clone(),
            None => host.post(epic, part).await?,
        };
        ids.push(id);
    }
    let after = plan.render(before, &ids)?;
    if redact(&after).text() != after {
        return Err("record-not-publishable".into());
    }
    let text = description_record(&after)?.ok_or("invalid-proposal-record")?;
    let verified = StoredProposal::read(&text, &host.comments(epic).await?)?;
    if !verified.permits(record) || verified.record.leaves != record.leaves {
        return Err("record-sync-failed".into());
    }
    Ok(after)
}

/// Only the description an authorized reader supplied can select parts.
pub(super) async fn resume_record(
    host: &impl ProposalHost,
    epic: &EpicRef,
    project: &str,
    description: &str,
) -> Result<ProposalRecord, Refusal> {
    let text = description_record(description)?
        .filter(|text| !text.trim().is_empty())
        .ok_or("incompatible-epic")?;
    let stored = match StoredProposal::read(&text, &PartComments::new()) {
        Err(larch_core::epic_parts::MISSING_PART) => {
            StoredProposal::read(&text, &host.comments(epic).await?)?
        }
        result => result?,
    };
    let mut record = stored.record;
    if record.repository != project || RecordRefs::read(&record)?.epic != *epic {
        return Err("incompatible-epic".into());
    }
    if stored.inline_bodies {
        for leaf in &mut record.leaves {
            if leaf.state == LeafState::Resolved && !larch_core::is_positive_decimal(&leaf.issue_id)
            {
                leaf.issue_id = live_binding(host, leaf).await?.id.to_string();
            }
        }
    }
    if record
        .leaves
        .iter()
        .any(|leaf| leaf.state == LeafState::InFlight)
    {
        let window = host.recent(RECOVERY_WINDOW).await?;
        recover(&mut record, window, stored.flight_anchor)?;
    }
    validate_pending(&record)?;
    Ok(record)
}

/// Scan all states, without a search index. A closed or edited leaf cannot
/// become a second create. Legacy flights have no proof of where filing
/// began, so they still require a positive unique match.
fn recover(
    record: &mut ProposalRecord,
    window: IssueWindow,
    anchor: Option<u64>,
) -> Result<(), Refusal> {
    let reaches_anchor = anchor
        .is_some_and(|number| number > 0 && window.issues.iter().any(|item| item.iid == number));
    if (window.truncated || anchor.is_some()) && !reaches_anchor {
        return Err(Refusal::with_detail(
            INCOMPLETE,
            format!("pre-filing issue not reached within {RECOVERY_WINDOW} issues"),
        ));
    }
    let mut candidates = Vec::new();
    for issue in window.issues {
        if !issue
            .title
            .starts_with(&format!("[LEAF OF {}] ", record.epic))
            && !first_line_opens_leaf(&issue.body, &record.epic)
        {
            continue;
        }
        let Some(leaf) = record
            .leaves
            .iter()
            .find(|leaf| leaf.title == issue.title && leaf.body == issue.body)
        else {
            return Err(AMBIGUOUS.into());
        };
        if leaf.state == LeafState::InFlight && !issue.open {
            return Err(AMBIGUOUS.into());
        }
        candidates.push(CandidateIssue {
            number: Some(issue.iid),
            title: issue.title,
            body: issue.body,
            url: issue.url,
            issue_id: issue.id.to_string(),
        });
    }
    for index in 0..record.leaves.len() {
        let leaf = &record.leaves[index];
        if leaf.state != LeafState::InFlight {
            continue;
        }
        if reaches_anchor
            && !candidates
                .iter()
                .any(|row| row.title == leaf.title && row.body == leaf.body)
        {
            record.leaves[index].state = LeafState::Pending;
        } else {
            let bound = reconcile_in_flight(record, &leaf.identity, &candidates)?;
            *record = record_leaf_resolved(record, &bound)?;
        }
    }
    Ok(())
}

/// A crafted title or body must not turn one approved row into two issues.
fn validate_pending(record: &ProposalRecord) -> Result<(), Refusal> {
    let prefix = format!("[LEAF OF {}] ", record.epic);
    if record.leaves.iter().any(|leaf| {
        !leaf.title.starts_with(&prefix) || !first_line_opens_leaf(&leaf.body, &record.epic)
    }) {
        return Err("incompatible-epic".into());
    }
    let batch = pending_batch(record);
    if !batch.is_empty() {
        let parsed = parse_issue_input(&batch);
        let pending = record
            .leaves
            .iter()
            .filter(|leaf| leaf.state != LeafState::Resolved);
        if parsed.mode != InputMode::Generic
            || parsed.items.len() != pending.clone().count()
            || parsed.items.iter().zip(pending).any(|(item, leaf)| {
                item.malformed
                    || item.body != leaf.body
                    || format!("[LEAF OF {}] {}", record.epic, item.title) != leaf.title
            })
        {
            return Err("invalid-proposal-record".into());
        }
    }
    Ok(())
}

/// Require the exact approved checkpoint and each live leaf before attaching
/// anything. Parent blockers use both number and database id because the
/// GitHub dependency list can also include issues in other repositories.
pub(super) async fn wire_github_record(
    service: &OctocrabGitHubService,
    cancellation: &Cancellation,
    refs: &RecordRefs,
    record: &ProposalRecord,
) -> Result<(), Refusal> {
    let EpicRef::GitHub { repository, number } = &refs.epic else {
        return Err("invalid-epic".into());
    };
    let host = GitHubHost {
        service,
        repository,
        cancellation,
    };
    let forge = super::GitHubEpicForge::new(service, authorization_request("", "", "", true));
    let current = forge
        .read_epic(&refs.epic, cancellation)
        .await
        .map_err(|error| Refusal::forge("read-failed", &error))?;
    if current.state != ItemState::Open {
        return Err("closed-input".into());
    }
    let saved = resume_record(&host, &refs.epic, &record.repository, &current.body).await?;
    if saved.leaves != record.leaves || saved.dependency_edges != record.dependency_edges {
        return Err("stale-proposal-record".into());
    }
    let ids = verified_bindings(&host, record).await?;
    if ids.len() != record.leaves.len() {
        return Err("incomplete-graph-state".into());
    }
    super::wire_epic(&forge, refs, record, cancellation).await?;
    let blockers = service
        .list_blocked_by(cancellation, repository.owner(), repository.name(), *number)
        .await
        .map_err(|error| Refusal::with_detail("graph-read-failed", error.to_string()))?;
    if !ids.iter().all(|pair| {
        blockers
            .iter()
            .any(|row| (row.issue_number(), row.issue_id()) == *pair)
    }) {
        return Err(Refusal::with_detail(
            "incomplete-graph-state",
            "GitHub did not retain every epic blocker. Check the forge's dependency limit.",
        ));
    }
    Ok(())
}

fn on_github<T>(
    values: &std::collections::BTreeMap<String, String>,
    step: impl AsyncFnOnce(&GitHubHost<'_>, &EpicRef) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let repository = super::repository_ref(&values["--repo"]).map_err(|()| "invalid-identity")?;
    let number =
        larch_core::gitlab::parse_iid(&values["--issue"]).map_err(|_| "invalid-identity")?;
    let epic = EpicRef::GitHub {
        repository: repository.clone(),
        number,
    };
    super::with_github_service_policy(
        larch_core::GitHubTransportPolicy::epic(),
        async |service, cancellation| {
            let host = GitHubHost {
                service,
                repository: &repository,
                cancellation,
            };
            Ok(step(&host, &epic).await)
        },
    )
    .map_err(|error| Refusal::with_detail("forge-unavailable", error.into_detail()))?
}

pub fn github_resume(
    values: &std::collections::BTreeMap<String, String>,
    usage: &str,
) -> std::process::ExitCode {
    let outcome = on_github(values, async |host, epic| {
        let forge =
            super::GitHubEpicForge::new(host.service, authorization_request("", "", "", true));
        let current = forge
            .read_epic(epic, host.cancellation)
            .await
            .map_err(|error| Refusal::forge("read-failed", &error))?;
        if current.state != ItemState::Open || !larch_core::is_epic_title(&current.title) {
            return Err("incompatible-epic".into());
        }
        let record = resume_record(host, epic, &values["--repo"], &current.body).await?;
        crate::epic_commands::check_resumed_partition(values, &record)?;
        Ok((epic.clone(), record))
    });
    super::publish_resume(values, outcome, usage)
}

/// A failed first publication leaves no protected record. Only retry it
/// with the original approval and evidence that staging already started.
async fn check_source_snapshot(
    host: &impl ProposalHost,
    epic: &EpicRef,
    before: &larch_core::IssueMutationSnapshot,
    record: &ProposalRecord,
    snapshot: Option<&str>,
    adopted: bool,
) -> Result<(), Refusal> {
    if before.body != record.common_context || larch_core::has_proposal_token(&before.body) {
        return Err("stale-snapshot".into());
    }
    if let Some(path) = snapshot {
        crate::epic_commands::check_conversion_snapshot(path, record, before, adopted)?;
    }
    if before.updated_at != record.expected_updated_at {
        snapshot.ok_or("stale-snapshot")?;
        let plan = preflight(record, &before.body)?;
        let staged = host.comments(epic).await?;
        if !staged
            .values()
            .any(|text| Some(text) == plan.parts().first())
        {
            return Err("stale-snapshot".into());
        }
    }
    Ok(())
}

pub fn github_sync(
    values: &std::collections::BTreeMap<String, String>,
    mode: crate::epic_commands::EpicMutationMode,
    usage: &str,
) -> std::process::ExitCode {
    use crate::epic_commands::{EpicMutationMode, finalize_epic};
    use larch_core::{EpicSourceKind, classify_epic_source, validate_final_epic};
    let outcome = super::load_record(&values["--proposal"])
        .map_err(Refusal::new)
        .and_then(|record| {
            if record.epic != values["--issue"] || record.repository != values["--repo"] {
                return Err("stale-proposal-record".into());
            }
            on_github(values, async |host, epic| {
                let EpicRef::GitHub { repository, number } = epic else {
                    return Err("invalid-epic".into());
                };
                let owner = IssueMutationOwner::new(host.service);
                let before = owner
                    .read_issue_snapshot(repository, *number, host.cancellation)
                    .await
                    .map_err(|error| Refusal::new(error.reason()))?;
                let title = values["--title"].as_str();
                if redact(title).text() != title {
                    return Err("record-not-publishable".into());
                }
                if before.state != GitHubIssueState::Open {
                    return Err("closed-input".into());
                }
                let managed = mode == EpicMutationMode::ManagedPartition;
                let adopted = mode == EpicMutationMode::AdoptedEpic;
                let source =
                    classify_epic_source(&before.title, &before.body, "open", managed, adopted)?;
                let sync = source == EpicSourceKind::Resumable;
                if sync {
                    if title != before.title
                        || mode != EpicMutationMode::Standard
                        || values.contains_key("--snapshot")
                        || description_record(&before.body)?
                            .is_none_or(|text| text.trim().is_empty())
                    {
                        return Err("stale-proposal-record".into());
                    }
                } else {
                    if source.is_adopted() != adopted {
                        return Err("stale-snapshot".into());
                    }
                    check_source_snapshot(
                        host,
                        epic,
                        &before,
                        &record,
                        values.get("--snapshot").map(String::as_str),
                        adopted,
                    )
                    .await?;
                    if adopted
                        && (title != before.title
                            || !crate::epic_commands::adoption_graph_is_unambiguous(
                                host.service,
                                host.cancellation,
                                repository,
                                *number,
                            )
                            .await
                            .map_err(|detail| Refusal::with_detail("incompatible-epic", detail))?)
                    {
                        return Err("incompatible-epic".into());
                    }
                    if managed
                        && !larch_core::MANAGED_PARTITION_PREFIXES.iter().any(|prefix| {
                            before.title.strip_prefix(prefix).is_some_and(|rest| {
                                title.strip_prefix(larch_core::EPIC_PREFIX) == Some(rest)
                            })
                        })
                    {
                        return Err("invalid-epic-conversion".into());
                    }
                    if !managed && larch_core::has_managed_prefix(&before.title) {
                        return Err("protected-body".into());
                    }
                    validate_final_epic(title, larch_core::EPIC_PROPOSAL_MARKER, adopted)?;
                }
                let approved = values.get("--approved-batch").map(String::as_str);
                let body = staged_description(host, epic, &before.body, &record, approved).await?;
                finalize_epic(
                    &owner,
                    host.cancellation,
                    repository,
                    *number,
                    (title, &body, mode),
                    Some(&before),
                )
                .await?;
                Ok(())
            })
        });
    match outcome {
        Ok(()) => {
            larch_core::emit_kv("EPIC_MUTATED", "true");
            std::process::ExitCode::SUCCESS
        }
        Err(refusal) => refusal.exit(usage),
    }
}
