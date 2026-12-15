//! The sole Rust owner for freshness-checked GitLab issue and epic field
//! mutations and for GitLab lifecycle state.
//!
//! An issue and an epic are both work items, addressed by their namespace (a
//! project for an issue, a group for an epic) and `iid`. The owner shares the
//! GitHub owner's contract through `larch_core::issue_mutation`: the same
//! live-mutation authorization gate, request shapes, redaction,
//! compare-and-swap freshness check, protected-body rules, and read-back
//! proof. Two GitLab rules are added on top:
//!
//! - GitLab carries no lifecycle title prefixes. A title with one is refused,
//!   and so are the GitHub-only epic conversion and adoption. Lifecycle
//!   state lives in the work item status, or in labels when the item has no
//!   status widget, and only [`GitLabIssueMutationOwner::set_lifecycle`]
//!   changes it.
//! - No description larch writes may hold a line that GitLab would run as a
//!   quick action.

use super::GitLabClient;
use crate::github::{LiveMutationRequest, authorize_issue_mutation as authorize};
use larch_core::{
    GitHubIssueState, IssueMutationError, IssueMutationField, IssueMutationRequest,
    IssueMutationSnapshot, ProcessCancellation, VerifiedIssueMutation,
    gitlab::{
        GitLabError, GitLabErrorKind, GitLabLabelId, GitLabLifecycle, GitLabLifecycleConfig,
        GitLabNamespacePath, GitLabWorkItem, GitLabWorkItemState, GitLabWorkItemUpdate,
        select_status, unfenced_quick_action_line,
    },
    has_designed_prefix, has_managed_prefix, mutation_postcondition, mutation_would_change,
    redact_issue_mutation_request, same_mutation_identity, snapshot_is_strictly_newer,
    validate_issue_mutation_request, verify_authorized_body_change_for,
};
use std::collections::BTreeSet;

/// A GitLab item snapshot for a freshness-checked mutation.
pub type GitLabMutationSnapshot = IssueMutationSnapshot<GitLabNamespacePath>;
/// A freshness-checked GitLab item mutation.
pub type GitLabMutationRequest = IssueMutationRequest<GitLabNamespacePath>;

/// The proven outcome of a lifecycle change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedLifecycle {
    pub before: GitLabLifecycle,
    pub after: GitLabLifecycle,
    /// The item as read back after the change. A status write can close or
    /// reopen the item, so `after.state` is GitLab's answer, not a guess.
    pub snapshot: GitLabMutationSnapshot,
    /// Whether the change went through the status widget rather than labels.
    pub status_widget: bool,
}

/// Authenticated owner for every GitLab title, description, label, and
/// lifecycle mutation.
pub struct GitLabIssueMutationOwner<'client> {
    client: &'client GitLabClient,
    lifecycle: GitLabLifecycleConfig,
}

impl<'client> GitLabIssueMutationOwner<'client> {
    /// Bind the owner to one GitLab client and the configured lifecycle names.
    #[must_use]
    pub const fn new(client: &'client GitLabClient, lifecycle: GitLabLifecycleConfig) -> Self {
        Self { client, lifecycle }
    }

