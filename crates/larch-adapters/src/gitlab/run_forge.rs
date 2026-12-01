//! The GitLab binding of `/implement-epic`'s [`RunForge`] (#9096).
//!
//! The epic is a group work item; its children are issues in the group's
//! projects. A child's status is its lifecycle (status widget, else labels)
//! through the GitLab issue-mutation owner; GitLab carries no title prefixes.
//! Merge requests merge by the project's own merge method, a stale head is
//! brought up through the rebase API only where history may be rewritten, and
//! CI is the merge request's head pipeline.

use super::{
    GitLabClient, GitLabEpicForge, GitLabIssueCreateRequest, GitLabIssueMutationOwner,
    GitLabIssueUpdate, GitLabMergeOptions, GitLabMergeRequestCreate, GitLabPoll,
    GitLabRebaseOutcome,
};
use crate::github::LiveMutationRequest;
use larch_core::{
    IssueMutationField, IssueMutationRequest, ProcessCancellation,
    epic_forge::{EpicForge, ItemCloser},
    forge::{EpicChildRef, EpicRef},
    gitlab::{
        GitLabAccessLevel, GitLabCiStatus, GitLabDetailedMergeStatus, GitLabError, GitLabErrorKind,
        GitLabFailureClass, GitLabFailureReason, GitLabJob, GitLabLifecycle, GitLabLifecycleConfig,
        GitLabMergeMethod, GitLabMergeRequest, GitLabNamespacePath, GitLabProjectPath,
        GitLabReference, GitLabState, GitLabStateEventInput, GitLabWorkItemUpdate,
        classify_failure_reason,
    },
    implement_epic::{
        ci::{Check, CheckState, Conclusion, gitlab_fetch_failed},
        forge::{
            Branch, ChangeRequest, ChangeState, Closer, Comment, EpicView, Failure, FailureKind,
            ForgeKind, Issue, MergeResult, Mergeability, RepoSettings, RunForge, RunFuture,
            UpdateResult,
        },
        landing::{Change, parse_patch},
        ops::ChildStatus,
        parse_utc,
        settings::MergeMethod,
    },
};
use std::{collections::BTreeMap, collections::BTreeSet, time::Duration};

/// The operator invoked `/implement-epic` (section 1).
const AUTHORIZATION: LiveMutationRequest<'static> = LiveMutationRequest {
    context_file: None,
    operator_mode: true,
    run_id: "",
    trusted_root: None,
    test_deny: false,
};

/// The GitLab run forge.
pub struct GitLabRunForge<'a> {
    client: &'a GitLabClient,
    lifecycle: GitLabLifecycleConfig,
    cancellation: &'a dyn ProcessCancellation,
}

fn failure(error: &GitLabError) -> Failure {
    let kind = match error.kind() {
        GitLabErrorKind::Credential
        | GitLabErrorKind::InsufficientScope
        | GitLabErrorKind::NoPermission => FailureKind::Denied,
        GitLabErrorKind::NotFoundOrNoAccess => FailureKind::NotFound,
        GitLabErrorKind::Conflict | GitLabErrorKind::HeadMismatch => FailureKind::Conflict,
        GitLabErrorKind::DeadlineExceeded => FailureKind::Timeout,
        GitLabErrorKind::Rejected
        | GitLabErrorKind::NotMergeable
        | GitLabErrorKind::MergeFailed
        | GitLabErrorKind::InvalidInput => FailureKind::Rejected,
        _ => FailureKind::Other,
    };
    Failure::new(kind, error.to_string())
}

fn other(detail: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Rejected, detail.to_string())
}

fn issue_parts(reference: &str) -> Result<(GitLabProjectPath, u64), Failure> {
    match GitLabReference::parse(reference) {
        Ok(
            GitLabReference::Issue { project, iid }
            | GitLabReference::MergeRequest { project, iid },
        ) => Ok((project, iid)),
        _ => Err(other(format!(
            "`{reference}` is no GitLab issue or merge request"
        ))),
    }
}

fn epic_parts(reference: &str) -> Result<(GitLabNamespacePath, u64), Failure> {
    match GitLabReference::parse(reference) {
        Ok(GitLabReference::Epic { group, iid }) => Ok((group, iid)),
        _ => Err(other(format!("`{reference}` is no GitLab epic"))),
    }
}

fn project(text: &str) -> Result<GitLabProjectPath, Failure> {
    GitLabProjectPath::parse(text).map_err(other)
}

