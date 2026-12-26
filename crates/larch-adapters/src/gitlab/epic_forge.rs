//! The GitLab [`EpicForge`], built on the typed GitLab adapter operations.
//!
//! An epic is a group-level work item. Its children are reached through the
//! hierarchy widget, blocking between leaves uses linked items, and the epic
//! is never blocked by its leaves: [`require_closable`] guards the close.

use super::GitLabClient;
use crate::github::{DependencyTargetCheck, dependency_target_is_security_sensitive};
use larch_core::{
    ProcessCancellation,
    epic_forge::{
        Epic, EpicCapabilities, EpicChildren, EpicForgeError, EpicForgeErrorKind, EpicLeaf,
        EpicMutation, ForgeProject, ItemCloser, ItemState, LinkedItem, require_closable,
        wrong_forge,
    },
    forge::{EpicChildRef, EpicRef},
    gitlab::{
        GitLabCloser, GitLabIssueLinkType, GitLabLifecycleConfig, GitLabLinkedWorkItem,
        GitLabNamespacePath, GitLabProjectPath, GitLabReference, GitLabState,
        GitLabStateEventInput, GitLabWorkItem, GitLabWorkItemId, GitLabWorkItemState,
        GitLabWorkItemType, GitLabWorkItemUpdate, parse_iid,
    },
    is_protected_dependency_target, redact_issue_text_outbound,
};

/// The GitLab epic forge over one client.
pub struct GitLabEpicForge<'a> {
    client: &'a GitLabClient,
    group: Option<GitLabNamespacePath>,
    lifecycle: Option<GitLabLifecycleConfig>,
    target_check: DependencyTargetCheck,
}

impl<'a> GitLabEpicForge<'a> {
    /// A forge whose epics live in each project's immediate parent group.
    #[must_use]
    pub const fn new(client: &'a GitLabClient) -> Self {
        Self {
            client,
            group: None,
            lifecycle: None,
            target_check: DependencyTargetCheck::SkipKeywordTriage,
        }
    }

    /// Bind the configured lifecycle names, which every checked blocker write
    /// reads its target by. A forge without them refuses such a write.
    #[must_use]
    pub fn with_lifecycle(mut self, lifecycle: GitLabLifecycleConfig) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    /// Recheck the target of a blocker write as `target_check` says.
    #[must_use]
    pub const fn with_target_check(mut self, target_check: DependencyTargetCheck) -> Self {
        self.target_check = target_check;
        self
    }

    /// Refuse a blocker write whose target is protected, by the policy GitHub's
    /// dependency writes apply. The lifecycle is the configured status where
    /// the item has the status widget, and the configured labels otherwise.
    /// The evidence must be complete and must be of `leaf_id`, the item the
    /// write names.
    async fn check_target(
        &self,
        leaf: &EpicChildRef,
        leaf_id: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), EpicForgeError> {
        if self.target_check == DependencyTargetCheck::OwnTarget {
            return Ok(());
        }
        let refuse = |detail: &str| {
            Err(EpicForgeError::new(
                EpicForgeErrorKind::Conflict,
                format!("{leaf} {detail}"),
            ))
        };
        let Some(lifecycle) = &self.lifecycle else {
            return refuse("has no configured lifecycle to check");
        };
        let (project, iid) = child_parts(leaf)?;
        let item = self
            .client
            .work_item(project.as_namespace(), iid, cancellation)
            .await?;
        if item.id != leaf_id || item.iid != iid {
            return refuse("was answered with another work item");
        }
        if let Some(gap) = item.evidence_gap {
            return refuse(&format!("cannot be checked: {gap}"));
        }
        if item.title.is_empty() {
            return refuse("has no readable title");
        }
        let status = item.status.as_ref().map_or("", |status| status.name.trim());
        if item.has_status_widget && status.is_empty() {
            return refuse("has no readable status");
        }
        let Ok(state) = lifecycle.lifecycle_of(&item) else {
            return refuse("carries both lifecycle labels");
        };
        let (Some(body), Some(labels)) = (&item.description, &item.labels) else {
            return refuse("has no readable description or labels");
        };
        let labels: Vec<String> = labels.iter().map(|label| label.title.clone()).collect();
        if state.is_managed()
            || is_protected_dependency_target(
                item.state == GitLabWorkItemState::Open,
                &labels,
                &item.title,
                body,
            )
        {
            return refuse("is protected from dependency changes");
        }
        if self.target_check == DependencyTargetCheck::Enforce {
            let notes = self.client.issue_notes(project, iid, cancellation).await?;
            if dependency_target_is_security_sensitive(
                &labels,
                [item.title.as_str(), body.as_str()]
                    .into_iter()
                    .chain(notes.iter().map(|note| note.body.as_str())),
            ) {
                return refuse("is security-sensitive");
            }
        }
        Ok(())
    }

