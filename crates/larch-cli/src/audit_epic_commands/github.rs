//! The live GitHub host for the forge-neutral `/audit-epic` engine.
//!
//! `persist-proposal` and `apply` on a GitHub `origin` run the same engine
//! GitLab runs, on this host. The host reads through the
//! GitHub service, links through [`GitHubEpicForge`], and files leaves through
//! the issue-mutation owner. Its snapshot stays the search-based one the
//! `snapshot` verb writes, so the pre-mutation re-read compares like with like.

use super::{
    audit_issue, collect_snapshot_remote,
    forge::{AuditForgeHost, DependencyTarget, FilingFailure, filing_failure},
    list_recent_dedup_issues, operator_authorization, validate_audit_parent,
};
use crate::{
    github_service::{ServiceFailure, with_github_service_policy},
    issue_mutation_support::{create_with_rollback, flat_error},
};
use larch_adapters::{
    github::{GitHubEpicForge, OctocrabGitHubService},
    runtime::Cancellation,
};
use larch_core::{
    AuditIssue, AuditSnapshot, GitHubIssue, GitHubIssueState, GitHubRepositoryRef, GitHubService,
    GitHubTransportPolicy, IssueCreateRequest, ProcessCancellation,
    epic_forge::{EpicForge, ForgeProject},
    forge::{EpicChildRef, EpicRef},
};
use std::collections::BTreeSet;

/// The live GitHub host for one repository.
pub(super) struct GitHubAuditHost<'a> {
    service: &'a OctocrabGitHubService,
    forge: GitHubEpicForge<'a>,
    repository: &'a GitHubRepositoryRef,
    project: ForgeProject,
    cancellation: &'a Cancellation,
}

impl<'a> GitHubAuditHost<'a> {
    pub(super) fn new(
        service: &'a OctocrabGitHubService,
        cancellation: &'a Cancellation,
        repository: &'a GitHubRepositoryRef,
    ) -> Self {
        Self {
            service,
            forge: GitHubEpicForge::new(service, operator_authorization()),
            repository,
            project: ForgeProject::GitHub(repository.clone()),
            cancellation,
        }
    }

    fn epic_number(&self, epic: &EpicRef) -> Result<u64, String> {
        match epic {
            EpicRef::GitHub { repository, number } if repository == self.repository => Ok(*number),
            _ => Err(format!("{epic} is not an epic of {}", self.project)),
        }
    }

    fn item_number(&self, item: &EpicChildRef) -> Result<u64, String> {
        match item {
            EpicChildRef::GitHub { repository, number } if repository == self.repository => {
                Ok(*number)
            }
            _ => Err(format!("{item} is not an issue of {}", self.project)),
        }
    }

    async fn read(&self, number: u64) -> Result<GitHubIssue, String> {
        self.service
            .issue(self.repository, number, self.cancellation)
            .await
            .map_err(|error| {
                format!(
                    "cannot read an audit-bound issue: {}",
                    flat_error(&error.to_string(), 500)
                )
            })
    }
}

impl AuditForgeHost for GitHubAuditHost<'_> {
    fn forge(&self) -> &dyn EpicForge {
        &self.forge
    }

    fn cancellation(&self) -> &dyn ProcessCancellation {
        self.cancellation
    }

    fn project(&self) -> &ForgeProject {
        &self.project
    }

    async fn default_branch(&self) -> Result<String, String> {
        self.service
            .repository(self.repository, self.cancellation)
            .await
            .map(|remote| remote.default_branch)
            .map_err(|_error| "cannot read repository default branch".to_owned())
    }

    async fn snapshot(
        &self,
        epic: &EpicRef,
        default_branch: &str,
        audited_sha: &str,
    ) -> Result<AuditSnapshot, String> {
        collect_snapshot_remote(
            self.service,
            self.cancellation,
            self.repository,
            self.epic_number(epic)?,
            default_branch,
            audited_sha,
        )
        .await
    }

    async fn epic(&self, epic: &EpicRef) -> Result<AuditIssue, String> {
        let issue = self.read(self.epic_number(epic)?).await?;
        validate_audit_parent(&issue)?;
        audit_issue(&issue)
    }

    async fn epic_blockers(&self, epic: &EpicRef) -> Result<Option<BTreeSet<String>>, String> {
        let blockers = self
            .service
            .list_blocked_by(
                self.cancellation,
                self.repository.owner(),
                self.repository.name(),
                self.epic_number(epic)?,
            )
            .await
            .map_err(|_error| "cannot read epic blockers".to_owned())?;
        Ok(Some(
            blockers
                .into_iter()
                .map(|blocker| {
                    EpicChildRef::GitHub {
                        repository: self.repository.clone(),
                        number: blocker.issue_number(),
                    }
                    .to_string()
                })
                .collect(),
        ))
    }

    async fn issue(&self, item: &EpicChildRef) -> Result<AuditIssue, String> {
        audit_issue(&self.read(self.item_number(item)?).await?)
    }

    /// A GitHub lifecycle lives in the title, so `managed` is never set here.
    async fn dependency_target(&self, item: &EpicChildRef) -> Result<DependencyTarget, String> {
        let issue = self.read(self.item_number(item)?).await?;
        Ok(DependencyTarget {
            issue: audit_issue(&issue)?,
            labels: issue
                .labels
                .iter()
                .map(|label| label.name.clone())
                .collect(),
            managed: false,
        })
    }

    async fn newest_open_issues(&self) -> Result<Vec<AuditIssue>, String> {
        list_recent_dedup_issues(self.service, self.cancellation, self.repository)
            .await?
            .iter()
            .filter(|issue| !issue.is_pull_request && issue.state == GitHubIssueState::Open)
            .map(audit_issue)
            .collect()
    }

    async fn file_leaf(&self, title: &str, body: &str) -> Result<AuditIssue, FilingFailure> {
        let created = create_with_rollback(
            self.service,
            self.cancellation,
            &operator_authorization(),
            &IssueCreateRequest {
                repository: self.repository.clone(),
                title: title.to_owned(),
                body: body.to_owned(),
                assign_authenticated_user: true,
                labels: Vec::new(),
            },
        )
        .await
        .map_err(filing_failure)?;
        self.issue(&EpicChildRef::GitHub {
            repository: self.repository.clone(),
            number: created.number,
        })
        .await
        .map_err(FilingFailure::Unproven)
    }
}

/// Run one step on the live GitHub host for `repository`.
pub(super) fn on_github<T>(
    repository: &GitHubRepositoryRef,
    step: impl AsyncFnOnce(&GitHubAuditHost<'_>) -> Result<T, String>,
) -> Result<T, String> {
    with_github_service_policy(
        GitHubTransportPolicy::migration_audit(),
        async |service, cancellation| {
            step(&GitHubAuditHost::new(service, cancellation, repository)).await
        },
    )
    .map_err(ServiceFailure::into_detail)
}

#[cfg(test)]
mod tests;