fn namespace(project: &GitLabProjectPath) -> Result<GitLabNamespacePath, Failure> {
    GitLabNamespacePath::parse(project.as_str()).map_err(other)
}

/// A child's status from its lifecycle.
#[must_use]
pub const fn lifecycle_status(lifecycle: GitLabLifecycle) -> Option<ChildStatus> {
    match lifecycle {
        GitLabLifecycle::Open => Some(ChildStatus::ToDo),
        GitLabLifecycle::Implementing => Some(ChildStatus::InProgress),
        GitLabLifecycle::Done => None,
    }
}

/// Map a merge request's detailed status.
#[must_use]
pub fn mergeability(status: &GitLabDetailedMergeStatus) -> Mergeability {
    use GitLabDetailedMergeStatus as S;
    match status {
        S::Mergeable | S::DraftStatus => Mergeability::Clean,
        S::NeedRebase => Mergeability::Behind,
        S::Conflict => Mergeability::Conflict,
        S::Checking
        | S::Unchecked
        | S::Preparing
        | S::ApprovalsSyncing
        | S::CiMustPass
        | S::CiStillRunning => Mergeability::Pending,
        other => Mergeability::ReviewRequired(format!("{other:?}").to_ascii_lowercase()),
    }
}

/// Map one CI job to a check.
#[must_use]
pub fn job_check(job: &GitLabJob, fetch_failed: bool, origin: &str, project: &str) -> Check {
    let state = match &job.status {
        GitLabCiStatus::Success => CheckState::Done(Conclusion::Success),
        GitLabCiStatus::Skipped => CheckState::Done(Conclusion::Skipped),
        GitLabCiStatus::Failed if job.allow_failure => CheckState::Done(Conclusion::Neutral),
        GitLabCiStatus::Failed => CheckState::Done(Conclusion::Failure),
        GitLabCiStatus::Canceled => CheckState::Done(Conclusion::Cancelled),
        GitLabCiStatus::Manual => CheckState::WaitingApproval,
        GitLabCiStatus::Running | GitLabCiStatus::Canceling => CheckState::Running,
        _ => CheckState::Pending,
    };
    let failed = matches!(state, CheckState::Done(Conclusion::Failure));
    let infra = if !failed {
        None
    } else if classify_failure_reason(job.failure_reason.as_ref())
        == GitLabFailureClass::Infrastructure
    {
        job.failure_reason
            .as_ref()
            .map(|reason| format!("{reason:?}").to_ascii_lowercase())
    } else if fetch_failed {
        Some("source-fetch".to_owned())
    } else {
        None
    };
    Check {
        job: job.id.to_string(),
        workflow: job.stage.clone().unwrap_or_default(),
        name: job.name.clone(),
        state,
        required: !job.allow_failure,
        started: job.started_at.as_deref().and_then(parse_utc),
        completed: job.finished_at.as_deref().and_then(parse_utc),
        url: job
            .web_url
            .clone()
            .unwrap_or_else(|| format!("{origin}/{project}/-/jobs/{}", job.id)),
        infra,
    }
}

impl<'a> GitLabRunForge<'a> {
    #[must_use]
    pub const fn new(
        client: &'a GitLabClient,
        lifecycle: GitLabLifecycleConfig,
        cancellation: &'a dyn ProcessCancellation,
    ) -> Self {
        Self {
            client,
            lifecycle,
            cancellation,
        }
    }