    /// A forge whose epics live in `group` instead, so the capability probe
    /// and epic creation use it and never ask for the project's own group.
    #[must_use]
    pub fn in_group(mut self, group: GitLabNamespacePath) -> Self {
        self.group = Some(group);
        self
    }

    async fn epic_item(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabWorkItem, EpicForgeError> {
        let (group, iid) = epic_parts(epic)?;
        let item = self.client.work_item(group, iid, cancellation).await?;
        if item.work_item_type == GitLabWorkItemType::Epic {
            Ok(item)
        } else {
            Err(EpicForgeError::new(
                EpicForgeErrorKind::NotAnEpic,
                epic.to_string(),
            ))
        }
    }

    async fn group(
        &self,
        project: &ForgeProject,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabNamespacePath, EpicForgeError> {
        let ForgeProject::GitLab(path) = project else {
            return Err(wrong_forge(project));
        };
        if let Some(group) = &self.group {
            return Ok(group.clone());
        }
        Ok(self.client.project_group(path, cancellation).await?)
    }

    async fn probe(
        &self,
        project: &ForgeProject,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicCapabilities, EpicForgeError> {
        let group = self.group(project, cancellation).await?;
        let capabilities = self.client.epic_capabilities(&group, cancellation).await?;
        Ok(EpicCapabilities {
            epics: capabilities.epics,
            blocking_links: capabilities.blocking_links,
        })
    }

    async fn read(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Epic, EpicForgeError> {
        let item = self.epic_item(epic, cancellation).await?;
        Ok(epic_from(epic.clone(), item))
    }

    async fn children(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicChildren, EpicForgeError> {
        let item = self.epic_item(epic, cancellation).await?;
        let mut children = EpicChildren::default();
        for child in self
            .client
            .work_item_children(item.id, cancellation)
            .await?
        {
            match child.work_item_type {
                GitLabWorkItemType::Epic => {
                    children
                        .nested_epics
                        .push(epic_reference(&child.reference)?);
                }
                GitLabWorkItemType::Issue => {
                    let reference = child_reference(&child.reference)?;
                    let blockers = self
                        .client
                        .linked_items(child.id, cancellation)
                        .await?
                        .into_iter()
                        .filter(|link| link.link_type == GitLabIssueLinkType::IsBlockedBy)
                        .map(|link| blocker(&reference, link))
                        .collect::<Result<_, _>>()?;
                    children.leaves.push(EpicLeaf {
                        reference,
                        state: item_state(&child.state),
                        blockers,
                    });
                }
                other => {
                    return Err(EpicForgeError::new(
                        EpicForgeErrorKind::MalformedResponse,
                        format!("{epic} has a child of unsupported type {}", other.as_wire()),
                    ));
                }
            }
        }
        Ok(children)
    }

    async fn create(
        &self,
        project: &ForgeProject,
        title: &str,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Epic, EpicForgeError> {
        // No capability probe first: a group without epics lists no Epic work
        // item type, so the create fails as unavailable on every supported version.
        let group = self.group(project, cancellation).await?;
        let redact = |text: &str| {
            redact_issue_text_outbound(text).map_err(|error| {
                EpicForgeError::new(EpicForgeErrorKind::Rejected, error.to_string())
            })
        };
        let item = self
            .client
            .create_group_epic(&group, &redact(title)?, &redact(body)?, cancellation)
            .await?;
        let epic = EpicRef::GitLab {
            group,
            iid: item.iid,
        };
        Ok(epic_from(epic, item))
    }

    async fn attach(
        &self,
        epic: &EpicRef,
        child: &EpicChildRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicMutation, EpicForgeError> {
        let (project, iid) = child_parts(child)?;
        let parent = self.epic_item(epic, cancellation).await?;
        let item = self
            .client
            .work_item(project.as_namespace(), iid, cancellation)
            .await?;
        match item.work_item_type {
            GitLabWorkItemType::Issue => {}
            GitLabWorkItemType::Epic => {
                return Err(EpicForgeError::new(
                    EpicForgeErrorKind::NestedEpic,
                    format!("{child} is an epic"),
                ));
            }
            _ => {
                return Err(EpicForgeError::new(
                    EpicForgeErrorKind::InvalidInput,
                    format!("{child} is not an issue"),
                ));
            }
        }
        match item.parent {
            Some(current) if current == parent.id => {
                return Ok(EpicMutation::AlreadyInDesiredState);
            }
            Some(_) => {
                return Err(EpicForgeError::new(
                    EpicForgeErrorKind::ChildOfAnotherEpic,
                    format!("{child} belongs to another epic"),
                ));
            }
            None => {}
        }
        let mut update = GitLabWorkItemUpdate::new(item.id);
        update.parent = Some(Some(parent.id));
        let updated = self.client.update_work_item(&update, cancellation).await?;
        proven(updated.parent == Some(parent.id), child)
    }

    async fn blocker_link(
        &self,
        leaf: GitLabWorkItemId,
        blocker: GitLabWorkItemId,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<GitLabIssueLinkType>, EpicForgeError> {
        Ok(self
            .client
            .linked_items(leaf, cancellation)
            .await?
            .into_iter()
            .find(|link| {
                link.work_item
                    .as_ref()
                    .is_some_and(|item| item.id == blocker)
            })
            .map(|link| link.link_type))
    }

    async fn set_blocker(
        &self,
        leaf: &EpicChildRef,
        blocker: &EpicChildRef,
        present: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicMutation, EpicForgeError> {
        let (leaf_project, leaf_number) = child_parts(leaf)?;
        let (blocker_project, blocker_number) = child_parts(blocker)?;
        let leaf_id = self
            .client
            .issue_work_item_id(leaf_project, leaf_number, cancellation)
            .await?;
        let blocker_id = self
            .client
            .issue_work_item_id(blocker_project, blocker_number, cancellation)
            .await?;
        let blocking = Some(GitLabIssueLinkType::IsBlockedBy);
        let current = self.blocker_link(leaf_id, blocker_id, cancellation).await?;
        if (current == blocking) == present {
            return Ok(EpicMutation::AlreadyInDesiredState);
        }
        if present {
            if let Some(other) = current {
                return Err(EpicForgeError::new(
                    EpicForgeErrorKind::Conflict,
                    format!(
                        "{leaf} is already linked to {blocker} as {}",
                        other.as_wire()
                    ),
                ));
            }
            self.check_target(leaf, leaf_id, cancellation).await?;
            self.client
                .add_linked_items(
                    leaf_id,
                    &[blocker_id],
                    &GitLabIssueLinkType::IsBlockedBy,
                    cancellation,
                )
                .await?;
        } else {
            self.check_target(leaf, leaf_id, cancellation).await?;
            self.client
                .remove_linked_items(leaf_id, &[blocker_id], cancellation)
                .await?;
        }
        let after = self.blocker_link(leaf_id, blocker_id, cancellation).await?;
        proven((after == blocking) == present, leaf)
    }

    async fn close(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicMutation, EpicForgeError> {
        let item = self.epic_item(epic, cancellation).await?;
        if item.state != GitLabWorkItemState::Open {
            return Ok(EpicMutation::AlreadyInDesiredState);
        }
        require_closable(&self.children(epic, cancellation).await?)?;
        let mut update = GitLabWorkItemUpdate::new(item.id);
        update.state_event = Some(GitLabStateEventInput::Close);
        let updated = self.client.update_work_item(&update, cancellation).await?;
        proven(updated.state == GitLabWorkItemState::Closed, epic)
    }

    async fn closer(
        &self,
        item: &EpicChildRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<ItemCloser>, EpicForgeError> {
        let (project, iid) = child_parts(item)?;
        if self.client.issue(project, iid, cancellation).await?.state != GitLabState::Closed {
            return Ok(None);
        }
        let events = self
            .client
            .issue_state_events(project, iid, cancellation)
            .await?;
        Ok(Some(
            match events
                .iter()
                .rev()
                .find_map(larch_core::gitlab::GitLabStateEvent::closer)
            {
                Some(GitLabCloser::MergeRequest { global_id }) => ItemCloser::ChangeRequest {
                    reference: global_id,
                },
                Some(GitLabCloser::Commit { sha }) => ItemCloser::Commit { sha },
                Some(GitLabCloser::Person) | None => ItemCloser::Other,
            },
        ))
    }
}

larch_core::impl_epic_forge!(GitLabEpicForge<'_>);

fn epic_parts(epic: &EpicRef) -> Result<(&GitLabNamespacePath, u64), EpicForgeError> {
    match epic {
        EpicRef::GitLab { group, iid } => Ok((group, *iid)),
        EpicRef::GitHub { .. } => Err(wrong_forge(epic)),
    }
}

fn child_parts(child: &EpicChildRef) -> Result<(&GitLabProjectPath, u64), EpicForgeError> {
    match child {
        EpicChildRef::GitLab { project, iid } => Ok((project, *iid)),
        EpicChildRef::GitHub { .. } => Err(wrong_forge(child)),
    }
}

fn epic_from(reference: EpicRef, item: GitLabWorkItem) -> Epic {
    Epic {
        reference,
        title: item.title,
        body: item.description.unwrap_or_default(),
        state: item_state(&item.state),
    }
}

/// Treat any state but `OPEN` as closed, so an unknown state never reads as open work.
fn item_state(state: &GitLabWorkItemState) -> ItemState {
    if *state == GitLabWorkItemState::Open {
        ItemState::Open
    } else {
        ItemState::Closed
    }
}

fn malformed_reference(reference: &str) -> EpicForgeError {
    EpicForgeError::new(
        EpicForgeErrorKind::MalformedResponse,
        format!("GitLab returned an unusable reference `{reference}`"),
    )
}

/// Parse a child issue's full reference, `group/sub/project#iid`.
fn child_reference(reference: &str) -> Result<EpicChildRef, EpicForgeError> {
    match GitLabReference::parse(reference) {
        Ok(GitLabReference::Issue { project, iid }) => Ok(EpicChildRef::GitLab { project, iid }),
        _ => Err(malformed_reference(reference)),
    }
}

/// Parse a child epic's full reference, `group/sub&iid` (or `group/sub#iid`,
/// the form some GitLab versions give group work items).
fn epic_reference(reference: &str) -> Result<EpicRef, EpicForgeError> {
    reference
        .rsplit_once('&')
        .or_else(|| reference.rsplit_once('#'))
        .and_then(|(group, iid)| {
            Some(EpicRef::GitLab {
                group: GitLabNamespacePath::parse(group).ok()?,
                iid: parse_iid(iid).ok()?,
            })
        })
        .ok_or_else(|| malformed_reference(reference))
}

fn blocker(leaf: &EpicChildRef, link: GitLabLinkedWorkItem) -> Result<LinkedItem, EpicForgeError> {
    let item = link.work_item.ok_or_else(|| {
        EpicForgeError::new(
            EpicForgeErrorKind::Permission,
            format!("a blocker of {leaf} is hidden from this credential"),
        )
    })?;
    if item.work_item_type != GitLabWorkItemType::Issue {
        return Err(EpicForgeError::new(
            EpicForgeErrorKind::Unavailable,
            format!(
                "{leaf} is blocked by {} of type {}; larch supports only issues as blockers",
                item.reference,
                item.work_item_type.as_wire()
            ),
        ));
    }
    Ok(LinkedItem {
        reference: child_reference(&item.reference)?,
        state: item_state(&item.state),
    })
}

fn proven(holds: bool, what: &impl std::fmt::Display) -> Result<EpicMutation, EpicForgeError> {
    if holds {
        Ok(EpicMutation::Applied)
    } else {
        Err(EpicForgeError::new(
            EpicForgeErrorKind::Ambiguous,
            format!("GitLab did not read back the change to {what}"),
        ))
    }
}

#[cfg(test)]
mod tests;