    /// Read one canonical item snapshot for a later freshness-checked request.
    ///
    /// # Errors
    ///
    /// Returns `read-failed` or `invalid-read-back` when GitLab cannot provide
    /// the exact item with a description, a usable timestamp, and a state.
    pub async fn read_snapshot(
        &self,
        namespace: &GitLabNamespacePath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMutationSnapshot, IssueMutationError> {
        self.read(namespace, iid, cancellation)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    /// Read an item's lifecycle from its status or, without the status widget, its labels.
    ///
    /// # Errors
    ///
    /// Returns `read-failed`, `invalid-read-back`, or `invalid-lifecycle`.
    pub async fn read_lifecycle(
        &self,
        namespace: &GitLabNamespacePath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabLifecycle, IssueMutationError> {
        let (_, item) = self.read(namespace, iid, cancellation).await?;
        self.lifecycle_of(&item)
    }

    /// Apply the exact requested fields and prove their postcondition by read-back.
    ///
    /// # Errors
    ///
    /// Refuses before contacting GitLab when live authorization is missing,
    /// then returns a stable protected-mutation reason for stale, invalid,
    /// unsupported, unredactable, quick-action-bearing, or unverifiable requests.
    pub async fn apply(
        &self,
        cancellation: &dyn ProcessCancellation,
        authorization: &LiveMutationRequest<'_>,
        request: &GitLabMutationRequest,
    ) -> Result<VerifiedIssueMutation<GitLabNamespacePath>, IssueMutationError> {
        authorize(authorization)?;
        validate_issue_mutation_request(request)?;
        refuse_github_only_shape(request)?;
        let _mutation = self.client.mutation_lock.lock().await;
        let (before, item) = self
            .read(&request.repository, request.issue, cancellation)
            .await?;
        if !same_mutation_identity(&before, request) {
            return Err(IssueMutationError::new("stale-identity"));
        }
        let redacted = redact_issue_mutation_request(request)?;
        let managed = self.lifecycle_of(&item)?.is_managed();
        if let Some(labels) = redacted.labels.as_ref()
            && [GitLabLifecycle::Implementing, GitLabLifecycle::Done]
                .into_iter()
                .filter_map(|state| self.lifecycle.label(state))
                .any(|label| labels.contains(label) != before.labels.contains(label))
        {
            return Err(IssueMutationError::new("lifecycle-label"));
        }
        let body = verify_authorized_body_change_for(request, &redacted, &before, managed)?;
        if body
            .as_deref()
            .is_some_and(|body| unfenced_quick_action_line(body).is_some())
        {
            return Err(IssueMutationError::new("quick-action-line"));
        }
        if !mutation_would_change(&before, &redacted, body.as_deref()) {
            return Ok(VerifiedIssueMutation {
                before: before.clone(),
                after: before,
                fields: redacted.fields.clone(),
            });
        }
        let mut update = GitLabWorkItemUpdate::new(item.id);
        if redacted.fields.contains(&IssueMutationField::Title) {
            update.title.clone_from(&redacted.title);
        }
        update.description = body.clone();
        if let Some(labels) = redacted.labels.as_ref() {
            let (add, remove) = self
                .label_ids(
                    &request.repository,
                    &item,
                    &before.labels,
                    labels,
                    cancellation,
                )
                .await?;
            update.add_labels = add;
            update.remove_labels = remove;
        }
        if let Err(error) = self.client.update_work_item(&update, cancellation).await {
            let after = self
                .read_snapshot(&redacted.repository, redacted.issue, cancellation)
                .await?;
            if snapshot_is_strictly_newer(&before, &after)
                && mutation_postcondition(&before, &after, &redacted, body.as_deref())
            {
                return Ok(VerifiedIssueMutation {
                    before,
                    after,
                    fields: redacted.fields,
                });
            }
            return Err(write_refusal(&error));
        }
        let after = self
            .read_snapshot(&redacted.repository, redacted.issue, cancellation)
            .await?;
        if !snapshot_is_strictly_newer(&before, &after) {
            return Err(IssueMutationError::new("non-fresh-read-back"));
        }
        if !mutation_postcondition(&before, &after, &redacted, body.as_deref()) {
            return Err(IssueMutationError::new("postcondition-failed"));
        }
        Ok(VerifiedIssueMutation {
            before,
            after,
            fields: redacted.fields,
        })
    }

    /// Move an item to `target` through its status widget, or through the
    /// configured labels when it has none, and read the item back.
    ///
    /// `expected` is the snapshot the caller decided on; a newer item is
    /// refused as stale. The status is selected by its configured name from
    /// the statuses the item's top-level group lists.
    ///
    /// GitHub claims an issue in one write: the `[IMPLEMENTING] ` title and
    /// the implementation lease together. On GitLab that is two writes, the
    /// lease body through [`Self::apply`] first and then this status change,
    /// because a managed item's body only takes a lease it already carries.
    ///
    /// # Errors
    ///
    /// Refuses before contacting GitLab when live authorization is missing;
    /// returns `stale-identity`, `invalid-lifecycle`, `unknown-status`,
    /// `unknown-label`, `unsupported-field`, `write-failed`, or
    /// `postcondition-failed`.
    pub async fn set_lifecycle(
        &self,
        cancellation: &dyn ProcessCancellation,
        authorization: &LiveMutationRequest<'_>,
        expected: &GitLabMutationSnapshot,
        target: GitLabLifecycle,
    ) -> Result<VerifiedLifecycle, IssueMutationError> {
        authorize(authorization)?;
        let _mutation = self.client.mutation_lock.lock().await;
        let namespace = &expected.repository;
        let (before, item) = self.read(namespace, expected.issue, cancellation).await?;
        if before.updated_at != expected.updated_at || before.state != expected.state {
            return Err(IssueMutationError::new("stale-identity"));
        }
        let current = self.lifecycle_of(&item)?;
        if current == target {
            return Ok(VerifiedLifecycle {
                before: current,
                after: current,
                snapshot: before,
                status_widget: item.has_status_widget,
            });
        }
        let mut update = GitLabWorkItemUpdate::new(item.id);
        let mut expected_labels = before.labels.clone();
        if item.has_status_widget {
            let statuses = self
                .client
                .work_item_statuses(namespace, cancellation)
                .await
                .map_err(|error| gitlab_error("read-failed", &error))?;
            let status = select_status(&statuses, self.lifecycle.status(target))
                .map_err(|_| IssueMutationError::new("unknown-status"))?;
            update.status = Some(status.id.clone());
        } else {
            let (add, remove) = self.lifecycle.label_changes(&before.labels, target);
            let mut wanted = before.labels.clone();
            wanted.extend(add);
            for label in &remove {
                wanted.remove(label);
            }
            let (add, remove) = self
                .label_ids(namespace, &item, &before.labels, &wanted, cancellation)
                .await?;
            update.add_labels = add;
            update.remove_labels = remove;
            expected_labels = wanted;
        }
        let written = self.client.update_work_item(&update, cancellation).await;
        let (after, after_item) = self.read(namespace, expected.issue, cancellation).await?;
        let reached = self.lifecycle_of(&after_item)?;
        let proven = reached == target
            && snapshot_is_strictly_newer(&before, &after)
            && after.title == before.title
            && after.body == before.body
            && after.labels == expected_labels;
        match (proven, written) {
            (true, _) => Ok(VerifiedLifecycle {
                before: current,
                after: reached,
                snapshot: after,
                status_widget: item.has_status_widget,
            }),
            (false, Err(_)) => Err(IssueMutationError::new("write-failed")),
            (false, Ok(_)) => Err(IssueMutationError::new("postcondition-failed")),
        }
    }

    async fn read(
        &self,
        namespace: &GitLabNamespacePath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(GitLabMutationSnapshot, GitLabWorkItem), IssueMutationError> {
        if iid == 0 {
            return Err(IssueMutationError::new("invalid-identity"));
        }
        let item = self
            .client
            .work_item(namespace, iid, cancellation)
            .await
            .map_err(|error| gitlab_error("read-failed", &error))?;
        let state = match item.state {
            GitLabWorkItemState::Open => GitHubIssueState::Open,
            GitLabWorkItemState::Closed => GitHubIssueState::Closed,
            GitLabWorkItemState::Other(_) => {
                return Err(IssueMutationError::new("invalid-read-back"));
            }
        };
        let Some(body) = item.description.clone() else {
            return Err(IssueMutationError::new("invalid-read-back"));
        };
        if item.iid != iid || larch_core::timestamp::parse_rfc3339(&item.updated_at).is_none() {
            return Err(IssueMutationError::new("invalid-read-back"));
        }
        let snapshot = IssueMutationSnapshot {
            repository: namespace.clone(),
            issue: iid,
            title: item.title.clone(),
            body,
            labels: item
                .labels
                .iter()
                .flatten()
                .map(|label| label.title.clone())
                .collect(),
            state,
            updated_at: item.updated_at.clone(),
        };
        Ok((snapshot, item))
    }

    fn lifecycle_of(&self, item: &GitLabWorkItem) -> Result<GitLabLifecycle, IssueMutationError> {
        self.lifecycle
            .lifecycle_of(item)
            .map_err(|_| IssueMutationError::new("invalid-lifecycle"))
    }

    /// Resolve the label ids that turn `current` into `wanted`, before any write.
    async fn label_ids(
        &self,
        namespace: &GitLabNamespacePath,
        item: &GitLabWorkItem,
        current: &BTreeSet<String>,
        wanted: &BTreeSet<String>,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(Vec<GitLabLabelId>, Vec<GitLabLabelId>), IssueMutationError> {
        let Some(present) = item.labels.as_ref() else {
            return Err(IssueMutationError::new("unsupported-field"));
        };
        let remove = present
            .iter()
            .filter(|label| !wanted.contains(&label.title))
            .map(|label| label.id.clone())
            .collect();
        let mut add = Vec::new();
        for title in wanted.difference(current) {
            let label = self
                .client
                .namespace_label(namespace, title, cancellation)
                .await
                .map_err(|error| gitlab_error("read-failed", &error))?
                .ok_or_else(|| IssueMutationError::new("unknown-label"))?;
            add.push(label.id);
        }
        Ok((add, remove))
    }
}

/// Refuse the request shapes GitLab does not support.
///
/// GitLab carries lifecycle state in statuses and labels, never in a title
/// prefix, and its epics are group work items created through the epic
/// interface rather than converted from an issue title.
fn refuse_github_only_shape(request: &GitLabMutationRequest) -> Result<(), IssueMutationError> {
    if request.fields.contains(&IssueMutationField::EpicConversion)
        || request.fields.contains(&IssueMutationField::EpicAdoption)
    {
        return Err(IssueMutationError::new("unsupported-transition"));
    }
    request
        .title
        .as_deref()
        .map_or(Ok(()), refuse_github_only_title)
}

/// Refuse a title that carries a GitHub lifecycle prefix.
fn refuse_github_only_title(title: &str) -> Result<(), IssueMutationError> {
    if has_managed_prefix(title) || has_designed_prefix(title) {
        Err(IssueMutationError::new("lifecycle-title-prefix"))
    } else {
        Ok(())
    }
}

/// The refusal of a work-item write that the read-back shows did not land,
/// marked denied when GitLab refused the caller's rights, and unreachable
/// when the write never reached GitLab. GitLab's GraphQL answers a write the
/// caller may not make as "does not exist or you don't have permission", and
/// the item was read just before.
const fn write_refusal(error: &GitLabError) -> IssueMutationError {
    if matches!(error.kind(), GitLabErrorKind::Transport) && error.status().is_none() {
        IssueMutationError::unreachable("write-failed")
    } else if matches!(
        error.kind(),
        GitLabErrorKind::Credential
            | GitLabErrorKind::InsufficientScope
            | GitLabErrorKind::NoPermission
            | GitLabErrorKind::NotFoundOrNoAccess
    ) {
        IssueMutationError::denied("write-failed")
    } else {
        IssueMutationError::new("write-failed")
    }
}

/// Keep the stable reason and mark a failure that never reached GitLab.
const fn gitlab_error(reason: &'static str, error: &GitLabError) -> IssueMutationError {
    if matches!(error.kind(), GitLabErrorKind::Transport) && error.status().is_none() {
        IssueMutationError::unreachable(reason)
    } else {
        IssueMutationError::new(reason)
    }
}

mod filing;
#[cfg(test)]
mod tests;

pub use filing::GitLabIssueCreateRequest;
