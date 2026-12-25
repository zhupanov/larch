//! Typed GitLab REST v4 operations: users, projects, issues, merge requests,
//! CI, branches, and repository reads.

use super::{GitLabClient, Request, guard_body};
use larch_core::{
    ProcessCancellation,
    gitlab::{
        GitLabApprovals, GitLabBranch, GitLabBridge, GitLabCiConfigSource, GitLabCommit,
        GitLabCommitId, GitLabCommitMergeRequest, GitLabCommitRef, GitLabCompare, GitLabDiff,
        GitLabError, GitLabErrorKind, GitLabHeadPipeline, GitLabIssue, GitLabIssueLinkType,
        GitLabJob, GitLabLinkedIssue, GitLabMember, GitLabMergeRequest, GitLabMergeRequestVersion,
        GitLabMergeStatusClass, GitLabNamespaceKind, GitLabNamespacePath, GitLabNote,
        GitLabPipeline, GitLabProject, GitLabProjectPath, GitLabProtectedBranch,
        GitLabRepositoryFile, GitLabState, GitLabStateEvent, GitLabStateEventInput, GitLabUser,
        match_head_pipeline, runs_on_merge_commit,
    },
};
use reqwest::{Method, StatusCode};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// A new issue.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitLabIssueCreate {
    pub title: String,
    pub description: Option<String>,
    pub labels: Vec<String>,
    /// Users to assign, by GitLab user id.
    pub assignee_ids: Vec<u64>,
}

/// The newest issues of a project and whether older ones were left out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabIssuePage {
    pub issues: Vec<GitLabIssue>,
    pub truncated: bool,
}

/// What `POST projects/:id/merge_requests/:iid/pipelines` answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabPipelineStart {
    Created(GitLabPipeline),
    /// A 4xx other than 429 with GitLab's own message: asking again is useless.
    Refused(String),
}

/// An issue edit. `add_labels` and `remove_labels` never clobber other labels.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitLabIssueUpdate {
    pub title: Option<String>,
    pub description: Option<String>,
    pub add_labels: Vec<String>,
    pub remove_labels: Vec<String>,
    pub state_event: Option<GitLabStateEventInput>,
}

/// A new merge request.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitLabMergeRequestCreate {
    pub source_branch: String,
    pub target_branch: String,
    pub title: String,
    pub description: Option<String>,
    pub labels: Vec<String>,
    pub squash: Option<bool>,
    pub remove_source_branch: Option<bool>,
}

/// A merge. `sha` is the expected head, always sent as the guard.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GitLabMergeOptions {
    pub sha: String,
    pub squash: Option<bool>,
    pub should_remove_source_branch: Option<bool>,
    /// Merge when the pipeline succeeds instead of now.
    pub auto_merge: bool,
}

/// A bounded poll.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GitLabPoll {
    pub interval: Duration,
    pub attempts: u32,
}

/// The result of waiting for `detailed_merge_status` to settle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabMergeStatusWait {
    Settled(GitLabMergeRequest),
    /// The poll ran out while GitLab was still checking.
    StillTransient(GitLabMergeRequest),
}

/// The result of waiting for an asynchronous rebase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLabRebaseOutcome {
    /// The head moved: the reviewed `sha` is gone.
    Rebased { head: String },
    /// GitLab set a new `merge_error`.
    Failed { merge_error: String },
    /// The poll ran out before the head moved or an error appeared.
    StillRunning,
}

/// A merge request's head pipeline, matched to its head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitLabHeadPipelineState {
    pub pipeline: GitLabHeadPipeline,
    /// For a missing pipeline: whether the project's CI configuration exists
    /// at the head, so a pipeline is still to come.
    pub ci_expected: Option<bool>,
}

fn invalid(detail: &str) -> GitLabError {
    GitLabError::new(GitLabErrorKind::InvalidInput, None, detail)
}

fn iid_text(iid: u64) -> Result<String, GitLabError> {
    if iid == 0 {
        return Err(invalid("GitLab iid must be positive"));
    }
    Ok(iid.to_string())
}

/// Whether a merge request may still need its branches: `locked` is a merge
/// GitLab is still carrying out. One list of every state is read, since a
/// request can go from `opened` to `locked` and back between two lists.
const fn still_open(request: &GitLabMergeRequest) -> bool {
    !matches!(request.state, GitLabState::Merged | GitLabState::Closed)
}

fn labels_field(labels: &[String]) -> Result<String, GitLabError> {
    if labels
        .iter()
        .any(|label| label.trim().is_empty() || label.contains(','))
    {
        return Err(invalid(
            "GitLab labels must be non-empty and contain no comma",
        ));
    }
    Ok(labels.join(","))
}

fn insert_text(body: &mut Map<String, Value>, key: &str, value: Option<&String>) {
    if let Some(value) = value {
        body.insert(key.to_owned(), Value::String(value.clone()));
    }
}