    fn owner(&self) -> GitLabIssueMutationOwner<'a> {
        GitLabIssueMutationOwner::new(self.client, self.lifecycle.clone())
    }

    fn origin(&self) -> String {
        self.client.origin.as_str().trim_end_matches('/').to_owned()
    }

    async fn trusted(&self, project: &GitLabProjectPath, user: u64) -> bool {
        self.client
            .member(project, user, self.cancellation)
            .await
            .ok()
            .flatten()
            .is_some_and(|member| member.access_level >= GitLabAccessLevel::DEVELOPER)
    }

    async fn issue(&self, reference: &str) -> Result<Issue, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let item = self
            .client
            .issue(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let open = item.state != GitLabState::Closed;
        let status = if open {
            let lifecycle = self
                .owner()
                .read_lifecycle(&namespace(&project)?, iid, self.cancellation)
                .await;
            lifecycle.ok().and_then(lifecycle_status)
        } else {
            None
        };
        let author_trusted = match &item.author {
            Some(author) => self.trusted(&project, author.id).await,
            None => false,
        };
        let editor_trusted = match self
            .client
            .work_item_editor(&namespace(&project)?, iid, self.cancellation)
            .await
        {
            Ok((_, editor)) => self.trusted(&project, editor).await,
            Err(_) => author_trusted,
        };
        Ok(Issue {
            reference: reference.to_owned(),
            title: item.title,
            body: item.description.unwrap_or_default(),
            open,
            status,
            labels: item.labels,
            url: item.web_url,
            author_trusted,
            editor_trusted,
        })
    }

    async fn reopen_or_close(
        &self,
        project: &GitLabProjectPath,
        iid: u64,
        open: bool,
    ) -> Result<(), Failure> {
        let current = self
            .client
            .issue(project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if (current.state != GitLabState::Closed) == open {
            return Ok(());
        }
        let update = GitLabIssueUpdate {
            title: None,
            description: None,
            add_labels: Vec::new(),
            remove_labels: Vec::new(),
            state_event: Some(if open {
                GitLabStateEventInput::Reopen
            } else {
                GitLabStateEventInput::Close
            }),
        };
        self.client
            .update_issue(project, iid, &update, self.cancellation)
            .await
            .map(|_| ())
            .map_err(|error| failure(&error))
    }

    async fn status(&self, reference: &str, status: ChildStatus) -> Result<(), Failure> {
        let (project, iid) = issue_parts(reference)?;
        let open = !status.is_closed();
        if open {
            self.reopen_or_close(&project, iid, true).await?;
        }
        let target = match status {
            ChildStatus::ToDo | ChildStatus::NotPlanned => GitLabLifecycle::Open,
            ChildStatus::InProgress => GitLabLifecycle::Implementing,
            ChildStatus::Done => GitLabLifecycle::Done,
        };
        let snapshot = self
            .owner()
            .read_snapshot(&namespace(&project)?, iid, self.cancellation)
            .await
            .map_err(other)?;
        self.owner()
            .set_lifecycle(self.cancellation, &AUTHORIZATION, &snapshot, target)
            .await
            .map_err(other)?;
        if !open {
            self.reopen_or_close(&project, iid, false).await?;
        }
        Ok(())
    }

    async fn change(&self, reference: &str) -> Result<ChangeRequest, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let request = self
            .client
            .merge_request(&project, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(change_view(reference, &request))
    }

    async fn epic_id(&self, epic: &str) -> Result<larch_core::gitlab::GitLabWorkItemId, Failure> {
        let (group, iid) = epic_parts(epic)?;
        Ok(self
            .client
            .work_item(&group, iid, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .id)
    }

    async fn notes(&self, target: &str) -> Result<Vec<Comment>, Failure> {
        if target.contains('&') {
            let me = self
                .client
                .current_user(self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            let notes = self
                .client
                .work_item_notes(self.epic_id(target).await?, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            return Ok(notes
                .into_iter()
                .map(|note| Comment {
                    trusted: note.author_id == me.id,
                    id: note.id,
                    author: note.author,
                    body: note.body,
                })
                .collect());
        }
        let (project, iid) = issue_parts(target)?;
        let notes = if target.contains('!') {
            self.client
                .merge_request_notes(&project, iid, self.cancellation)
                .await
        } else {
            self.client
                .issue_notes(&project, iid, self.cancellation)
                .await
        }
        .map_err(|error| failure(&error))?;
        let mut comments = Vec::new();
        for note in notes.into_iter().filter(|note| !note.system) {
            let trusted = self.trusted(&project, note.author.id).await;
            comments.push(Comment {
                id: note.id.to_string(),
                author: note.author.username,
                trusted,
                body: note.body,
            });
        }
        Ok(comments)
    }

    async fn pipeline_checks(
        &self,
        project: &GitLabProjectPath,
        sha: &str,
    ) -> Result<Vec<Check>, Failure> {
        let configured = self
            .client
            .ci_configured_at(project, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        if !configured {
            return Ok(Vec::new());
        }
        let pipelines = self
            .client
            .pipelines_for_sha(project, sha, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let Some(pipeline) = pipelines.iter().max_by_key(|pipeline| pipeline.id) else {
            return Ok(Vec::new());
        };
        let jobs = self
            .client
            .pipeline_jobs(project, pipeline.id, false, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let mut checks = Vec::new();
        for job in &jobs {
            let script = job.status == GitLabCiStatus::Failed
                && job.failure_reason == Some(GitLabFailureReason::ScriptFailure);
            let fetch_failed = script
                && self
                    .client
                    .job_trace(project, job.id, self.cancellation)
                    .await
                    .is_ok_and(|trace| gitlab_fetch_failed(&trace));
            checks.push(job_check(
                job,
                fetch_failed,
                &self.origin(),
                project.as_str(),
            ));
        }
        Ok(checks)
    }

    async fn durations(
        &self,
        project: &GitLabProjectPath,
        branch: &str,
    ) -> Result<BTreeMap<String, u64>, Failure> {
        let head = self
            .client
            .branch(project, branch, self.cancellation)
            .await
            .map_err(|error| failure(&error))?
            .commit
            .id;
        let checks = self.pipeline_checks(project, &head).await?;
        Ok(checks
            .iter()
            .filter_map(|check| {
                Some((
                    check.label(),
                    u64::try_from(check.completed? - check.started?).ok()?,
                ))
            })
            .collect())
    }

    async fn merge_change(
        &self,
        reference: &str,
        head: &str,
        auto: bool,
    ) -> Result<MergeResult, Failure> {
        let (project, iid) = issue_parts(reference)?;
        let options = GitLabMergeOptions {
            sha: head.to_owned(),
            squash: None,
            should_remove_source_branch: None,
            auto_merge: auto,
        };
        match self
            .client
            .merge_merge_request(&project, iid, &options, self.cancellation)
            .await
        {
            Ok(request) if auto && request.state != GitLabState::Merged => Ok(MergeResult::Queued),
            Ok(request) => Ok(MergeResult::Merged(
                request
                    .merge_commit_sha
                    .or(request.squash_commit_sha)
                    .unwrap_or_else(|| head.to_owned()),
            )),
            Err(error) => Ok(match error.kind() {
                GitLabErrorKind::HeadMismatch => MergeResult::HeadMoved,
                GitLabErrorKind::NotMergeable => {
                    let request = self
                        .client
                        .merge_request(&project, iid, self.cancellation)
                        .await
                        .map_err(|error| failure(&error))?;
                    match mergeability(&request.detailed_merge_status) {
                        Mergeability::ReviewRequired(why) => MergeResult::ReviewRequired(why),
                        _ => MergeResult::Conflict(error.to_string()),
                    }
                }
                _ => MergeResult::Conflict(error.to_string()),
            }),
        }
    }

    async fn update(
        &self,
        reference: &str,
        head: &str,
        may_rebase: bool,
    ) -> Result<UpdateResult, Failure> {
        if !may_rebase {
            return Ok(UpdateResult::Unavailable);
        }
        let (project, iid) = issue_parts(reference)?;
        self.client
            .rebase_merge_request(&project, iid, false, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        let poll = GitLabPoll {
            interval: Duration::from_secs(5),
            attempts: 24,
        };
        let outcome = self
            .client
            .wait_for_rebase(&project, iid, head, None, poll, self.cancellation)
            .await
            .map_err(|error| failure(&error))?;
        Ok(match outcome {
            GitLabRebaseOutcome::Rebased { head } => UpdateResult::Updated(head),
            GitLabRebaseOutcome::Failed { .. } => UpdateResult::Conflict,
            GitLabRebaseOutcome::StillRunning => UpdateResult::Timeout,
        })
    }
}

/// Map a merge request to the run's view.
#[must_use]
pub fn change_view(reference: &str, request: &GitLabMergeRequest) -> ChangeRequest {
    let state = match request.state {
        GitLabState::Merged => ChangeState::Merged,
        GitLabState::Closed | GitLabState::Locked => ChangeState::Closed,
        _ => ChangeState::Open,
    };
    ChangeRequest {
        reference: reference.to_owned(),
        state,
        head: request.sha.clone().unwrap_or_default(),
        branch: request.source_branch.clone(),
        base: request.target_branch.clone(),
        draft: request.draft,
        merge_commit: request
            .merge_commit_sha
            .clone()
            .or_else(|| request.squash_commit_sha.clone()),
        url: request.web_url.clone(),
        mergeable: mergeability(&request.detailed_merge_status),
        queue: false,
        merge_base: request.base_sha().map(str::to_owned),
    }
}

/// The merge methods a project's merge method allows.
#[must_use]
pub fn project_methods(method: &GitLabMergeMethod) -> Vec<MergeMethod> {
    match method {
        GitLabMergeMethod::FastForward => vec![MergeMethod::Rebase],
        _ => vec![MergeMethod::Merge],
    }
}

impl RunForge for GitLabRunForge<'_> {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }

    fn read_epic<'a>(&'a self, epic: &'a str) -> RunFuture<'a, EpicView> {
        Box::pin(async move {
            let (group, iid) = epic_parts(epic)?;
            let item = GitLabEpicForge::new(self.client)
                .read_epic(
                    &EpicRef::GitLab {
                        group: group.clone(),
                        iid,
                    },
                    self.cancellation,
                )
                .await
                .map_err(other)?;
            Ok(EpicView {
                reference: epic.to_owned(),
                title: item.title,
                body: item.body,
                open: item.state == larch_core::epic_forge::ItemState::Open,
                url: format!("{}/groups/{group}/-/epics/{iid}", self.origin()),
            })
        })
    }

    fn write_epic_body<'a>(
        &'a self,
        epic: &'a str,
        before: &'a str,
        after: &'a str,
    ) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let (group, iid) = epic_parts(epic)?;
            let snapshot = self
                .owner()
                .read_snapshot(&group, iid, self.cancellation)
                .await
                .map_err(other)?;
            if snapshot.body != before {
                return Err(Failure::new(
                    FailureKind::Conflict,
                    "the epic description changed since it was read",
                ));
            }
            let request = IssueMutationRequest {
                repository: group,
                issue: iid,
                expected_updated_at: snapshot.updated_at,
                expected_state: snapshot.state,
                fields: BTreeSet::from([IssueMutationField::Body]),
                title: None,
                body: Some(after.to_owned()),
                labels: None,
                marker: None,
                lease: None,
            };
            self.owner()
                .apply(self.cancellation, &AUTHORIZATION, &request)
                .await
                .map(|_| ())
                .map_err(other)
        })
    }

    fn epic_children<'a>(&'a self, epic: &'a str) -> RunFuture<'a, Vec<Issue>> {
        Box::pin(async move {
            let (group, iid) = epic_parts(epic)?;
            let children = GitLabEpicForge::new(self.client)
                .list_children(&EpicRef::GitLab { group, iid }, self.cancellation)
                .await
                .map_err(other)?;
            let mut issues = Vec::new();
            for leaf in children.leaves {
                issues.push(self.issue(&leaf.reference.to_string()).await?);
            }
            Ok(issues)
        })
    }

    fn add_child<'a>(&'a self, epic: &'a str, issue: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let (group, iid) = epic_parts(epic)?;
            let (project, child) = issue_parts(issue)?;
            GitLabEpicForge::new(self.client)
                .add_child(
                    &EpicRef::GitLab { group, iid },
                    &EpicChildRef::GitLab {
                        project,
                        iid: child,
                    },
                    self.cancellation,
                )
                .await
                .map(|_| ())
                .map_err(other)
        })
    }

    fn remove_child<'a>(&'a self, _epic: &'a str, issue: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let (project, iid) = issue_parts(issue)?;
            let id = self
                .client
                .issue_work_item_id(&project, iid, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            let mut update = GitLabWorkItemUpdate::new(id);
            update.parent = Some(None);
            self.client
                .update_work_item(&update, self.cancellation)
                .await
                .map(|_| ())
                .map_err(|error| failure(&error))
        })
    }

    fn close_epic<'a>(&'a self, epic: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let (group, iid) = epic_parts(epic)?;
            GitLabEpicForge::new(self.client)
                .close_epic(&EpicRef::GitLab { group, iid }, self.cancellation)
                .await
                .map(|_| ())
                .map_err(other)
        })
    }

    fn read_issue<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Issue> {
        Box::pin(self.issue(issue))
    }

    fn set_status<'a>(&'a self, issue: &'a str, status: ChildStatus) -> RunFuture<'a, ()> {
        Box::pin(self.status(issue, status))
    }

    fn closed_by<'a>(&'a self, issue: &'a str) -> RunFuture<'a, Option<Closer>> {
        Box::pin(async move {
            let (project, iid) = issue_parts(issue)?;
            let closer = GitLabEpicForge::new(self.client)
                .closed_by(&EpicChildRef::GitLab { project, iid }, self.cancellation)
                .await
                .map_err(other)?;
            Ok(closer.map(|closer| match closer {
                ItemCloser::ChangeRequest { reference } => Closer::Change(reference),
                ItemCloser::Commit { .. } | ItemCloser::Other => Closer::Other,
            }))
        })
    }

    fn create_issue<'a>(
        &'a self,
        project_path: &'a str,
        title: &'a str,
        body: &'a str,
        labels: &'a [String],
    ) -> RunFuture<'a, String> {
        Box::pin(async move {
            let request = GitLabIssueCreateRequest {
                project: project(project_path)?,
                title: title.to_owned(),
                body: body.to_owned(),
                labels: labels.to_vec(),
                assign_authenticated_user: false,
            };
            let created = self
                .owner()
                .create(self.cancellation, &AUTHORIZATION, &request)
                .await
                .map_err(|error| other(error.message()))?;
            Ok(format!("{project_path}#{}", created.number))
        })
    }

    fn find_open_issue<'a>(
        &'a self,
        project_path: &'a str,
        title: &'a str,
    ) -> RunFuture<'a, Option<String>> {
        Box::pin(async move {
            let page = self
                .client
                .newest_open_issues(&project(project_path)?, 100, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            Ok(page
                .issues
                .iter()
                .find(|issue| issue.title == title)
                .map(|issue| format!("{project_path}#{}", issue.iid)))
        })
    }

    fn comments<'a>(&'a self, target: &'a str) -> RunFuture<'a, Vec<Comment>> {
        Box::pin(self.notes(target))
    }

    fn post_comment<'a>(&'a self, target: &'a str, body: &'a str) -> RunFuture<'a, String> {
        Box::pin(async move {
            if target.contains('&') {
                let id = self.epic_id(target).await?;
                return self
                    .client
                    .create_work_item_note(id, body, self.cancellation)
                    .await
                    .map_err(|error| failure(&error));
            }
            let (project, iid) = issue_parts(target)?;
            let note = if target.contains('!') {
                self.client
                    .create_merge_request_note(&project, iid, body, self.cancellation)
                    .await
            } else {
                self.client
                    .create_issue_note(&project, iid, body, self.cancellation)
                    .await
            }
            .map_err(|error| failure(&error))?;
            Ok(note.id.to_string())
        })
    }

    fn edit_comment<'a>(
        &'a self,
        target: &'a str,
        id: &'a str,
        body: &'a str,
    ) -> RunFuture<'a, ()> {
        Box::pin(async move {
            if target.contains('&') {
                return self
                    .client
                    .update_work_item_note(id, body, self.cancellation)
                    .await
                    .map_err(|error| failure(&error));
            }
            if target.contains('!') {
                return Err(other("merge request notes are never edited"));
            }
            let (project, iid) = issue_parts(target)?;
            let note = id.parse::<u64>().map_err(other)?;
            self.client
                .update_issue_note(&project, iid, note, body, self.cancellation)
                .await
                .map(|_| ())
                .map_err(|error| failure(&error))
        })
    }

    fn read_change<'a>(&'a self, change: &'a str) -> RunFuture<'a, ChangeRequest> {
        Box::pin(self.change(change))
    }

    fn find_change<'a>(
        &'a self,
        project_path: &'a str,
        branch: &'a str,
    ) -> RunFuture<'a, Option<ChangeRequest>> {
        Box::pin(async move {
            let requests = self
                .client
                .open_merge_requests_from(&project(project_path)?, branch, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            Ok(requests
                .first()
                .map(|request| change_view(&format!("{project_path}!{}", request.iid), request)))
        })
    }

    fn create_change<'a>(
        &'a self,
        project_path: &'a str,
        branch: &'a str,
        title: &'a str,
        body: &'a str,
        draft: bool,
        labels: &'a [String],
    ) -> RunFuture<'a, ChangeRequest> {
        Box::pin(async move {
            let path = project(project_path)?;
            let settings = self
                .client
                .project(&path, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            let request = GitLabMergeRequestCreate {
                source_branch: branch.to_owned(),
                target_branch: settings.default_branch.unwrap_or_else(|| "main".to_owned()),
                title: if draft {
                    format!("Draft: {title}")
                } else {
                    title.to_owned()
                },
                description: Some(body.to_owned()),
                labels: labels.to_vec(),
                squash: None,
                remove_source_branch: None,
            };
            let created = self
                .client
                .create_merge_request(&path, &request, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            Ok(change_view(
                &format!("{project_path}!{}", created.iid),
                &created,
            ))
        })
    }

    fn diff<'a>(
        &'a self,
        project_path: &'a str,
        base: &'a str,
        head: &'a str,
    ) -> RunFuture<'a, Change> {
        Box::pin(async move {
            let compare = self
                .client
                .compare(&project(project_path)?, base, head, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            Ok(compare
                .diffs
                .iter()
                .map(|diff| (diff.new_path.clone(), parse_patch(&diff.diff)))
                .collect())
        })
    }

    fn checks<'a>(&'a self, project_path: &'a str, sha: &'a str) -> RunFuture<'a, Vec<Check>> {
        Box::pin(async move { self.pipeline_checks(&project(project_path)?, sha).await })
    }

    fn retry_job<'a>(&'a self, project_path: &'a str, job: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let job = job.parse::<u64>().map_err(other)?;
            self.client
                .retry_job(&project(project_path)?, job, self.cancellation)
                .await
                .map(|_| ())
                .map_err(|error| failure(&error))
        })
    }

    fn base_durations<'a>(
        &'a self,
        project_path: &'a str,
        branch: &'a str,
    ) -> RunFuture<'a, BTreeMap<String, u64>> {
        Box::pin(async move { self.durations(&project(project_path)?, branch).await })
    }

    fn settings<'a>(&'a self, project_path: &'a str) -> RunFuture<'a, RepoSettings> {
        Box::pin(async move {
            let settings = self
                .client
                .project(&project(project_path)?, self.cancellation)
                .await
                .map_err(|error| failure(&error))?;
            Ok(RepoSettings {
                default_branch: settings
                    .default_branch
                    .clone()
                    .unwrap_or_else(|| "main".to_owned()),
                methods: project_methods(&settings.merge_method),
                requires_checks: settings.only_allow_merge_if_pipeline_succeeds,
                merge_without_checks: !settings.only_allow_merge_if_pipeline_succeeds,
                clone_url: format!("{}/{project_path}.git", self.origin()),
            })
        })
    }

    fn update_branch<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        may_rebase: bool,
    ) -> RunFuture<'a, UpdateResult> {
        Box::pin(self.update(change, head, may_rebase))
    }

    fn mark_ready<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let (project, iid) = issue_parts(change)?;
            self.client
                .set_merge_request_draft(&project, iid, false, self.cancellation)
                .await
                .map(|_| ())
                .map_err(|error| failure(&error))
        })
    }

    fn merge<'a>(
        &'a self,
        change: &'a str,
        head: &'a str,
        _method: MergeMethod,
    ) -> RunFuture<'a, MergeResult> {
        Box::pin(self.merge_change(change, head, false))
    }

    fn enqueue<'a>(&'a self, change: &'a str, head: &'a str) -> RunFuture<'a, MergeResult> {
        Box::pin(self.merge_change(change, head, true))
    }

    fn close_change<'a>(&'a self, change: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            let (project, iid) = issue_parts(change)?;
            self.client
                .close_merge_request(&project, iid, self.cancellation)
                .await
                .map(|_| ())
                .map_err(|error| failure(&error))
        })
    }

    fn branch<'a>(&'a self, project_path: &'a str, name: &'a str) -> RunFuture<'a, Option<Branch>> {
        Box::pin(async move {
            let path = project(project_path)?;
            match self.client.branch(&path, name, self.cancellation).await {
                Ok(branch) => {
                    let settings = self
                        .client
                        .project(&path, self.cancellation)
                        .await
                        .map_err(|error| failure(&error))?;
                    Ok(Some(Branch {
                        protected: branch.protected,
                        default: settings.default_branch.as_deref() == Some(name),
                    }))
                }
                Err(error) if error.kind() == GitLabErrorKind::NotFoundOrNoAccess => Ok(None),
                Err(error) => Err(failure(&error)),
            }
        })
    }

    fn delete_branch<'a>(&'a self, project_path: &'a str, name: &'a str) -> RunFuture<'a, ()> {
        Box::pin(async move {
            self.client
                .delete_branch(&project(project_path)?, name, self.cancellation)
                .await
                .map_err(|error| failure(&error))
        })
    }

    fn commit_tags<'a>(
        &'a self,
        project_path: &'a str,
        sha: &'a str,
    ) -> RunFuture<'a, Vec<String>> {
        Box::pin(async move {
            self.client
                .commit_tags(&project(project_path)?, sha, self.cancellation)
                .await
                .map_err(|error| failure(&error))
        })
    }
}

#[cfg(test)]
mod tests;
