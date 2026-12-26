//! Filing on GitLab: create a project issue for `/issue`, retract one that
//! could not be finished, and add or remove a blocking link between two
//! project issues.
//!
//! Creation follows the GitHub owner's contract: authorization before any
//! GitLab contact, redaction of every outbound string, assignment of the
//! authenticated user when asked, and a read-back that must show exactly the
//! issue that was asked for. GitLab trims titles, so the title is trimmed
//! first, and a description line GitLab would run as a quick action is escaped
//! with a backslash, which Markdown does not show. A create whose answer or
//! read-back cannot be proven names the orphan so the caller closes it. Blocking links go through
//! the GitLab epic interface's linked-item operations, which are idempotent
//! and proven by read-back.

use super::{GitLabIssueMutationOwner, authorize, gitlab_error, refuse_github_only_title};
use crate::{
    github::{DependencyTargetCheck, IssueCreateFailure, LiveMutationRequest},
    gitlab::{GitLabEpicForge, GitLabIssueCreate},
};
use larch_core::{
    CreatedIssue, IssueMutationError, ProcessCancellation,
    epic_forge::{EpicCapabilities, EpicForge, EpicForgeError, EpicMutation, ForgeProject},
    forge::EpicChildRef,
    gitlab::{
        GitLabErrorKind, GitLabHost, GitLabIssue, GitLabProjectPath, GitLabState,
        GitLabStateEventInput, escape_quick_actions,
    },
    redact_issue_text_outbound,
};
use std::collections::BTreeSet;

/// One issue to create in a GitLab project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabIssueCreateRequest {
    pub project: GitLabProjectPath,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assign_authenticated_user: bool,
}

