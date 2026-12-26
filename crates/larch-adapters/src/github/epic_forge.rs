//! The GitHub [`EpicForge`]: a thin wrapper over the existing typed GitHub
//! operations.
//!
//! An epic is a repository issue titled `[EPIC] <title>` (or a legacy
//! `[UMBRELLA]` form). Its children are native sub-issues, and each child also
//! blocks the epic, as `/epic` already requires.
//! Creation and closing go through [`IssueMutationOwner`], the centralized
//! issue-mutation owner.

use super::{
    DependencyEdge, DependencyMutation, DependencyTargetCheck, GitHubOperationError,
    IssueMutationOwner, LiveMutationRequest, OctocrabGitHubService, SubIssueEdge,
};
use larch_core::{
    EPIC_PREFIX, GitHubCloseReason, GitHubIssue, GitHubIssueState, GitHubOperationErrorKind,
    GitHubRepositoryRef, GitHubService, IssueCreateRequest, IssueMutationError,
    ProcessCancellation,
    epic_forge::{
        Epic, EpicCapabilities, EpicChildren, EpicForgeError, EpicForgeErrorKind, EpicLeaf,
        EpicMutation, ForgeProject, ItemCloser, ItemState, LinkedItem, require_closable,
        wrong_forge,
    },
    forge::{EpicChildRef, EpicRef},
    is_controlling_epic_title,
};
use std::collections::BTreeSet;

/// The GitHub epic forge, bound to one service and one mutation authorization.
pub struct GitHubEpicForge<'a> {
    service: &'a OctocrabGitHubService,
    authorization: LiveMutationRequest<'a>,
}

impl<'a> GitHubEpicForge<'a> {
    #[must_use]
    pub const fn new(
        service: &'a OctocrabGitHubService,
        authorization: LiveMutationRequest<'a>,
    ) -> Self {
        Self {
            service,
            authorization,
        }
    }

    /// GitHub offers native sub-issues and blocked-by dependencies; an
    /// unavailable API still fails as `Unavailable` on first use.
    #[allow(clippy::unused_self)] // `impl_epic_forge!` calls every operation as a method.
    fn probe(
        &self,
        project: &ForgeProject,
        _cancellation: &dyn ProcessCancellation,
    ) -> std::future::Ready<Result<EpicCapabilities, EpicForgeError>> {
        std::future::ready(match project {
            ForgeProject::GitHub(_) => Ok(EpicCapabilities {
                epics: true,
                blocking_links: true,
            }),
            ForgeProject::GitLab(_) => Err(wrong_forge(project)),
        })
    }