const fn state_event_wire(event: GitLabStateEventInput) -> &'static str {
    match event {
        GitLabStateEventInput::Close => "close",
        GitLabStateEventInput::Reopen => "reopen",
    }
}

impl GitLabClient {
    /// `GET user`: the user the token authenticates.
    ///
    /// # Errors
    /// Returns a typed transport or credential error.
    pub async fn current_user(
        &self,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabUser, GitLabError> {
        self.get_json(&["user"], &[], cancellation).await
    }

    /// `GET projects/:id/members/all/:user_id`. `None` means not a member (404).
    ///
    /// # Errors
    /// Returns a typed error other than not-found.
    pub async fn member(
        &self,
        project: &GitLabProjectPath,
        user_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<GitLabMember>, GitLabError> {
        let user = user_id.to_string();
        match self
            .get_json(
                &["projects", project.as_str(), "members", "all", &user],
                &[],
                cancellation,
            )
            .await
        {
            Ok(member) => Ok(Some(member)),
            Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET groups/:id/members/all/:user_id`: a group's member, inherited
    /// membership included. `None` means not a member (404).
    ///
    /// # Errors
    /// Returns a typed error other than not-found.
    pub async fn group_member(
        &self,
        group: &GitLabNamespacePath,
        user_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<GitLabMember>, GitLabError> {
        let user = user_id.to_string();
        match self
            .get_json(
                &["groups", group.as_str(), "members", "all", &user],
                &[],
                cancellation,
            )
            .await
        {
            Ok(member) => Ok(Some(member)),
            Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET projects/:id`: merge and CI settings.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn project(
        &self,
        project: &GitLabProjectPath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabProject, GitLabError> {
        self.get_json(&["projects", project.as_str()], &[], cancellation)
            .await
    }

    /// `GET projects/:id` by numeric id, as a merge request names its source.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn project_by_id(
        &self,
        id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabProject, GitLabError> {
        self.get_json(&["projects", &id.to_string()], &[], cancellation)
            .await
    }

    /// Return the group that owns a project, from `GET projects/:id`.
    ///
    /// # Errors
    /// Returns `PersonalNamespace` for a project in a user's namespace, which
    /// holds no group epics, and a malformed-response error for a missing
    /// namespace or an unknown namespace kind.
    pub async fn project_group(
        &self,
        project: &GitLabProjectPath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabNamespacePath, GitLabError> {
        let malformed = || {
            GitLabError::new(
                GitLabErrorKind::MalformedResponse,
                None,
                "GitLab returned no usable project namespace",
            )
        };
        let namespace = self
            .project(project, cancellation)
            .await?
            .namespace
            .ok_or_else(malformed)?;
        match namespace.kind {
            GitLabNamespaceKind::Group => {
                GitLabNamespacePath::parse(&namespace.full_path).map_err(|_| malformed())
            }
            GitLabNamespaceKind::User => Err(GitLabError::new(
                GitLabErrorKind::PersonalNamespace,
                None,
                format!("{project} is in a personal namespace, which has no group epics"),
            )),
            GitLabNamespaceKind::Other(_) => Err(malformed()),
        }
    }

    /// `GET projects/:id/issues/:iid`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn issue(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssue, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_json(
            &["projects", project.as_str(), "issues", &iid],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/issues`: the `limit` most recently created issues,
    /// open and closed, newest first, in one page.
    ///
    /// # Errors
    /// Refuses a limit of zero or above one page; else a typed error.
    pub async fn newest_issues(
        &self,
        project: &GitLabProjectPath,
        limit: usize,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssuePage, GitLabError> {
        self.newest_issues_in_state(project, "all", limit, cancellation)
            .await
    }

    /// `GET projects/:id/issues?state=opened`: the `limit` most recently
    /// created open issues, newest first, in one page.
    ///
    /// # Errors
    /// As [`Self::newest_issues`].
    pub async fn newest_open_issues(
        &self,
        project: &GitLabProjectPath,
        limit: usize,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssuePage, GitLabError> {
        self.newest_issues_in_state(project, "opened", limit, cancellation)
            .await
    }

    /// Every open issue, newest first, up to the policy's bound; `truncated`
    /// says the bound cut the list.
    ///
    /// # Errors
    /// Refuses a malformed page or unsafe continuation; else a typed error.
    pub async fn all_open_issues(
        &self,
        project: &GitLabProjectPath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssuePage, GitLabError> {
        self.recent_issues_in_state(project, "opened", self.policy.items(), cancellation)
            .await
    }

    async fn newest_issues_in_state(
        &self,
        project: &GitLabProjectPath,
        state: &str,
        limit: usize,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssuePage, GitLabError> {
        if limit == 0 || limit > 100 {
            return Err(invalid("a GitLab issue page holds 1 to 100 issues"));
        }
        self.recent_issues_in_state(project, state, limit, cancellation)
            .await
    }

    /// Read a bounded newest-first window across pages, including closed
    /// issues, for recovery of an interrupted epic batch.
    ///
    /// # Errors
    /// Refuses an invalid bound, malformed page or unsafe continuation.
    pub async fn recent_issues(
        &self,
        project: &GitLabProjectPath,
        limit: usize,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssuePage, GitLabError> {
        if limit == 0 || limit > self.policy.items() {
            return Err(invalid("invalid GitLab issue window"));
        }
        self.recent_issues_in_state(project, "all", limit, cancellation)
            .await
    }

    async fn recent_issues_in_state(
        &self,
        project: &GitLabProjectPath,
        state: &str,
        limit: usize,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssuePage, GitLabError> {
        let per_page = limit.min(100).to_string();
        let mut url = self.rest_url(
            &["projects", project.as_str(), "issues"],
            &[
                ("state", state),
                ("issue_type", "issue"),
                ("order_by", "created_at"),
                ("sort", "desc"),
                ("per_page", &per_page),
            ],
        );
        let mut issues = Vec::new();
        for _ in 0..self.policy.pages() {
            let response = self
                .checked(&Request::read(url.clone()), cancellation)
                .await?;
            let page: Vec<GitLabIssue> = self.parse(&response.body)?;
            if page.len() > limit.min(100) {
                return Err(super::limit_exceeded(
                    "GitLab returned more issues than one page holds",
                ));
            }
            issues.extend(page);
            let next = self.next_page(&response.headers, &url)?;
            if issues.len() >= limit || limit <= 100 {
                let truncated = issues.len() > limit || next.is_some();
                issues.truncate(limit);
                return Ok(GitLabIssuePage { issues, truncated });
            }
            let Some(continuation) = next else {
                return Ok(GitLabIssuePage {
                    issues,
                    truncated: false,
                });
            };
            url = continuation;
        }
        Ok(GitLabIssuePage {
            issues,
            truncated: true,
        })
    }

    /// `POST projects/:id/issues`.
    ///
    /// # Errors
    /// Refuses a description with an unfenced quick action; else a typed error.
    pub async fn create_issue(
        &self,
        project: &GitLabProjectPath,
        issue: &GitLabIssueCreate,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssue, GitLabError> {
        if issue.title.trim().is_empty() {
            return Err(invalid("GitLab issue title must not be empty"));
        }
        let mut body = Map::new();
        body.insert("title".to_owned(), Value::String(issue.title.clone()));
        if let Some(description) = &issue.description {
            guard_body(description)?;
        }
        insert_text(&mut body, "description", issue.description.as_ref());
        if !issue.labels.is_empty() {
            body.insert(
                "labels".to_owned(),
                Value::String(labels_field(&issue.labels)?),
            );
        }
        if !issue.assignee_ids.is_empty() {
            body.insert("assignee_ids".to_owned(), json!(issue.assignee_ids));
        }
        self.write_json(
            Method::POST,
            &["projects", project.as_str(), "issues"],
            Some(Value::Object(body)),
            cancellation,
        )
        .await
    }

    /// `PUT projects/:id/issues/:iid`, including close and reopen.
    ///
    /// # Errors
    /// Refuses an empty update or an unfenced quick action; else a typed error.
    pub async fn update_issue(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        update: &GitLabIssueUpdate,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabIssue, GitLabError> {
        let iid = iid_text(iid)?;
        let mut body = Map::new();
        insert_text(&mut body, "title", update.title.as_ref());
        if let Some(description) = &update.description {
            guard_body(description)?;
        }
        insert_text(&mut body, "description", update.description.as_ref());
        if !update.add_labels.is_empty() {
            body.insert(
                "add_labels".to_owned(),
                Value::String(labels_field(&update.add_labels)?),
            );
        }
        if !update.remove_labels.is_empty() {
            body.insert(
                "remove_labels".to_owned(),
                Value::String(labels_field(&update.remove_labels)?),
            );
        }
        if let Some(event) = update.state_event {
            body.insert("state_event".to_owned(), json!(state_event_wire(event)));
        }
        if body.is_empty() {
            return Err(invalid(
                "a GitLab issue update must change at least one field",
            ));
        }
        self.write_json(
            Method::PUT,
            &["projects", project.as_str(), "issues", &iid],
            Some(Value::Object(body)),
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/issues/:iid/notes`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn issue_notes(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabNote>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &["projects", project.as_str(), "issues", &iid, "notes"],
            &[("sort", "asc")],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/issues/:iid/notes`, every page, each row unparsed so
    /// a caller can refuse a row it cannot read. A page that is no JSON array
    /// is an error.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn issue_note_rows(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<Value>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &["projects", project.as_str(), "issues", &iid, "notes"],
            &[("sort", "asc")],
            cancellation,
        )
        .await
    }

    /// `POST projects/:id/issues/:iid/notes`.
    ///
    /// # Errors
    /// Refuses a body with an unfenced quick action; else a typed error.
    pub async fn create_issue_note(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabNote, GitLabError> {
        self.create_note(project, "issues", iid, body, cancellation)
            .await
    }

    /// `PUT projects/:id/issues/:iid/notes/:note_id`: replace one note's body.
    ///
    /// # Errors
    /// Refuses an empty or quick-action-bearing body; returns a typed error.
    pub async fn update_issue_note(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        note_id: u64,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabNote, GitLabError> {
        let iid = iid_text(iid)?;
        let note = iid_text(note_id)?;
        if body.trim().is_empty() {
            return Err(invalid("a GitLab note must not be empty"));
        }
        guard_body(body)?;
        self.write_json(
            Method::PUT,
            &["projects", project.as_str(), "issues", &iid, "notes", &note],
            Some(json!({ "body": body })),
            cancellation,
        )
        .await
    }

    async fn create_note(
        &self,
        project: &GitLabProjectPath,
        noteable: &str,
        iid: u64,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabNote, GitLabError> {
        let iid = iid_text(iid)?;
        if body.trim().is_empty() {
            return Err(invalid("a GitLab note must not be empty"));
        }
        guard_body(body)?;
        self.write_json(
            Method::POST,
            &["projects", project.as_str(), noteable, &iid, "notes"],
            Some(json!({ "body": body })),
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/issues/:iid/resource_state_events`: what closed an issue.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn issue_state_events(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabStateEvent>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "issues",
                &iid,
                "resource_state_events",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/issues/:iid/links`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn issue_links(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabLinkedIssue>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_json(
            &["projects", project.as_str(), "issues", &iid, "links"],
            &[],
            cancellation,
        )
        .await
    }

    /// `POST projects/:id/issues/:iid/links`. Blocking links need Premium and
    /// permission to update both issues.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn create_issue_link(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        target_project_id: u64,
        target_issue_iid: u64,
        link_type: &GitLabIssueLinkType,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        let iid = iid_text(iid)?;
        let target_iid = iid_text(target_issue_iid)?;
        let _: Value = self
            .write_json(
                Method::POST,
                &["projects", project.as_str(), "issues", &iid, "links"],
                Some(json!({
                    "target_project_id": target_project_id.to_string(),
                    "target_issue_iid": target_iid,
                    "link_type": link_type.as_wire(),
                })),
                cancellation,
            )
            .await?;
        Ok(())
    }

    /// `DELETE projects/:id/issues/:iid/links/:issue_link_id`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn delete_issue_link(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        issue_link_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        let iid = iid_text(iid)?;
        let link = issue_link_id.to_string();
        let _: Value = self
            .write_json(
                Method::DELETE,
                &["projects", project.as_str(), "issues", &iid, "links", &link],
                None,
                cancellation,
            )
            .await?;
        Ok(())
    }

    /// `POST projects/:id/merge_requests`.
    ///
    /// # Errors
    /// Refuses a description with an unfenced quick action; else a typed error.
    pub async fn create_merge_request(
        &self,
        project: &GitLabProjectPath,
        request: &GitLabMergeRequestCreate,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeRequest, GitLabError> {
        if request.title.trim().is_empty()
            || request.source_branch.is_empty()
            || request.target_branch.is_empty()
        {
            return Err(invalid(
                "a GitLab merge request needs a title, a source branch, and a target branch",
            ));
        }
        let mut body = Map::new();
        body.insert("source_branch".to_owned(), json!(request.source_branch));
        body.insert("target_branch".to_owned(), json!(request.target_branch));
        body.insert("title".to_owned(), json!(request.title));
        if let Some(description) = &request.description {
            guard_body(description)?;
        }
        insert_text(&mut body, "description", request.description.as_ref());
        if !request.labels.is_empty() {
            body.insert("labels".to_owned(), json!(labels_field(&request.labels)?));
        }
        if let Some(squash) = request.squash {
            body.insert("squash".to_owned(), json!(squash));
        }
        if let Some(remove) = request.remove_source_branch {
            body.insert("remove_source_branch".to_owned(), json!(remove));
        }
        self.write_json(
            Method::POST,
            &["projects", project.as_str(), "merge_requests"],
            Some(Value::Object(body)),
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/merge_requests/:iid`. Only this read makes GitLab
    /// recheck the merge status.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeRequest, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_json(
            &["projects", project.as_str(), "merge_requests", &iid],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/merge_requests/:iid` with `include_rebase_in_progress`
    /// and, when `recheck`, `with_merge_status_recheck`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_with(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        recheck: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeRequest, GitLabError> {
        let iid = iid_text(iid)?;
        let mut query = vec![("include_rebase_in_progress", "true")];
        if recheck {
            query.push(("with_merge_status_recheck", "true"));
        }
        self.get_json(
            &["projects", project.as_str(), "merge_requests", &iid],
            &query,
            cancellation,
        )
        .await
    }

    /// `PUT projects/:id/merge_requests/:iid` with `squash`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn set_merge_request_squash(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        squash: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeRequest, GitLabError> {
        let iid = iid_text(iid)?;
        self.write_json(
            Method::PUT,
            &["projects", project.as_str(), "merge_requests", &iid],
            Some(json!({ "squash": squash })),
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/merge_requests?state=opened&source_branch=`: the open
    /// merge requests from one branch.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn open_merge_requests_from(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabMergeRequest>, GitLabError> {
        self.get_paged(
            &["projects", project.as_str(), "merge_requests"],
            &[("state", "opened"), ("source_branch", branch)],
            cancellation,
        )
        .await
    }

    /// `GET merge_requests?scope=all&state=all&source_branch=`: the open
    /// merge requests from one branch of project `source`, whatever project
    /// they target ([`still_open`]).
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn open_merge_requests_of_source(
        &self,
        source: u64,
        branch: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabMergeRequest>, GitLabError> {
        let id = source.to_string();
        // An instance that ignores the source filter answers for every
        // project, so the rows are filtered here too.
        let mut found: Vec<GitLabMergeRequest> = self
            .get_paged(
                &["merge_requests"],
                &[
                    ("scope", "all"),
                    ("state", "all"),
                    ("source_branch", branch),
                    ("source_project_id", &id),
                ],
                cancellation,
            )
            .await?;
        found.retain(|request| {
            still_open(request) && request.source_project_id.is_none_or(|from| from == source)
        });
        Ok(found)
    }

    /// `GET projects/:id/merge_requests?state=all&target_branch=`: the open
    /// merge requests onto one branch ([`still_open`]).
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn open_merge_requests_onto(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabMergeRequest>, GitLabError> {
        let mut found: Vec<GitLabMergeRequest> = self
            .get_paged(
                &["projects", project.as_str(), "merge_requests"],
                &[("state", "all"), ("target_branch", branch)],
                cancellation,
            )
            .await?;
        found.retain(still_open);
        Ok(found)
    }

    /// `PUT projects/:id/merge_requests/:iid` with `state_event=close`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn close_merge_request(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeRequest, GitLabError> {
        let iid = iid_text(iid)?;
        self.write_json(
            Method::PUT,
            &["projects", project.as_str(), "merge_requests", &iid],
            Some(json!({ "state_event": "close" })),
            cancellation,
        )
        .await
    }

    /// Poll the merge request while `detailed_merge_status` is transient.
    ///
    /// # Errors
    /// Returns a typed error from any read.
    pub async fn wait_for_merge_status(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        poll: GitLabPoll,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeStatusWait, GitLabError> {
        let mut attempt = 0;
        loop {
            let merge_request = self.merge_request(project, iid, cancellation).await?;
            if merge_request.detailed_merge_status.class() != GitLabMergeStatusClass::Transient {
                return Ok(GitLabMergeStatusWait::Settled(merge_request));
            }
            attempt += 1;
            if attempt >= poll.attempts {
                return Ok(GitLabMergeStatusWait::StillTransient(merge_request));
            }
            self.pause(poll.interval, cancellation).await?;
        }
    }

    async fn pause(
        &self,
        interval: Duration,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(GitLabError::new(GitLabErrorKind::Cancelled, None, "")),
            () = tokio::time::sleep(interval) => Ok(()),
        }
    }

    /// `PUT projects/:id/merge_requests/:iid/merge`, guarded by the expected head.
    ///
    /// # Errors
    /// 401 is no permission to merge, 405 not mergeable now, 409 a moved head,
    /// 422 a failed merge, and 400 a missing `sha`.
    pub async fn merge_merge_request(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        options: &GitLabMergeOptions,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabMergeRequest, GitLabError> {
        let iid = iid_text(iid)?;
        if options.sha.trim().is_empty() {
            return Err(invalid("a GitLab merge must name the expected head sha"));
        }
        let mut body = Map::new();
        body.insert("sha".to_owned(), json!(options.sha));
        if let Some(squash) = options.squash {
            body.insert("squash".to_owned(), json!(squash));
        }
        if let Some(remove) = options.should_remove_source_branch {
            body.insert("should_remove_source_branch".to_owned(), json!(remove));
        }
        if options.auto_merge {
            body.insert("auto_merge".to_owned(), json!(true));
        }
        let response = self
            .write(
                Method::PUT,
                &[
                    "projects",
                    project.as_str(),
                    "merge_requests",
                    &iid,
                    "merge",
                ],
                Some(Value::Object(body)),
                cancellation,
            )
            .await?;
        let kind = match response.status {
            status if status.is_success() => return self.parse(&response.body),
            StatusCode::UNAUTHORIZED => GitLabErrorKind::NoPermission,
            StatusCode::METHOD_NOT_ALLOWED => GitLabErrorKind::NotMergeable,
            StatusCode::CONFLICT => GitLabErrorKind::HeadMismatch,
            StatusCode::UNPROCESSABLE_ENTITY => GitLabErrorKind::MergeFailed,
            _ => return Err(self.status_error(&response)),
        };
        Err(GitLabError::new(
            kind,
            Some(response.status.as_u16()),
            self.response_detail(&response.body),
        ))
    }

    /// `PUT projects/:id/merge_requests/:iid/rebase`. GitLab answers 202 and
    /// rebases asynchronously; follow with [`Self::wait_for_rebase`].
    ///
    /// # Errors
    /// 403 is no push rights or a force-push-protected branch, 409 not
    /// enqueued, and 429 rate limited.
    pub async fn rebase_merge_request(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        skip_ci: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        let iid = iid_text(iid)?;
        let body = skip_ci.then(|| json!({ "skip_ci": true }));
        let response = self
            .write(
                Method::PUT,
                &[
                    "projects",
                    project.as_str(),
                    "merge_requests",
                    &iid,
                    "rebase",
                ],
                body,
                cancellation,
            )
            .await?;
        if response.status.is_success() {
            Ok(())
        } else {
            Err(self.status_error(&response))
        }
    }

    /// Wait for a rebase asked for while the head was `before_sha` and
    /// `merge_error` was `before_error`. `rebase_in_progress: false` can arrive
    /// before the new head, so only a moved head or a new error ends the wait.
    ///
    /// # Errors
    /// Returns a typed error from any read.
    pub async fn wait_for_rebase(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        before_sha: &str,
        before_error: Option<&str>,
        poll: GitLabPoll,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabRebaseOutcome, GitLabError> {
        for attempt in 0..poll.attempts {
            if attempt > 0 {
                self.pause(poll.interval, cancellation).await?;
            }
            let merge_request = self.merge_request(project, iid, cancellation).await?;
            if let Some(head) = merge_request.sha.filter(|head| head != before_sha) {
                return Ok(GitLabRebaseOutcome::Rebased { head });
            }
            if let Some(merge_error) = merge_request
                .merge_error
                .filter(|error| !error.is_empty() && Some(error.as_str()) != before_error)
            {
                return Ok(GitLabRebaseOutcome::Failed { merge_error });
            }
        }
        Ok(GitLabRebaseOutcome::StillRunning)
    }

    /// `GET .../merge_requests/:iid/approvals`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_approvals(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabApprovals, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_json(
            &[
                "projects",
                project.as_str(),
                "merge_requests",
                &iid,
                "approvals",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET .../merge_requests/:iid/closes_issues`: what the merge will close.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_closes_issues(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabIssue>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "merge_requests",
                &iid,
                "closes_issues",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET .../merge_requests/:iid/diffs`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_diffs(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabDiff>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "merge_requests",
                &iid,
                "diffs",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/compare?from=&to=`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn compare(
        &self,
        project: &GitLabProjectPath,
        from: &str,
        to: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabCompare, GitLabError> {
        self.get_json(
            &["projects", project.as_str(), "repository", "compare"],
            &[("from", from), ("to", to)],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/merge_base?refs[]=&refs[]=`: `None` when
    /// the two commits share no history.
    ///
    /// # Errors
    /// Returns a typed error other than not-found.
    pub async fn merge_base(
        &self,
        project: &GitLabProjectPath,
        left: &str,
        right: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<String>, GitLabError> {
        let read: Result<GitLabCommitId, GitLabError> = self
            .get_json(
                &["projects", project.as_str(), "repository", "merge_base"],
                &[("refs[]", left), ("refs[]", right)],
                cancellation,
            )
            .await;
        match read {
            Ok(commit) => Ok(Some(commit.id)),
            Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET projects/:id/repository/files/:path?ref=`: `None` when the file
    /// is not there.
    ///
    /// # Errors
    /// Returns a typed error other than not-found.
    pub async fn repository_file(
        &self,
        project: &GitLabProjectPath,
        path: &str,
        git_ref: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<GitLabRepositoryFile>, GitLabError> {
        let read = self
            .get_json(
                &["projects", project.as_str(), "repository", "files", path],
                &[("ref", git_ref)],
                cancellation,
            )
            .await;
        match read {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `GET .../merge_requests/:iid/versions`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_versions(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabMergeRequestVersion>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "merge_requests",
                &iid,
                "versions",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET .../merge_requests/:iid/notes`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_notes(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabNote>, GitLabError> {
        let iid = iid_text(iid)?;
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "merge_requests",
                &iid,
                "notes",
            ],
            &[("sort", "asc")],
            cancellation,
        )
        .await
    }

    /// `POST .../merge_requests/:iid/notes`.
    ///
    /// # Errors
    /// Refuses a body with an unfenced quick action; else a typed error.
    pub async fn create_merge_request_note(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        body: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabNote, GitLabError> {
        self.create_note(project, "merge_requests", iid, body, cancellation)
            .await
    }

    /// Match the merge request's `head_pipeline` to its head. For a missing
    /// pipeline, say whether CI is configured at the head.
    ///
    /// # Errors
    /// Returns a typed error from any read.
    pub async fn head_pipeline(
        &self,
        project: &GitLabProjectPath,
        merge_request: &GitLabMergeRequest,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabHeadPipelineState, GitLabError> {
        let head = merge_request.sha.as_deref().unwrap_or_default();
        let on_merge_commit = merge_request
            .head_pipeline
            .as_ref()
            .is_some_and(|pipeline| runs_on_merge_commit(merge_request.iid, pipeline));
        let versions = if on_merge_commit {
            self.merge_request_versions(project, merge_request.iid, cancellation)
                .await?
        } else {
            Vec::new()
        };
        let pipeline = match_head_pipeline(
            merge_request.iid,
            head,
            merge_request.head_pipeline.as_ref(),
            &versions,
        );
        let ci_expected = if pipeline == GitLabHeadPipeline::Missing {
            Some(self.ci_configured_at(project, head, cancellation).await?)
        } else {
            None
        };
        Ok(GitLabHeadPipelineState {
            pipeline,
            ci_expected,
        })
    }

    /// Return whether the project's CI configuration exists at `sha`.
    ///
    /// # Errors
    /// Returns a typed error from the project or file read.
    pub async fn ci_configured_at(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<bool, GitLabError> {
        let settings = self.project(project, cancellation).await?;
        match GitLabCiConfigSource::from_project(
            settings.ci_config_path.as_deref(),
            settings.auto_devops_enabled,
        ) {
            GitLabCiConfigSource::External => Ok(true),
            GitLabCiConfigSource::RepositoryFile(path) => {
                self.repository_file_exists(project, &path, sha, cancellation)
                    .await
            }
        }
    }

    /// `HEAD projects/:id/repository/files/:file_path?ref=`.
    ///
    /// # Errors
    /// Returns a typed error other than not-found.
    pub async fn repository_file_exists(
        &self,
        project: &GitLabProjectPath,
        path: &str,
        git_ref: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<bool, GitLabError> {
        let url = self.rest_url(
            &["projects", project.as_str(), "repository", "files", path],
            &[("ref", git_ref)],
        );
        let request = Request {
            method: Method::HEAD,
            ..Request::read(url)
        };
        let response = self.execute(&request, cancellation).await?;
        match response.status {
            status if status.is_success() => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            _ => Err(self.status_error(&response)),
        }
    }

    /// `GET projects/:id/pipelines?sha=`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn pipelines_for_sha(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabPipeline>, GitLabError> {
        self.get_paged(
            &["projects", project.as_str(), "pipelines"],
            &[("sha", sha)],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/pipelines?sha=&ref=`: a commit's pipelines on one
    /// ref, a branch's or a tag's of the same name.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn pipelines_for_sha_on_ref(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        git_ref: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabPipeline>, GitLabError> {
        self.get_paged(
            &["projects", project.as_str(), "pipelines"],
            &[("sha", sha), ("ref", git_ref)],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/commits/:sha/merge_requests`: the merge
    /// requests that hold a commit.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn commit_merge_requests(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabCommitMergeRequest>, GitLabError> {
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "repository",
                "commits",
                sha,
                "merge_requests",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/commits/:sha/diff`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn commit_diff(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabDiff>, GitLabError> {
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "repository",
                "commits",
                sha,
                "diff",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/pipelines/:pid`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn pipeline(
        &self,
        project: &GitLabProjectPath,
        pipeline_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabPipeline, GitLabError> {
        let pipeline = pipeline_id.to_string();
        self.get_json(
            &["projects", project.as_str(), "pipelines", &pipeline],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/commits/:sha`.
    ///
    /// # Errors
    /// Returns a typed error, not-found included.
    pub async fn commit(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabCommit, GitLabError> {
        self.get_json(
            &["projects", project.as_str(), "repository", "commits", sha],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/commits?first_parent=true`: the
    /// first-parent commits of `branch` committed from `since` to `until`
    /// (RFC 3339), newest first, every page.
    ///
    /// # Errors
    /// Returns a typed error, one for a list past the page limit included.
    pub async fn first_parent_commits(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
        since: &str,
        until: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabCommit>, GitLabError> {
        self.get_paged(
            &["projects", project.as_str(), "repository", "commits"],
            &[
                ("ref_name", branch),
                ("since", since),
                ("until", until),
                ("first_parent", "true"),
            ],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/merge_requests/:iid/pipelines`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn merge_request_pipelines(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabPipeline>, GitLabError> {
        let iid = iid.to_string();
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "merge_requests",
                &iid,
                "pipelines",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `POST projects/:id/merge_requests/:iid/pipelines`: run the merge
    /// request's pipeline. Sent once; never retried here.
    ///
    /// # Errors
    /// Any failure but a refusal with GitLab's own message: the pipeline may
    /// or may not have been created.
    pub async fn create_merge_request_pipeline(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabPipelineStart, GitLabError> {
        let iid = iid.to_string();
        let response = self
            .write(
                Method::POST,
                &[
                    "projects",
                    project.as_str(),
                    "merge_requests",
                    &iid,
                    "pipelines",
                ],
                None,
                cancellation,
            )
            .await?;
        if response.status.is_success() {
            return self.parse(&response.body).map(GitLabPipelineStart::Created);
        }
        let own_message = serde_json::from_slice::<Value>(&response.body).is_ok_and(|value| {
            ["message", "error"].iter().any(|key| {
                value
                    .get(key)
                    .is_some_and(|field| !field.is_null() && field.as_str() != Some(""))
            })
        });
        if response.status.is_client_error()
            && response.status != StatusCode::TOO_MANY_REQUESTS
            && own_message
        {
            Ok(GitLabPipelineStart::Refused(
                self.response_detail(&response.body),
            ))
        } else {
            Err(self.status_error(&response))
        }
    }

    /// `GET projects/:id/pipelines/:pid/jobs`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn pipeline_jobs(
        &self,
        project: &GitLabProjectPath,
        pipeline_id: u64,
        include_retried: bool,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabJob>, GitLabError> {
        let pipeline = pipeline_id.to_string();
        let query: &[(&str, &str)] = if include_retried {
            &[("include_retried", "true")]
        } else {
            &[]
        };
        self.get_paged(
            &["projects", project.as_str(), "pipelines", &pipeline, "jobs"],
            query,
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/pipelines/:pid/bridges`: trigger jobs and their child pipelines.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn pipeline_bridges(
        &self,
        project: &GitLabProjectPath,
        pipeline_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabBridge>, GitLabError> {
        let pipeline = pipeline_id.to_string();
        self.get_paged(
            &[
                "projects",
                project.as_str(),
                "pipelines",
                &pipeline,
                "bridges",
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `POST projects/:id/jobs/:jid/retry`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn retry_job(
        &self,
        project: &GitLabProjectPath,
        job_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabJob, GitLabError> {
        let job = job_id.to_string();
        self.write_json(
            Method::POST,
            &["projects", project.as_str(), "jobs", &job, "retry"],
            None,
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/jobs/:jid/trace`: the job log, bounded by the policy.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn job_trace(
        &self,
        project: &GitLabProjectPath,
        job_id: u64,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, GitLabError> {
        let job = job_id.to_string();
        let url = self.rest_url(&["projects", project.as_str(), "jobs", &job, "trace"], &[]);
        let response = self.checked(&Request::read(url), cancellation).await?;
        Ok(String::from_utf8_lossy(&response.body).into_owned())
    }

    /// `GET projects/:id/repository/commits/:sha/refs?type=tag`: tag names.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn commit_tags(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<String>, GitLabError> {
        let refs: Vec<GitLabCommitRef> = self
            .get_paged(
                &[
                    "projects",
                    project.as_str(),
                    "repository",
                    "commits",
                    sha,
                    "refs",
                ],
                &[("type", "tag")],
                cancellation,
            )
            .await?;
        Ok(refs
            .into_iter()
            .filter(|reference| reference.kind == "tag")
            .map(|reference| reference.name)
            .collect())
    }

    /// `GET projects/:id/repository/branches`, every page.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn branches(
        &self,
        project: &GitLabProjectPath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabBranch>, GitLabError> {
        self.get_paged(
            &["projects", project.as_str(), "repository", "branches"],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/repository/branches/:branch`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn branch(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<GitLabBranch, GitLabError> {
        self.get_json(
            &[
                "projects",
                project.as_str(),
                "repository",
                "branches",
                branch,
            ],
            &[],
            cancellation,
        )
        .await
    }

    /// `DELETE projects/:id/repository/branches/:branch`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn delete_branch(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<(), GitLabError> {
        let response = self
            .write(
                Method::DELETE,
                &[
                    "projects",
                    project.as_str(),
                    "repository",
                    "branches",
                    branch,
                ],
                None,
                cancellation,
            )
            .await?;
        if response.status.is_success() {
            Ok(())
        } else {
            Err(self.status_error(&response))
        }
    }

    /// `GET projects/:id/protected_branches`.
    ///
    /// # Errors
    /// Returns a typed error.
    pub async fn protected_branches(
        &self,
        project: &GitLabProjectPath,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Vec<GitLabProtectedBranch>, GitLabError> {
        self.get_paged(
            &["projects", project.as_str(), "protected_branches"],
            &[],
            cancellation,
        )
        .await
    }

    /// `GET projects/:id/protected_branches/:name`. `None` means unprotected (404).
    ///
    /// # Errors
    /// Returns a typed error other than not-found.
    pub async fn protected_branch(
        &self,
        project: &GitLabProjectPath,
        name: &str,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<Option<GitLabProtectedBranch>, GitLabError> {
        match self
            .get_json(
                &["projects", project.as_str(), "protected_branches", name],
                &[],
                cancellation,
            )
            .await
        {
            Ok(branch) => Ok(Some(branch)),
            Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
            Err(error) => Err(error),
        }
    }
}
