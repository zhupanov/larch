#[cfg(test)]
mod github_run_forge_tests {
    use super::super::*;

    #[test]
    fn titles_carry_the_status() {
        assert_eq!(
            title_status(&format!("{IMPLEMENTING_PREFIX}Fix"), true),
            Some(ChildStatus::InProgress)
        );
        assert_eq!(title_status(&format!("{DONE_PREFIX}Fix"), true), None);
        assert_eq!(title_status("Fix", true), Some(ChildStatus::ToDo));
        assert_eq!(title_status("Fix", false), None);
        assert_eq!(
            status_title(&format!("{IMPLEMENTING_PREFIX}Fix"), ChildStatus::Done),
            format!("{DONE_PREFIX}Fix")
        );
        assert_eq!(
            status_title(&format!("{DONE_PREFIX}Fix"), ChildStatus::InProgress),
            format!("{IMPLEMENTING_PREFIX}Fix")
        );
        assert_eq!(
            status_title(&format!("{DONE_PREFIX}Fix"), ChildStatus::ToDo),
            "Fix"
        );
        assert_eq!(status_title("Fix", ChildStatus::NotPlanned), "Fix");
    }

    #[test]
    fn issues_map_with_their_trust() {
        let value = json!({
            "repository_url": "https://api.github.com/repos/o/r",
            "number": 7,
            "title": format!("{IMPLEMENTING_PREFIX}Do it"),
            "body": "B",
            "state": "open",
            "author_association": "MEMBER",
            "labels": [{"name": "bug"}],
            "html_url": "https://github.com/o/r/issues/7"
        });
        let issue = issue_view(&value);
        assert_eq!(issue.reference, "o/r#7");
        assert_eq!(issue.status, Some(ChildStatus::InProgress));
        assert!(issue.author_trusted && issue.open);
        assert_eq!(issue.labels, ["bug"]);
        let stranger = issue_view(&json!({"state": "closed", "author_association": "NONE"}));
        assert!(!stranger.author_trusted && !stranger.open);
        assert_eq!(stranger.reference, "");
    }

    #[test]
    fn merge_states_and_answers_map() {
        assert_eq!(mergeability("clean", ""), Mergeability::Clean);
        assert_eq!(mergeability("behind", ""), Mergeability::Behind);
        assert_eq!(mergeability("dirty", ""), Mergeability::Conflict);
        assert!(matches!(
            mergeability("blocked", "REVIEW_REQUIRED"),
            Mergeability::ReviewRequired(_)
        ));
        assert!(matches!(
            mergeability("blocked", "CHANGES_REQUESTED"),
            Mergeability::ReviewRequired(_)
        ));
        assert_eq!(mergeability("blocked", "APPROVED"), Mergeability::Pending);
        assert_eq!(
            merge_result(200, "", "abc1234"),
            MergeResult::Merged("abc1234".to_owned())
        );
        assert_eq!(
            merge_result(409, "Head branch was modified", ""),
            MergeResult::HeadMoved
        );
        assert_eq!(
            merge_result(405, "Merge commits are not allowed", ""),
            MergeResult::MethodNotAllowed
        );
        assert!(matches!(
            merge_result(405, "At least 1 approving review is required", ""),
            MergeResult::ReviewRequired(_)
        ));
        assert!(matches!(
            merge_result(405, "Pull Request is not mergeable", ""),
            MergeResult::Conflict(_)
        ));
    }