impl GitLabIssueMutationOwner<'_> {
    /// Create one project issue and prove it by an exact read-back.
    ///
    /// # Errors
    ///
    /// Returns `unauthorized-mutation:<reason>`, `redaction-failed`,
    /// `lifecycle-title-prefix`, `assignee-read-failed`,
    /// `create-failed`, or `invalid-read-back` inside an
    /// [`IssueCreateFailure`] that names the orphan issue when one exists.
    pub async fn create(
        &self,
        cancellation: &dyn ProcessCancellation,
        authorization: &LiveMutationRequest<'_>,
        request: &GitLabIssueCreateRequest,
    ) -> Result<CreatedIssue, IssueCreateFailure> {
        authorize(authorization).map_err(without_orphan)?;
        let title = redact_issue_text_outbound(&request.title)
            .map_err(without_orphan)?
            .trim()
            .to_owned();
        let body = escape_quick_actions(
            &redact_issue_text_outbound(&request.body).map_err(without_orphan)?,
        );
        let labels = request
            .labels
            .iter()
            .map(|label| redact_issue_text_outbound(label))
            .collect::<Result<Vec<_>, _>>()
            .map_err(without_orphan)?;
        refuse_github_only_title(&title).map_err(without_orphan)?;
        let assignee = if request.assign_authenticated_user {
            Some(
                self.client
                    .current_user(cancellation)
                    .await
                    .map_err(|error| IssueCreateFailure {
                        error: IssueMutationError::new("assignee-read-failed"),
                        orphan: None,
                        detail: error.to_string(),
                    })?,
            )
        } else {
            None
        };
        let create = GitLabIssueCreate {
            title,
            description: Some(body),
            labels,
            assignee_ids: assignee.iter().map(|user| user.id).collect(),
        };
        let _mutation = self.client.mutation_lock.lock().await;
        let created = self
            .client
            .create_issue(&request.project, &create, cancellation)
            .await
            .map_err(|error| {
                let reason = if error.kind() == GitLabErrorKind::MalformedResponse {
                    "invalid-read-back"
                } else {
                    "create-failed"
                };
                IssueCreateFailure {
                    error: IssueMutationError::new(reason),
                    orphan: None,
                    detail: error.to_string(),
                }
            })?;
        let orphan = |iid: u64| IssueCreateFailure {
            error: IssueMutationError::new("invalid-read-back"),
            orphan: (iid != 0).then_some(iid),
            detail: String::new(),
        };
        let host = self.client.policy().host();
        if created.iid == 0
            || !issue_url_matches(&created.web_url, host, &request.project, created.iid)
        {
            return Err(orphan(created.iid));
        }
        let read_back = self
            .client
            .issue(&request.project, created.iid, cancellation)
            .await
            .map_err(|_| orphan(created.iid))?;
        let assignees: BTreeSet<u64> = read_back.assignees.iter().map(|user| user.id).collect();
        let expected_assignees: BTreeSet<u64> = create.assignee_ids.iter().copied().collect();
        let labels: BTreeSet<&String> = read_back.labels.iter().collect();
        let expected_labels: BTreeSet<&String> = create.labels.iter().collect();
        if read_back.iid != created.iid
            || read_back.id != created.id
            || read_back.web_url != created.web_url
            || read_back.state != GitLabState::Opened
            || read_back.title != create.title
            || read_back.description.as_deref().unwrap_or_default()
                != create.description.as_deref().unwrap_or_default()
            || labels != expected_labels
            || assignees != expected_assignees
        {
            return Err(orphan(created.iid));
        }
        Ok(CreatedIssue {
            number: read_back.iid,
            url: read_back.web_url,
            id: read_back.id,
        })
    }

    /// Close one issue this run just created, best effort and without a second
    /// authorization gate, matching the GitHub owner's orphan close.
    ///
    /// # Errors
    ///
    /// Returns the transport detail when the close fails and
    /// `close-read-back-failed` when GitLab reports the issue still open.
    pub async fn close_created(
        &self,
        cancellation: &dyn ProcessCancellation,
        project: &GitLabProjectPath,
        iid: u64,
    ) -> Result<(), String> {
        let _mutation = self.client.mutation_lock.lock().await;
        let update = crate::gitlab::GitLabIssueUpdate {
            state_event: Some(GitLabStateEventInput::Close),
            ..crate::gitlab::GitLabIssueUpdate::default()
        };
        let closed: GitLabIssue = self
            .client
            .update_issue(project, iid, &update, cancellation)
            .await
            .map_err(|error| error.to_string())?;
        if closed.state == GitLabState::Closed {
            Ok(())
        } else {
            Err(String::from("close-read-back-failed"))
        }
    }

    /// Close one open project issue after posting `note` on it, and read the
    /// issue back closed. An issue that is already closed is left as it is,
    /// with no second note.
    ///
    /// # Errors
    ///
    /// Returns `unauthorized-mutation:<reason>` before contacting GitLab,
    /// `redaction-failed`, `read-failed`, `note-failed`, `close-failed`, or
    /// `close-read-back-failed`.
    pub async fn close_with_note(
        &self,
        cancellation: &dyn ProcessCancellation,
        authorization: &LiveMutationRequest<'_>,
        project: &GitLabProjectPath,
        iid: u64,
        note: &str,
    ) -> Result<(), IssueMutationError> {
        authorize(authorization)?;
        let note = escape_quick_actions(&redact_issue_text_outbound(note)?);
        let _mutation = self.client.mutation_lock.lock().await;
        let issue = self
            .client
            .issue(project, iid, cancellation)
            .await
            .map_err(|error| gitlab_error("read-failed", &error))?;
        if issue.state == GitLabState::Closed {
            return Ok(());
        }
        self.client
            .create_issue_note(project, iid, &note, cancellation)
            .await
            .map_err(|error| gitlab_error("note-failed", &error))?;
        let update = crate::gitlab::GitLabIssueUpdate {
            state_event: Some(GitLabStateEventInput::Close),
            ..crate::gitlab::GitLabIssueUpdate::default()
        };
        let closed: GitLabIssue = self
            .client
            .update_issue(project, iid, &update, cancellation)
            .await
            .map_err(|error| gitlab_error("close-failed", &error))?;
        if closed.state == GitLabState::Closed {
            Ok(())
        } else {
            Err(IssueMutationError::new("close-read-back-failed"))
        }
    }

    /// Keep the labels that already exist for the project.
    ///
    /// GitLab creates an unknown label on issue creation, so a label the
    /// project does not carry is dropped instead, as it is on GitHub. A label
    /// whose lookup fails is dropped too: an unproven label is not created.
    /// Each label is redacted before it is searched for, and one that cannot
    /// be redacted is dropped unsent.
    pub async fn existing_labels(
        &self,
        project: &GitLabProjectPath,
        labels: &[String],
        cancellation: &dyn ProcessCancellation,
    ) -> Vec<String> {
        let mut kept = Vec::new();
        for label in labels {
            let Ok(label) = redact_issue_text_outbound(label) else {
                continue;
            };
            if let Ok(Some(_)) = self
                .client
                .namespace_label(project.as_namespace(), &label, cancellation)
                .await
            {
                kept.push(label);
            }
        }
        kept
    }

    /// Report whether issues of `project` can block one another.
    ///
    /// # Errors
    ///
    /// Returns the epic interface's typed error. GitLab before 18.3 cannot
    /// answer, and a project in a personal namespace has no group to ask; both
    /// are `Unavailable` or `PersonalNamespace`, so a caller fails closed.
    pub async fn blocking_capabilities(
        &self,
        project: &GitLabProjectPath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<EpicCapabilities, EpicForgeError> {
        GitLabEpicForge::new(self.client)
            .capabilities(&ForgeProject::GitLab(project.clone()), cancellation)
            .await
    }

    /// Make `blocker` block `client`, two issues of `project`, idempotently and
    /// proven by read-back. A write rechecks `client` as `target_check` says; a
    /// link that is already as asked needs no write and no check.
    ///
    /// # Errors
    ///
    /// Refuses before contacting GitLab when live authorization is missing,
    /// refuses a protected `client` as a conflict, and otherwise returns the epic interface's typed error.
    pub async fn set_blocked_by(
        &self,
        cancellation: &dyn ProcessCancellation,
        authorization: &LiveMutationRequest<'_>,
        project: &GitLabProjectPath,
        (client, blocker): (u64, u64),
        present: bool,
        target_check: DependencyTargetCheck,
    ) -> Result<EpicMutation, EpicForgeError> {
        authorize(authorization).map_err(|error| {
            EpicForgeError::new(
                larch_core::epic_forge::EpicForgeErrorKind::Permission,
                error.reason(),
            )
        })?;
        let item = |iid| EpicChildRef::GitLab {
            project: project.clone(),
            iid,
        };
        let (client, blocker) = (item(client), item(blocker));
        let forge = GitLabEpicForge::new(self.client)
            .with_lifecycle(self.lifecycle.clone())
            .with_target_check(target_check);
        let _mutation = self.client.mutation_lock.lock().await;
        if present {
            forge
                .add_leaf_blocker(&client, &blocker, cancellation)
                .await
        } else {
            forge
                .remove_leaf_blocker(&client, &blocker, cancellation)
                .await
        }
    }
}

const fn without_orphan(error: IssueMutationError) -> IssueCreateFailure {
    IssueCreateFailure {
        error,
        orphan: None,
        detail: String::new(),
    }
}

/// Accept only `https://<host>/<project>/-/issues/<iid>`, as GitLab spells an
/// issue's `web_url`.
fn issue_url_matches(
    value: &str,
    host: &GitLabHost,
    project: &GitLabProjectPath,
    iid: u64,
) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    let expected = format!("/{}/-/issues/{iid}", project.as_str());
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(host.name()))
        && url.port() == host.port()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path().eq_ignore_ascii_case(&expected)
}

#[cfg(test)]
mod tests;