    async fn epic_issue(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(GitHubRepositoryRef, GitHubIssue), EpicForgeError> {
        let (repository, number) = epic_parts(epic)?;
        let issue = self.service.issue(repository, number, cancellation).await?;
        if issue.is_pull_request || !is_controlling_epic_title(&issue.title) {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::NotAnEpic,
                epic.to_string(),
            ));
        }
        Ok((repository.clone(), issue))
    }

    async fn children(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicChildren, EpicForgeError> {
        let (repository, parent) = self.epic_issue(epic, cancellation).await?;
        let references = self
            .service
            .list_sub_issues(
                cancellation,
                repository.owner(),
                repository.name(),
                parent.number,
            )
            .await?;
        let mut children = EpicChildren::default();
        for reference in references {
            let number = reference.issue_number();
            let issue = self
                .service
                .issue(&repository, number, cancellation)
                .await?;
            if issue.id != reference.issue_id() || issue.is_pull_request {
                return Err(EpicForgeError::new(
                    EpicForgeErrorKind::MalformedResponse,
                    format!("sub-issue #{number} is not an issue of {epic}'s repository"),
                ));
            }
            if is_controlling_epic_title(&issue.title) {
                children.nested_epics.push(EpicRef::GitHub {
                    repository: repository.clone(),
                    number,
                });
                continue;
            }
            let blockers = self.blockers(&repository, number, cancellation).await?;
            children.leaves.push(EpicLeaf {
                reference: EpicChildRef::GitHub {
                    repository: repository.clone(),
                    number,
                },
                state: item_state(issue.state),
                blockers,
            });
        }
        Ok(children)
    }

    /// Read a leaf's blockers. The dependency list names no repository, so
    /// each blocker is read back by number and must have the listed id: a
    /// blocker in another repository fails closed instead of being mislabeled.
    async fn blockers(
        &self,
        repository: &GitHubRepositoryRef,
        leaf: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<LinkedItem>, EpicForgeError> {
        let mut blockers = Vec::new();
        for blocker in self
            .service
            .list_blocked_by(cancellation, repository.owner(), repository.name(), leaf)
            .await?
        {
            let number = blocker.issue_number();
            let same_repository = match self.service.issue(repository, number, cancellation).await {
                Ok(issue) => issue.id == blocker.issue_id(),
                Err(error) if error.kind() == GitHubOperationErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            if !same_repository {
                return Err(EpicForgeError::new(
                    EpicForgeErrorKind::Unavailable,
                    format!(
                        "a blocker of #{leaf} is in another repository; larch supports only \
                         blockers in the leaf's repository on GitHub"
                    ),
                ));
            }
            blockers.push(LinkedItem {
                reference: EpicChildRef::GitHub {
                    repository: repository.clone(),
                    number,
                },
                state: if blocker.is_open() {
                    ItemState::Open
                } else {
                    ItemState::Closed
                },
            });
        }
        Ok(blockers)
    }

    async fn create(
        &self,
        project: &ForgeProject,
        title: &str,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Epic, EpicForgeError> {
        let ForgeProject::GitHub(repository) = project else {
            return Err(wrong_forge(project));
        };
        if title.trim().is_empty() {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::InvalidInput,
                "an epic title must not be empty",
            ));
        }
        let request = IssueCreateRequest {
            repository: repository.clone(),
            title: format!("{EPIC_PREFIX}{title}"),
            body: body.to_owned(),
            assign_authenticated_user: false,
            labels: Vec::new(),
        };
        let created = IssueMutationOwner::new(self.service)
            .create(cancellation, &self.authorization, &request)
            .await
            .map_err(|failure| {
                let kind = if failure.orphan.is_some() {
                    EpicForgeErrorKind::Ambiguous
                } else {
                    mutation_kind(failure.error)
                };
                EpicForgeError::new(kind, failure.message())
            })?;
        let epic = EpicRef::GitHub {
            repository: repository.clone(),
            number: created.number,
        };
        self.read(&epic, cancellation).await
    }

    async fn read(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Epic, EpicForgeError> {
        let (_, issue) = self.epic_issue(epic, cancellation).await?;
        Ok(Epic {
            reference: epic.clone(),
            title: issue.title,
            body: issue.body,
            state: item_state(issue.state),
        })
    }

    async fn attach(
        &self,
        epic: &EpicRef,
        child: &EpicChildRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicMutation, EpicForgeError> {
        let (child_repository, child_number) = child_parts(child)?;
        let (repository, parent) = self.epic_issue(epic, cancellation).await?;
        if child_repository != &repository {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::InvalidInput,
                format!("{child} is not in the repository of {epic}"),
            ));
        }
        let issue = self
            .service
            .issue(&repository, child_number, cancellation)
            .await?;
        if issue.is_pull_request {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::InvalidInput,
                format!("{child} is a pull request"),
            ));
        }
        if is_controlling_epic_title(&issue.title) {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::NestedEpic,
                format!("{child} is an epic"),
            ));
        }
        if let Some(current) = self
            .service
            .parent_issue(
                cancellation,
                child_repository.owner(),
                child_repository.name(),
                child_number,
            )
            .await?
            && current.issue_id() != parent.id
        {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::ChildOfAnotherEpic,
                format!("{child} belongs to another epic"),
            ));
        }
        let sub_issue = self
            .service
            .add_sub_issue(
                cancellation,
                &self.authorization,
                SubIssueEdge {
                    owner: repository.owner(),
                    repo: repository.name(),
                    parent_issue: parent.number,
                    sub_issue_id: issue.id,
                },
            )
            .await?
            .outcome();
        let blocks_parent = self
            .service
            .add_blocked_by(
                cancellation,
                &self.authorization,
                // The epic is the caller's own: it is under implementation or
                // done when it gains a leaf, and this edge only gates its close.
                DependencyEdge {
                    target_check: DependencyTargetCheck::OwnTarget,
                    ..dependency_edge(&repository, parent.number, issue.id)
                },
            )
            .await?
            .outcome();
        Ok(
            if sub_issue == DependencyMutation::Applied
                || blocks_parent == DependencyMutation::Applied
            {
                EpicMutation::Applied
            } else {
                EpicMutation::AlreadyInDesiredState
            },
        )
    }

    async fn set_blocker(
        &self,
        leaf: &EpicChildRef,
        blocker: &EpicChildRef,
        present: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicMutation, EpicForgeError> {
        let (repository, leaf_number) = child_parts(leaf)?;
        let (blocker_repository, blocker_number) = child_parts(blocker)?;
        if blocker_repository != repository {
            return Err(EpicForgeError::new(
                EpicForgeErrorKind::InvalidInput,
                format!("{blocker} is not in the repository of {leaf}"),
            ));
        }
        let blocker_id = self
            .service
            .issue(repository, blocker_number, cancellation)
            .await?
            .id;
        let edge = dependency_edge(repository, leaf_number, blocker_id);
        let receipt = if present {
            self.service
                .add_blocked_by(cancellation, &self.authorization, edge)
                .await
        } else {
            self.service
                .remove_blocked_by(cancellation, &self.authorization, edge)
                .await
        }?;
        Ok(mutation(receipt.outcome()))
    }

    async fn close(
        &self,
        epic: &EpicRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicMutation, EpicForgeError> {
        let (repository, issue) = self.epic_issue(epic, cancellation).await?;
        if issue.state != GitHubIssueState::Open {
            return Ok(EpicMutation::AlreadyInDesiredState);
        }
        require_closable(&self.children(epic, cancellation).await?)?;
        IssueMutationOwner::new(self.service)
            .close_with_comment(
                cancellation,
                &self.authorization,
                &repository,
                issue.number,
                GitHubCloseReason::Completed,
                None,
            )
            .await
            .map_err(|error| EpicForgeError::new(mutation_kind(error), error.to_string()))?;
        Ok(EpicMutation::Applied)
    }

    async fn closer(
        &self,
        item: &EpicChildRef,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<ItemCloser>, EpicForgeError> {
        let (repository, number) = child_parts(item)?;
        let issue = self.service.issue(repository, number, cancellation).await?;
        if issue.state == GitHubIssueState::Open {
            return Ok(None);
        }
        // Only a merged pull request closes an issue: GitHub lists an open
        // one with a closing keyword among the references too.
        let references = self
            .service
            .issue_merged_closure_references(
                cancellation,
                repository.owner(),
                repository.name(),
                &BTreeSet::from([number]),
            )
            .await?;
        Ok(Some(
            references
                .get(&number)
                .and_then(|urls| urls.first())
                .map_or(ItemCloser::Other, |url| ItemCloser::ChangeRequest {
                    reference: url.clone(),
                }),
        ))
    }
}

larch_core::impl_epic_forge!(GitHubEpicForge<'_>);

fn epic_parts(epic: &EpicRef) -> Result<(&GitHubRepositoryRef, u64), EpicForgeError> {
    match epic {
        EpicRef::GitHub { repository, number } => Ok((repository, *number)),
        EpicRef::GitLab { .. } => Err(wrong_forge(epic)),
    }
}

fn child_parts(child: &EpicChildRef) -> Result<(&GitHubRepositoryRef, u64), EpicForgeError> {
    match child {
        EpicChildRef::GitHub { repository, number } => Ok((repository, *number)),
        EpicChildRef::GitLab { .. } => Err(wrong_forge(child)),
    }
}

fn dependency_edge(
    repository: &GitHubRepositoryRef,
    blocked: u64,
    blocker_id: u64,
) -> DependencyEdge<'_> {
    DependencyEdge {
        owner: repository.owner(),
        repo: repository.name(),
        client_issue: blocked,
        blocker_id,
        expected_updated_at: None,
        target_check: DependencyTargetCheck::SkipKeywordTriage,
    }
}

const fn item_state(state: GitHubIssueState) -> ItemState {
    match state {
        GitHubIssueState::Open => ItemState::Open,
        GitHubIssueState::Closed | GitHubIssueState::All => ItemState::Closed,
    }
}

const fn mutation(outcome: DependencyMutation) -> EpicMutation {
    match outcome {
        DependencyMutation::Applied => EpicMutation::Applied,
        DependencyMutation::AlreadyInDesiredState => EpicMutation::AlreadyInDesiredState,
    }
}

fn mutation_kind(error: IssueMutationError) -> EpicForgeErrorKind {
    let reason = error.reason();
    if error.is_unreachable() {
        EpicForgeErrorKind::Transport
    } else if reason.starts_with("unauthorized-mutation") {
        EpicForgeErrorKind::Permission
    } else if reason.contains("read-back") {
        EpicForgeErrorKind::Ambiguous
    } else {
        EpicForgeErrorKind::Rejected
    }
}

impl From<GitHubOperationError> for EpicForgeError {
    fn from(error: GitHubOperationError) -> Self {
        let kind = match &error {
            GitHubOperationError::Cancelled => EpicForgeErrorKind::Cancelled,
            GitHubOperationError::DeadlineExceeded
            | GitHubOperationError::Transport(_)
            | GitHubOperationError::Unreachable(_) => EpicForgeErrorKind::Transport,
            GitHubOperationError::Unauthorized | GitHubOperationError::MutationRefused(_) => {
                EpicForgeErrorKind::Permission
            }
            GitHubOperationError::RateLimited => EpicForgeErrorKind::RateLimited,
            GitHubOperationError::AmbiguousMutation => EpicForgeErrorKind::Ambiguous,
            GitHubOperationError::Malformed(_)
            | GitHubOperationError::RowPastBodyBound(_)
            | GitHubOperationError::GraphqlErrors => EpicForgeErrorKind::MalformedResponse,
            GitHubOperationError::DependencyFeatureUnavailable
            | GitHubOperationError::SubIssueFeatureUnavailable => EpicForgeErrorKind::Unavailable,
            GitHubOperationError::SubIssuePreconditionFailed => EpicForgeErrorKind::Conflict,
            GitHubOperationError::DependencyRejected
            | GitHubOperationError::StaleDependencyTarget
            | GitHubOperationError::ProtectedDependencyTarget
            | GitHubOperationError::SecuritySensitiveDependencyTarget => {
                EpicForgeErrorKind::Rejected
            }
        };
        Self::new(kind, error.to_string())
    }
}

#[cfg(test)]
mod tests;