    #[test]
    fn actions_jobs_classify_infrastructure_narrowly() {
        let job = json!({
            "id": 9,
            "name": "test",
            "status": "completed",
            "conclusion": "failure",
            "started_at": "2026-01-01T00:00:00Z",
            "completed_at": "2026-01-01T00:02:00Z",
            "html_url": "u",
            "steps": [
                {"name": "Set up job", "conclusion": "success"},
                {"name": "Run actions/checkout@v4", "conclusion": "failure"}
            ]
        });
        let check = job_check("ci", &job, &[]);
        assert_eq!(check.infra.as_deref(), Some("source-fetch"));
        assert_eq!(check.label(), "ci/test");
        assert_eq!(
            check
                .completed
                .zip(check.started)
                .map(|(end, start)| end - start),
            Some(120)
        );
        let code = json!({"id": 1, "name": "t", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Run tests", "conclusion": "failure"}
        ]});
        assert_eq!(job_check("ci", &code, &[]).infra, None);
        let lost = job_check(
            "ci",
            &code,
            &["The runner has received a shutdown signal.".to_owned()],
        );
        assert_eq!(lost.infra.as_deref(), Some("runner-lost"));
        assert_eq!(
            job_check("ci", &json!({"status": "waiting"}), &[]).state,
            CheckState::WaitingApproval
        );
        assert_eq!(
            job_check("ci", &json!({"status": "queued"}), &[]).state,
            CheckState::Pending
        );
        assert_eq!(
            job_check("ci", &json!({"status": "in_progress"}), &[]).state,
            CheckState::Running
        );
        let status = status_check(
            &json!({"id": 3, "context": "deploy", "state": "error", "target_url": "t"}),
        );
        assert_eq!(status.state, CheckState::Done(Conclusion::Failure));
        assert_eq!(
            status_check(&json!({"state": "pending"})).state,
            CheckState::Pending
        );
        let mut checks = vec![check, status];
        mark_required(
            &mut checks,
            &BTreeSet::from(["deploy".to_owned(), "ci/test".to_owned()]),
        );
        assert!(checks.iter().all(|check| check.required));
    }

    #[test]
    fn references_split_and_failures_classify() {
        assert!(parts("o/r#3").is_ok());
        assert!(parts("nope").is_err());
        assert!(repository("x").is_err());
        let denied = status_failure(403, &json!({"message": "no"}), "/x");
        assert_eq!(denied.kind, FailureKind::Denied);
        assert_eq!(
            status_failure(404, &Value::Null, "/x").kind,
            FailureKind::NotFound
        );
        assert_eq!(
            status_failure(409, &Value::Null, "/x").kind,
            FailureKind::Conflict
        );
        assert_eq!(
            status_failure(422, &Value::Null, "/x").kind,
            FailureKind::Rejected
        );
        assert_eq!(
            status_failure(500, &Value::Null, "/x").kind,
            FailureKind::Other
        );
    }

    /// A service whose answers depend only on the method and path; `graphql`
    /// is the answer to every GraphQL request.
    fn routed(graphql: &'static str) -> OctocrabGitHubService {
        use http_body_util::Full;
        let client = octocrab::OctocrabBuilder::new_empty()
            .with_service(tower::service_fn(move |request: http::Request<octocrab::OctoBody>| {
                let path = request.uri().path().to_owned();
                let (status, body): (u16, String) = match (request.method().as_str(), path.as_str()) {
                    (_, "/graphql") => (200, graphql.to_owned()),
                    ("GET", "/repos/o/r/issues/7") => (200, json!({
                        "repository_url": "https://api.github.com/repos/o/r", "number": 7, "title": "T",
                        "body": "```reformat\nmake fmt\n```\n", "state": "open", "author_association": "MEMBER",
                        "labels": [], "html_url": "u"
                    }).to_string()),
                    ("GET", "/repos/o/r/pulls/7") => (200, json!({
                        "state": "open", "merged": false, "head": {"sha": "abc1234", "ref": "b", "repo": null},
                        "base": {"ref": "main"}, "draft": false, "html_url": "u", "mergeable_state": "clean"
                    }).to_string()),
                    ("GET", "/repos/o/r/pulls/8") => (200, json!({
                        "state": "open", "merged": false,
                        "head": {"sha": "abc1234", "ref": "b", "repo": {"full_name": "o/r"}},
                        "base": {"ref": "main"}, "draft": false, "html_url": "u", "mergeable_state": "clean"
                    }).to_string()),
                    ("GET", "/repos/o/r/compare/main...abc1234") => (200, json!({
                        "behind_by": 2, "merge_base_commit": {"sha": "base123"}, "files": []
                    }).to_string()),
                    ("PUT", "/repos/o/r/pulls/7/merge") => (403, json!({"message": "Resource not accessible"}).to_string()),
                    _ => (404, "{}".to_owned()),
                };
                std::future::ready(Ok::<_, std::convert::Infallible>(
                    http::Response::builder()
                        .status(status)
                        .header("content-type", "application/json")
                        .body(Full::new(bytes::Bytes::from(body)))
                        .expect("response"),
                ))
            }))
            .with_auth(octocrab::AuthState::None)
            .build()
            .expect("client");
        OctocrabGitHubService::with_test_client(client)
    }

    #[test]
    fn trust_fails_closed_a_stale_base_is_behind_and_a_denied_merge_is_denied() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(routed_checks());
    }

    async fn routed_checks() {
        let cancellation = crate::runtime::Cancellation::new();
        let failing = routed(r#"{"errors":[{"message":"no access"}]}"#);
        let forge = GitHubRunForge::new(&failing, &cancellation);
        let issue = forge.read_issue("o/r#7").await.expect("issue");
        assert!(issue.author_trusted, "a member author is trusted");
        assert!(
            !issue.editor_trusted,
            "a failed editor lookup leaves the edit untrusted"
        );
        let change = forge.read_change("o/r#7").await.expect("change");
        assert_eq!(
            change.mergeable,
            Mergeability::Behind,
            "the base is ahead of the head"
        );
        assert_eq!(change.merge_base.as_deref(), Some("base123"));
        assert_eq!(
            change.source_project, "",
            "a deleted fork's source is unknown, not the target"
        );
        assert_eq!(
            forge
                .read_change("o/r#8")
                .await
                .expect("change")
                .source_project,
            "o/r"
        );
        let denied = forge
            .merge("o/r#7", "abc1234", MergeMethod::Squash)
            .await
            .expect_err("denied");
        assert_eq!(denied.kind, FailureKind::Denied);
        let never_edited = routed(r#"{"data":{"repository":{"issue":{"editor":null}}}}"#);
        let forge = GitHubRunForge::new(&never_edited, &cancellation);
        assert!(
            forge
                .read_issue("o/r#7")
                .await
                .expect("issue")
                .editor_trusted,
            "an unedited issue is the author's"
        );
        assert_eq!(
            editor_login(&json!({"repository": {"issue": {"editor": {"login": "eve"}}}}))
                .as_deref(),
            Some("eve")
        );
    }

    /// A service that answers the comparison, tree, and blob reads of
    /// `compare`, `merge_base`, `blob_id`, and `raw_file`.
    fn trees() -> OctocrabGitHubService {
        use http_body_util::Full;
        let client = octocrab::OctocrabBuilder::new_empty()
            .with_service(tower::service_fn(move |request: http::Request<octocrab::OctoBody>| {
                let path = request.uri().path().to_owned();
                let many: Vec<Value> = (0..300)
                    .map(|index| json!({"filename": format!("f{index}"), "status": "added", "sha": "s"}))
                    .collect();
                let (status, body) = match path.as_str() {
                    "/repos/o/r/compare/main...h1" => (200, json!({
                        "merge_base_commit": {"sha": "mb"},
                        "files": [
                            {"filename": "dir/run.sh", "status": "modified", "sha": "new-blob",
                             "patch": "@@ -1 +1 @@\n-a\n+b\n"},
                            {"filename": "gone.bin", "status": "removed", "sha": "x"}
                        ]
                    })),
                    "/repos/o/r/compare/main...many" => (200, json!({
                        "merge_base_commit": {"sha": "mb"}, "files": many
                    })),
                    "/repos/o/r/compare/main...cut" => (200, json!({
                        "merge_base_commit": {"sha": "cut-base"},
                        "files": [{"filename": "x", "status": "modified", "sha": "s", "patch": "@@\n+a\n"}]
                    })),
                    "/repos/o/r/compare/main...bare" => (200, json!({"merge_base_commit": {"sha": "mb"}})),
                    "/repos/o/r/compare/ra...rb" => (200, json!({"merge_base_commit": {"sha": "ra"}})),
                    "/repos/o/r/git/trees/mb" => (200, json!({"truncated": false, "tree": [
                        {"path": "dir", "type": "tree", "sha": "t1"},
                        {"path": "gone.bin", "type": "blob", "mode": "100644", "sha": "old-blob"}
                    ]})),
                    "/repos/o/r/git/trees/h1" => (200, json!({"truncated": false, "tree": [
                        {"path": "dir", "type": "tree", "sha": "t2"}
                    ]})),
                    "/repos/o/r/git/trees/t1" => (200, json!({"tree": [
                        {"path": "run.sh", "type": "blob", "mode": "100755", "sha": "base-blob"}
                    ]})),
                    "/repos/o/r/git/trees/t2" => (200, json!({"tree": [
                        {"path": "run.sh", "type": "blob", "mode": "100644", "sha": "new-blob"}
                    ]})),
                    "/repos/o/r/git/trees/cut-base" => (200, json!({"truncated": true, "tree": []})),
                    "/repos/o/r/git/blobs/new-blob" => (200, json!({"encoding": "base64", "content": "YWJj\n"})),
                    _ => (404, json!({})),
                };
                std::future::ready(Ok::<_, std::convert::Infallible>(
                    http::Response::builder()
                        .status(status)
                        .header("content-type", "application/json")
                        .body(Full::new(bytes::Bytes::from(body.to_string())))
                        .expect("response"),
                ))
            }))
            .with_auth(octocrab::AuthState::None)
            .build()
            .expect("client");
        OctocrabGitHubService::with_test_client(client)
    }

    #[test]
    fn comparisons_read_modes_and_blobs_from_trees_and_refuse_partial_answers() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(tree_checks());
    }

    async fn tree_checks() {
        use larch_core::implement_epic::identity::Patch;
        let cancellation = crate::runtime::Cancellation::new();
        let service = trees();
        let forge = GitHubRunForge::new(&service, &cancellation);
        let comparison = forge.compare("o/r", "main", "h1").await.expect("compare");
        assert_eq!(comparison.merge_base.as_deref(), Some("mb"));
        let script = &comparison.files[0];
        assert_eq!(
            (script.old_mode.as_str(), script.new_mode.as_str()),
            ("100755", "100644"),
            "modes come from the trees at the merge base and the head"
        );
        assert_eq!(script.blob.as_deref(), Some("new-blob"));
        let gone = &comparison.files[1];
        assert!(gone.deleted);
        assert_eq!(gone.patch, Patch::Collapsed, "no patch is rebuilt");
        assert_eq!(
            (gone.old_mode.as_str(), gone.new_mode.as_str()),
            ("100644", "0")
        );
        assert_eq!(
            gone.blob.as_deref(),
            Some("old-blob"),
            "a deleted file's blob is the merge base's"
        );
        assert!(
            forge.compare("o/r", "main", "many").await.is_err(),
            "300 files may be cut short"
        );
        assert!(
            forge.compare("o/r", "main", "cut").await.is_err(),
            "a truncated tree is an error"
        );
        assert!(
            forge.compare("o/r", "main", "bare").await.is_err(),
            "a comparison with no files is incomplete"
        );
        assert_eq!(
            forge
                .merge_base("o/r", "ra", "rb")
                .await
                .expect("base")
                .as_deref(),
            Some("ra")
        );
        assert_eq!(
            forge.merge_base("o/r", "ra", "zz").await.expect("none"),
            None
        );
        assert_eq!(
            forge
                .blob_id("o/r", "dir/run.sh", "mb")
                .await
                .expect("blob")
                .as_deref(),
            Some("base-blob")
        );
        assert_eq!(
            forge.blob_id("o/r", "dir/none", "mb").await.expect("none"),
            None
        );
        assert_eq!(
            forge
                .raw_file("o/r", "dir/run.sh", "h1")
                .await
                .expect("raw")
                .as_deref(),
            Some(&b"abc"[..])
        );
    }
}
