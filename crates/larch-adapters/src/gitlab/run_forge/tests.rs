#[cfg(test)]
mod gitlab_run_forge_tests {
    use super::super::*;
    use larch_core::gitlab::GitLabErrorKind;

    fn job(status: &str, reason: Option<&str>, allow_failure: bool) -> GitLabJob {
        serde_json::from_value(serde_json::json!({
            "id": 5,
            "name": "test",
            "stage": "check",
            "status": status,
            "failure_reason": reason,
            "allow_failure": allow_failure,
            "started_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:01:00Z"
        }))
        .expect("job")
    }

    #[test]
    fn jobs_map_with_failure_reasons() {
        let infra = job_check(
            &job("failed", Some("runner_system_failure"), false),
            false,
            "https://gl",
            "g/p",
        );
        assert!(infra.infra.is_some());
        assert_eq!(infra.label(), "check/test");
        assert_eq!(infra.url, "https://gl/g/p/-/jobs/5");
        let script = job_check(
            &job("failed", Some("script_failure"), false),
            false,
            "https://gl",
            "g/p",
        );
        assert_eq!(script.infra, None);
        let fetch = job_check(
            &job("failed", Some("script_failure"), false),
            true,
            "https://gl",
            "g/p",
        );
        assert_eq!(fetch.infra.as_deref(), Some("source-fetch"));
        assert_eq!(
            job_check(&job("failed", None, true), false, "", "").state,
            CheckState::Done(Conclusion::Neutral)
        );
        assert_eq!(
            job_check(&job("manual", None, false), false, "", "").state,
            CheckState::WaitingApproval
        );
        assert_eq!(
            job_check(&job("running", None, false), false, "", "").state,
            CheckState::Running
        );
        assert_eq!(
            job_check(&job("pending", None, false), false, "", "").state,
            CheckState::Pending
        );
        assert_eq!(
            job_check(&job("success", None, false), false, "", "").state,
            CheckState::Done(Conclusion::Success)
        );
        assert_eq!(
            job_check(&job("skipped", None, false), false, "", "").state,
            CheckState::Done(Conclusion::Skipped)
        );
        assert_eq!(
            job_check(&job("canceled", None, false), false, "", "").state,
            CheckState::Done(Conclusion::Cancelled)
        );
    }

    #[test]
    fn merge_statuses_and_methods_map() {
        use GitLabDetailedMergeStatus as S;
        assert_eq!(mergeability(&S::Mergeable), Mergeability::Clean);
        assert_eq!(mergeability(&S::NeedRebase), Mergeability::Behind);
        assert_eq!(mergeability(&S::Conflict), Mergeability::Conflict);
        assert_eq!(mergeability(&S::CiStillRunning), Mergeability::Pending);
        assert!(matches!(
            mergeability(&S::NotApproved),
            Mergeability::ReviewRequired(_)
        ));
        assert_eq!(
            project_methods(&GitLabMergeMethod::FastForward),
            [MergeMethod::Rebase]
        );
        assert_eq!(
            project_methods(&GitLabMergeMethod::Merge),
            [MergeMethod::Merge]
        );
        assert_eq!(
            lifecycle_status(GitLabLifecycle::Implementing),
            Some(ChildStatus::InProgress)
        );
        assert_eq!(
            lifecycle_status(GitLabLifecycle::Open),
            Some(ChildStatus::ToDo)
        );
        assert_eq!(lifecycle_status(GitLabLifecycle::Done), None);
    }

    #[test]
    fn merge_requests_map_and_references_split() {
        let request: GitLabMergeRequest = serde_json::from_value(serde_json::json!({
            "id": 1, "iid": 4, "project_id": 2, "title": "t", "state": "merged", "draft": false,
            "source_branch": "b", "target_branch": "main", "sha": "abc1234",
            "diff_refs": {"base_sha": "base123"}, "detailed_merge_status": "mergeable",
            "merge_commit_sha": "def5678", "web_url": "https://gl/g/p/-/merge_requests/4"
        }))
        .expect("merge request");
        let view = change_view("g/p!4", &request);
        assert_eq!(view.state, ChangeState::Merged);
        assert_eq!(view.merge_commit.as_deref(), Some("def5678"));
        assert_eq!(view.merge_base.as_deref(), Some("base123"));
        assert!(issue_parts("g/p#3").is_ok());
        assert!(issue_parts("g/p!3").is_ok());
        assert!(issue_parts("g&3").is_err());
        assert!(epic_parts("g&3").is_ok());
        assert!(epic_parts("g/p#3").is_err());
        let denied = failure(&GitLabError::new(GitLabErrorKind::NoPermission, None, "no"));
        assert_eq!(denied.kind, FailureKind::Denied);
        assert_eq!(
            failure(&GitLabError::new(GitLabErrorKind::HeadMismatch, None, "x")).kind,
            FailureKind::Conflict
        );
        assert_eq!(
            failure(&GitLabError::new(
                GitLabErrorKind::NotFoundOrNoAccess,
                None,
                "x"
            ))
            .kind,
            FailureKind::NotFound
        );
    }
}
