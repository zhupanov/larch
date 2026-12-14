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

    #[test]
    fn compares_map_modes_collapsed_and_opaque_files_and_refuse_partial_answers() {
        use larch_core::{
            gitlab::{GitLabCompare, GitLabRepositoryFile},
            implement_epic::identity::Patch,
        };
        let compare: GitLabCompare = serde_json::from_value(serde_json::json!({
            "compare_timeout": false,
            "diffs": [
                {"old_path": "run.sh", "new_path": "run.sh", "a_mode": "100755", "b_mode": "100644", "diff": ""},
                {"old_path": "t.md", "new_path": "t.md", "a_mode": "100644", "b_mode": "100644", "diff": "", "collapsed": true},
                {"old_path": "big", "new_path": "big", "diff": "", "too_large": true, "collapsed": true},
                {"old_path": "a\tb", "new_path": "a\\b", "renamed_file": true, "new_file": false, "diff": "@@ -1 +1 @@\n-a\n+b\n"}
            ]
        }))
        .expect("compare");
        let files = comparison(compare).expect("comparison").files;
        assert_eq!(
            (files[0].old_mode.as_str(), files[0].new_mode.as_str()),
            ("100755", "100644")
        );
        assert_eq!(files[0].patch, Patch::Text(Vec::new()));
        assert_eq!(files[1].patch, Patch::Collapsed);
        assert_eq!(files[2].patch, Patch::TooLarge);
        assert_eq!(files[2].old_mode, "0", "a missing mode reads as absent");
        assert_eq!(
            (files[3].old_path.as_str(), files[3].new_path.as_str()),
            ("a\tb", "a\\b")
        );
        assert!(files[3].renamed);
        let timed_out: GitLabCompare =
            serde_json::from_value(serde_json::json!({"compare_timeout": true, "diffs": []}))
                .expect("compare");
        assert!(
            comparison(timed_out).is_err(),
            "a timed-out compare is partial"
        );
        let no_diffs: GitLabCompare =
            serde_json::from_value(serde_json::json!({"commits": []})).expect("compare");
        assert!(
            comparison(no_diffs).is_err(),
            "no diffs array is incomplete"
        );
        let file = |encoding: &str, content: &str| GitLabRepositoryFile {
            blob_id: Some("b1".to_owned()),
            encoding: Some(encoding.to_owned()),
            content: content.to_owned(),
        };
        assert_eq!(
            file_content(&file("base64", "YWJj\nZA==")).expect("decoded"),
            b"abcd"
        );
        assert_eq!(
            file_content(&file("text", "plain")).expect("text"),
            b"plain"
        );
        assert!(file_content(&file("base64", "!!")).is_err());
    }

    #[test]
    fn access_levels_map_to_tiers() {
        let tier = |level: u16| access_tier(GitLabAccessLevel(level));
        assert_eq!(tier(5), AccessTier::None);
        assert_eq!(tier(10), AccessTier::Read);
        assert_eq!(tier(15), AccessTier::Read);
        assert_eq!(tier(20), AccessTier::Read);
        assert_eq!(tier(30), AccessTier::Write);
        assert_eq!(tier(40), AccessTier::Maintain);
        assert_eq!(tier(50), AccessTier::Admin);
        assert!(AccessTier::None < AccessTier::Read && AccessTier::Maintain < AccessTier::Admin);
        let user: larch_core::gitlab::GitLabUser =
            serde_json::from_value(serde_json::json!({"id": 7, "username": "ann", "name": "Ann"}))
                .expect("user");
        assert_eq!(
            account(&user),
            Account {
                id: "7".to_owned(),
                login: "ann".to_owned()
            }
        );
    }

    #[test]
    fn description_changes_map_to_distinct_editors_in_note_order() {
        use serde_json::json;
        let note = |system: bool, body: &str, author: Value| json!({"id": 1, "body": body, "system": system, "author": author});
        let user = |id: u64, name: &str| json!({"id": id, "username": name});
        assert_eq!(description_editors(&[]).expect("never edited"), []);
        let editors = description_editors(&[
            note(true, "changed the description", user(1, "ann")),
            note(false, "changed the description", user(3, "eve")),
            note(true, "added ~bug label", user(4, "lin")),
            note(true, "changed the description", user(2, "bob")),
            note(true, "changed the description", user(1, "ann")),
        ])
        .expect("editors");
        assert_eq!(
            editors
                .iter()
                .map(|editor| editor.login.as_str())
                .collect::<Vec<_>>(),
            ["ann", "bob"]
        );
        for unnamed in [Value::Null, json!({"id": 9}), user(9, "")] {
            assert!(
                description_editors(&[note(true, "changed the description", unnamed)]).is_err()
            );
        }
        assert!(
            description_editors(&[note(true, "added ~bug label", Value::Null)]).is_ok(),
            "only a description change must name its author"
        );
    }
}
