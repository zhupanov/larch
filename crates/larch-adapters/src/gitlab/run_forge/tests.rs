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
        // Each kind keeps the reason protocol 1 printed.
        for (status, kind, why) in [
            (S::NotApproved, ReviewKind::Approval, "notapproved"),
            (
                S::DiscussionsNotResolved,
                ReviewKind::Thread,
                "discussionsnotresolved",
            ),
            (S::RequestedChanges, ReviewKind::Changes, "requestedchanges"),
            (
                S::StatusChecksMustPass,
                ReviewKind::Other,
                "statuschecksmustpass",
            ),
            (
                S::JiraAssociationMissing,
                ReviewKind::Other,
                "jiraassociationmissing",
            ),
            (
                S::SecurityPolicyViolations,
                ReviewKind::Other,
                "securitypolicyviolations",
            ),
            (
                S::from_wire("external_status_checks"),
                ReviewKind::Other,
                "other(\"external_status_checks\")",
            ),
            (
                S::from_wire("blocked_status"),
                ReviewKind::Other,
                "other(\"blocked_status\")",
            ),
        ] {
            assert_eq!(
                mergeability(&status),
                Mergeability::ReviewRequired(Review::new(kind, why))
            );
        }
        assert_eq!(
            squash_policy(Some(&GitLabSquashOption::Always)),
            SquashPolicy::Always
        );
        assert_eq!(
            squash_policy(Some(&GitLabSquashOption::DefaultOn)),
            SquashPolicy::DefaultOn
        );
        assert_eq!(
            squash_policy(Some(&GitLabSquashOption::Never)),
            SquashPolicy::Never
        );
        assert_eq!(squash_policy(None), SquashPolicy::DefaultOff);
        let paid: larch_core::gitlab::GitLabApprovals =
            serde_json::from_str(r#"{"approvals_left":0,"approved":true}"#).expect("approvals");
        assert_eq!(
            approvals(Ok(&paid)),
            Approvals {
                left: Some(0),
                approved: Some(true)
            }
        );
        let missing = GitLabError::new(GitLabErrorKind::NotFoundOrNoAccess, Some(404), "x");
        assert_eq!(approvals(Err(&missing)), Approvals::default());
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

    fn request(sha: &str, error: Option<&str>, running: Option<bool>) -> GitLabMergeRequest {
        serde_json::from_value(serde_json::json!({
            "id": 1, "iid": 4, "project_id": 2, "title": "t", "state": "opened",
            "source_branch": "b", "target_branch": "main", "sha": sha,
            "detailed_merge_status": "need_rebase", "merge_error": error,
            "rebase_in_progress": running, "web_url": "u"
        }))
        .expect("merge request")
    }

    #[test]
    fn a_rebase_ends_on_a_new_head_or_a_new_error() {
        let failed = |error: &str| Some(RebaseResult::Failed(error.to_owned()));
        // A moved head is a rebase; a run in progress waits first.
        let mut watch = RebaseWatch::new("old", None);
        assert_eq!(watch.poll(&request("new", None, Some(true))), None);
        assert_eq!(
            watch.poll(&request("new", None, Some(false))),
            Some(RebaseResult::Rebased("new".to_owned()))
        );
        // A new error fails; the error the MR already had does not.
        let mut watch = RebaseWatch::new("old", Some("before"));
        assert_eq!(watch.poll(&request("old", Some("before"), None)), None);
        assert_eq!(
            watch.poll(&request("old", Some("after"), None)),
            failed("after")
        );
        // The old error coming back after a poll without one is new.
        let mut watch = RebaseWatch::new("old", Some("before"));
        assert_eq!(watch.poll(&request("old", None, Some(false))), None);
        assert_eq!(
            watch.poll(&request("old", Some("before"), None)),
            failed("before")
        );
        // At the limit: the old error still there fails; still running or
        // no change at all is a timeout.
        let mut watch = RebaseWatch::new("old", Some("before"));
        let last = request("old", Some("before"), None);
        assert_eq!(watch.poll(&last), None);
        assert_eq!(
            watch.at_limit(&last),
            RebaseResult::Failed("before".to_owned())
        );
        let mut watch = RebaseWatch::new("old", None);
        let running = request("old", None, Some(true));
        assert_eq!(watch.poll(&running), None);
        assert_eq!(
            watch.at_limit(&running),
            RebaseResult::Timeout("still being rebased".to_owned())
        );
        let idle = request("old", None, Some(false));
        assert_eq!(
            watch.at_limit(&idle),
            RebaseResult::Timeout("ran, and its head is unchanged".to_owned())
        );
        assert_eq!(
            RebaseWatch::new("old", None).at_limit(&idle),
            RebaseResult::Timeout("not started".to_owned())
        );
        assert_eq!(RebaseWait::PROTOCOL_2.polls(), 30);
        assert_eq!(RebaseWait::PROTOCOL_1.polls(), 24);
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
        assert_eq!((view.squash, view.squash_on_merge), (None, None));
        assert!(!view.checking);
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
