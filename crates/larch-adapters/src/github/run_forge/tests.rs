#[cfg(test)]
mod github_run_forge_tests {
    use super::super::*;
    use larch_core::implement_epic::{
        authority::session_comments,
        ci::{self, CiVerdict, Decision},
    };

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
    fn issues_map() {
        let value = json!({
            "repository_url": "https://api.github.com/repos/o/r",
            "number": 7,
            "title": format!("{IMPLEMENTING_PREFIX}Do it"),
            "body": "B",
            "state": "open",
            "labels": [{"name": "bug"}],
            "html_url": "https://github.com/o/r/issues/7"
        });
        let issue = issue_view(&value);
        assert_eq!(issue.reference, "o/r#7");
        assert_eq!(issue.status, Some(ChildStatus::InProgress));
        assert!(issue.open);
        assert_eq!(issue.labels, ["bug"]);
        let bare = issue_view(&json!({"state": "closed"}));
        assert!(!bare.open);
        assert_eq!(bare.reference, "");
    }

    #[test]
    fn an_issues_text_names_its_author_and_last_editor() {
        let (ann, eve) = (
            json!({"login": "ann", "databaseId": 1}),
            json!({"login": "eve", "databaseId": 2}),
        );
        let when = json!("2026-12-01T10:00:00Z");
        let read = |issue: Value| issue_text_of(&json!({"repository": {"issue": issue}}));
        let never = read(json!({"body": "b", "author": ann, "lastEditedAt": null, "editor": null}))
            .expect("unedited");
        assert_eq!(never.body, "b");
        assert_eq!(
            (never.author, never.editor),
            (account(&ann), LastEditor::Never)
        );
        let edited = read(json!({"body": "b", "author": ann, "lastEditedAt": when, "editor": eve}))
            .expect("edited");
        assert_eq!(
            edited.editor,
            LastEditor::Account(account(&eve).expect("eve"))
        );
        let gone = read(json!({"body": "b", "author": null, "lastEditedAt": when, "editor": null}))
            .expect("deleted accounts");
        assert_eq!((gone.author, gone.editor), (None, LastEditor::Unnamed));
        for unsaid in [
            json!({"body": "b", "author": ann, "editor": null}),
            json!({"body": "b", "author": ann, "lastEditedAt": null}),
            json!({"author": ann, "lastEditedAt": null, "editor": null}),
            Value::Null,
        ] {
            assert!(read(unsaid.clone()).is_err(), "{unsaid}");
        }
    }

    #[test]
    fn merge_states_and_answers_map() {
        assert_eq!(mergeability("clean", "", false), Mergeability::Clean);
        assert_eq!(mergeability("behind", "", false), Mergeability::Behind);
        assert_eq!(mergeability("dirty", "", false), Mergeability::Conflict);
        assert_eq!(
            mergeability("blocked", "REVIEW_REQUIRED", false),
            Mergeability::ReviewRequired(Review::new(ReviewKind::Approval, "a review is required"))
        );
        assert_eq!(
            mergeability("blocked", "REVIEW_REQUIRED", true),
            Mergeability::ReviewRequired(Review::new(ReviewKind::Thread, "a review is required"))
        );
        assert_eq!(
            mergeability("blocked", "CHANGES_REQUESTED", true),
            Mergeability::ReviewRequired(Review::new(
                ReviewKind::Changes,
                "changes were requested"
            ))
        );
        assert_eq!(
            mergeability("blocked", "APPROVED", false),
            Mergeability::Pending
        );
        let threads = |resolved: &[bool]| {
            json!({"repository": {"pullRequest": {"reviewThreads": {"nodes": resolved
                .iter()
                .map(|resolved| json!({"isResolved": resolved}))
                .collect::<Vec<_>>()}}}})
        };
        assert!(open_thread(&threads(&[true, false])));
        assert!(!open_thread(&threads(&[true])));
        assert!(!open_thread(&Value::Null));
        assert_eq!(squash_policy(false, true, true), SquashPolicy::Never);
        assert_eq!(squash_policy(true, false, false), SquashPolicy::Always);
        assert_eq!(squash_policy(true, true, false), SquashPolicy::DefaultOff);
    }

    /// Only a success that says `merged: true` with a full commit id is a
    /// merge; a refusal keeps what it claims, and a moved base claims nothing.
    #[test]
    fn a_merge_answer_is_a_merge_a_refusal_or_unknown() {
        let sha = "a".repeat(40);
        assert_eq!(
            merge_result(200, &json!({"merged": true, "sha": sha})),
            MergeResult::Merged {
                commit: sha.clone(),
                squash_commit: None
            }
        );
        for unclear in [
            Value::Null,
            json!({"merged": false, "sha": sha}),
            json!({"merged": true}),
            json!({"merged": true, "sha": "abc1234"}),
            json!({"sha": sha}),
        ] {
            assert!(matches!(
                merge_result(200, &unclear),
                MergeResult::Unknown(_)
            ));
        }
        let refused = |status, message: &str| merge_result(status, &json!({"message": message}));
        for (message, kind) in [
            ("A conversation must be resolved", ReviewKind::Thread),
            ("Changes requested by a reviewer", ReviewKind::Changes),
            ("Waiting on code owner review", ReviewKind::Approval),
            (
                "At least 1 approving review is required",
                ReviewKind::Approval,
            ),
        ] {
            assert_eq!(
                refused(405, message),
                MergeResult::ReviewRequired(Review::new(kind, message))
            );
        }
        assert_eq!(
            refused(409, "Head branch was modified"),
            MergeResult::HeadMoved
        );
        assert_eq!(
            refused(405, "Merge commits are not allowed"),
            MergeResult::MethodNotAllowed
        );
        for (status, message) in [
            (
                405,
                "Base branch was modified. Review and try the merge again.",
            ),
            (405, "Pull Request is not mergeable"),
            (422, "Validation Failed"),
        ] {
            assert!(matches!(refused(status, message), MergeResult::Refused(_)));
        }
        for (status, message) in [(405, "Merge already in progress"), (502, "Bad gateway")] {
            assert!(matches!(refused(status, message), MergeResult::Unknown(_)));
        }
    }

    #[test]
    fn a_job_log_github_refuses_is_none_and_any_other_failure_is_asked_again() {
        let error = |kind, status: &str| {
            GitHubActionsError::new(
                kind,
                format!("GitHub returned HTTP {status}; retry-after=none"),
            )
        };
        for status in ["404 Not Found", "410 Gone"] {
            assert!(job_log_refused(&error(
                GitHubActionsErrorKind::Response,
                status
            )));
        }
        assert!(job_log_refused(&error(
            GitHubActionsErrorKind::Authorization,
            "403 Forbidden"
        )));
        assert!(!job_log_refused(&error(
            GitHubActionsErrorKind::Authorization,
            "401 Unauthorized"
        )));
        assert!(!job_log_refused(&error(
            GitHubActionsErrorKind::Response,
            "502 Bad Gateway"
        )));
        assert!(!job_log_refused(&error(
            GitHubActionsErrorKind::RateLimited,
            "403 Forbidden"
        )));
        assert!(!job_log_refused(&GitHubActionsError::new(
            GitHubActionsErrorKind::Transport,
            "offline"
        )));
    }

    #[test]
    fn default_branch_runs_and_jobs_follow_the_stricter_rule() {
        let pushed = json!({"head_branch": "main", "event": "push", "run_attempt": 3});
        assert!(default_branch_run(&pushed, "main"));
        assert!(!default_branch_run(&pushed, "trunk"));
        assert!(!default_branch_run(
            &json!({"head_branch": "main", "event": "pull_request"}),
            "main"
        ));
        assert!(!default_branch_run(
            &json!({"head_branch": "v1", "event": "push"}),
            "main"
        ));
        assert_eq!(run_retries(&pushed), 2);
        assert_eq!(run_retries(&json!({"run_attempt": 1})), 0);
        assert_eq!(run_retries(&json!({})), 0);
        let setup = json!({"id": 4, "name": "build", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "failure"}
        ]});
        assert_eq!(
            default_job_check("ci", &setup, &[]).infra.as_deref(),
            Some("system-failure")
        );
        let code = json!({"id": 1, "name": "t", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Run tests", "conclusion": "failure"}
        ]});
        let lost = ["The runner has received a shutdown signal.".to_owned()];
        assert_eq!(
            job_check("ci", &code, &lost).infra.as_deref(),
            Some("runner-lost")
        );
        let kept = default_job_check("ci", &code, &lost);
        assert_eq!(kept.infra, None);
        assert_eq!(
            kept.cause.as_deref(),
            Some("runner-lost"),
            "a reason not retried is still shown"
        );
        assert_eq!(default_job_check("ci", &code, &[]).cause, None);
        let unacquired = ["The job was not acquired by Runner of type hosted".to_owned()];
        assert_eq!(
            default_job_check("ci", &code, &unacquired).infra.as_deref(),
            Some("system-failure")
        );
        let timed_out = json!({"id": 2, "name": "t", "status": "completed", "conclusion": "timed_out", "steps": [
            {"name": "Set up job", "conclusion": "failure"}
        ]});
        assert_eq!(default_job_check("ci", &timed_out, &unacquired).infra, None);
    }

    #[test]
    fn a_merged_pull_into_the_branch_gives_its_commits() {
        let pull = json!({"number": 5, "merged_at": "2026-01-01T00:00:00Z",
            "base": {"ref": "main"}, "merge_commit_sha": "m", "head": {"sha": "h"}});
        assert_eq!(
            merged_pull(&pull, "main"),
            Some((5, vec!["m".to_owned(), "h".to_owned()]))
        );
        assert_eq!(merged_pull(&pull, "trunk"), None);
        let open = json!({"number": 6, "merged_at": null, "base": {"ref": "main"}});
        assert_eq!(merged_pull(&open, "main"), None);
        let file = changed_file(&json!({"filename": "b.yml", "status": "renamed"}));
        assert_eq!(
            (file.path.as_str(), file.patch, file.renamed),
            ("b.yml", None, true)
        );
    }

    #[test]
    fn the_landed_files_are_the_landing_pulls_else_the_commits() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(landed_files_reads());
    }

    async fn landed_files_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let pulls = json!([
            {"number": 4, "merged_at": "t", "base": {"ref": "main"}, "merge_commit_sha": "x", "head": {"sha": "y"}},
            {"number": 5, "merged_at": "t", "base": {"ref": "main"}, "merge_commit_sha": "c1", "head": {"sha": "z"}}
        ]);
        let files = json!([{"filename": "sub", "status": "modified",
            "patch": "@@ -1 +1 @@\n-Subproject commit a\n+Subproject commit b"}]);
        let (service, log) = scripted(vec![
            ("GET", "/repos/o/r/commits/c1/pulls", 200, pulls),
            ("GET", "/repos/o/r/pulls/5/files", 200, files),
            ("GET", "/repos/o/r/commits/c2/pulls", 200, json!([])),
            (
                "GET",
                "/repos/o/r/commits/c2",
                200,
                json!({"files": [{"filename": ".gitmodules", "status": "modified", "patch": "@@ -1 +1 @@"}]}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let landed = forge
            .landed_files("o/r", "c1", "main")
            .await
            .expect("files");
        assert_eq!(landed.len(), 1);
        assert_eq!(landed[0].path, "sub");
        let own = forge
            .landed_files("o/r", "c2", "main")
            .await
            .expect("files");
        assert_eq!(own[0].path, ".gitmodules");
        let sent = log.lock().expect("log").clone();
        assert!(
            !sent.iter().any(|line| line.contains("pulls/4/")),
            "{sent:?}"
        );
    }

    #[test]
    fn a_rerun_job_is_the_same_name_from_a_later_attempt() {
        let old = json!({"id": 7, "name": "build", "run_attempt": 1});
        let jobs = [
            json!({"id": 8, "name": "test", "run_attempt": 2}),
            json!({"id": 7, "name": "build", "run_attempt": 1}),
            json!({"id": 9, "name": "build", "run_attempt": 2}),
        ];
        assert_eq!(rerun_job(&old, &jobs).as_deref(), Some("9"));
        assert_eq!(rerun_job(&old, &jobs[..2]), None);
    }

    #[test]
    fn a_github_retry_reads_the_new_jobs_id() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(github_retry_reads());
    }

    async fn github_retry_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, _log) = scripted(vec![
            ("POST", "/repos/o/r/actions/jobs/7/rerun", 201, Value::Null),
            (
                "GET",
                "/repos/o/r/actions/jobs/7",
                200,
                json!({"id": 7, "run_id": 3, "name": "build", "run_attempt": 1}),
            ),
            (
                "GET",
                "/repos/o/r/actions/runs/3/jobs",
                200,
                json!({"total_count": 1, "jobs": [{"id": 9, "name": "build", "run_attempt": 2}]}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert_eq!(
            forge.retry_job("o/r", "7").await.expect("retry").as_deref(),
            Some("9")
        );
        let (service, _log) = scripted(vec![(
            "POST",
            "/repos/o/r/actions/jobs/7/rerun",
            201,
            Value::Null,
        )]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert_eq!(forge.retry_job("o/r", "7").await.expect("retry"), None);
    }

    #[test]
    fn a_rerun_refused_while_its_run_is_going_is_still_running() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(github_rerun_refusals());
    }

    async fn github_rerun_refusals() {
        let cancellation = crate::runtime::Cancellation::new();
        let route = "/repos/o/r/actions/jobs/7/rerun";
        for (message, kind) in [
            (
                "The workflow run containing this job is already running",
                FailureKind::StillRunning,
            ),
            (
                "Resource not accessible by integration",
                FailureKind::Denied,
            ),
        ] {
            let (service, _log) = scripted(vec![("POST", route, 403, json!({"message": message}))]);
            let forge = GitHubRunForge::new(&service, &cancellation);
            let refusal = forge.retry_job("o/r", "7").await.expect_err("refused");
            assert_eq!(refusal.kind, kind, "{message}");
        }
    }

    #[test]
    fn a_failed_action_image_build_is_infrastructure_until_retries_run_out() {
        use larch_core::implement_epic::ci::{CiVerdict, Decision, decide, render};
        let image = json!({"id": 5, "name": "rust-deny", "status": "completed", "conclusion": "failure", "html_url": "j", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Build EmbarkStudios/cargo-deny-action@bb119f768ea239e765aeaef5769558d4f21213aa", "conclusion": "failure"},
            {"name": "Run actions/checkout@v4", "conclusion": "skipped"},
            {"name": "Run cargo deny", "conclusion": "skipped"}
        ]});
        let check = job_check("ci", &image, &[]);
        assert_eq!(check.infra.as_deref(), Some("action-image"));
        let mut retries = BTreeMap::new();
        assert_eq!(
            decide(std::slice::from_ref(&check), &retries, 0, false),
            Decision::Retry(vec![check.clone()])
        );
        retries.insert(check.label(), 2);
        assert_eq!(
            decide(std::slice::from_ref(&check), &retries, 0, false),
            Decision::Final(CiVerdict::Red)
        );
        let lines = render(
            CiVerdict::Red,
            std::slice::from_ref(&check),
            &[],
            &BTreeMap::new(),
            "U",
            false,
        );
        assert_eq!(lines.last().map(String::as_str), Some("infra U"));

        let test = json!({"id": 6, "name": "test", "status": "completed", "conclusion": "failure", "html_url": "t", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Run tests", "conclusion": "failure"}
        ]});
        let test = job_check("ci", &test, &[]);
        assert_eq!(test.infra, None);
        let mixed = [check, test];
        assert_eq!(
            decide(&mixed, &BTreeMap::new(), 0, false),
            Decision::Final(CiVerdict::Red),
            "one code failure keeps the red as it is"
        );
        let lines = render(CiVerdict::Red, &mixed, &[], &BTreeMap::new(), "U", false);
        assert!(!lines.iter().any(|line| line.starts_with("infra ")));

        let late = json!({"id": 7, "name": "deny", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Build o/first@v1", "conclusion": "success"},
            {"name": "Run lint", "conclusion": "success"},
            {"name": "Build o/a@v1", "conclusion": "failure"}
        ]});
        assert_eq!(job_check("ci", &late, &[]).infra, None);
        let second = json!({"id": 8, "name": "deny", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Build o/first@v1", "conclusion": "success"},
            {"name": "Build o/a@v1", "conclusion": "failure"}
        ]});
        assert_eq!(
            job_check("ci", &second, &[]).infra.as_deref(),
            Some("action-image"),
            "another action's image build is not a step of the job's own"
        );
        assert_eq!(
            default_job_check("ci", &image, &[]).infra.as_deref(),
            Some("action-image")
        );
        let named = json!({"id": 9, "name": "web", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Run actions/checkout@v4", "conclusion": "success"},
            {"name": "Build web/app@v2", "conclusion": "failure"}
        ]});
        assert_eq!(
            job_check("ci", &named, &[]).infra,
            None,
            "a workflow step named like an image build after checkout is the code's"
        );
        let after = json!({"id": 10, "name": "web", "status": "completed", "conclusion": "failure", "steps": [
            {"name": "Set up job", "conclusion": "success"},
            {"name": "Run actions/checkout@v4", "conclusion": "success"},
            {"name": "Build web/app@v2", "conclusion": "success"},
            {"name": "Run actions/checkout@v4", "conclusion": "failure"}
        ]});
        assert_eq!(
            job_check("ci", &after, &[]).infra,
            None,
            "a workflow step named like an image build is a step of the job's own"
        );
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
        let rule = |context: &str| RequiredCheck {
            context: context.to_owned(),
            app: None,
        };
        // A context is the check's own name, never larch's label for it.
        mark_required(&mut checks, &[rule("deploy"), rule("ci/test")]);
        assert_eq!(
            checks
                .iter()
                .map(|check| check.required)
                .collect::<Vec<_>>(),
            [false, true]
        );
    }

    #[test]
    fn references_split_and_failures_classify() {
        assert!(parts("o/r#3").is_ok());
        let (dotted, number) = parts("o/.github#3").expect("a leading dot");
        assert_eq!((dotted.name(), number), (".github", 3));
        for bad in ["nope", "o/r", "o/r#+3", "o/r/x#3"] {
            assert!(parts(bad).is_err(), "{bad}");
        }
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
                        "body": "```reformat\nmake fmt\n```\n", "state": "open",
                        "labels": [], "html_url": "u"
                    }).to_string()),
                    ("GET", "/repos/o/r/pulls/7") => (200, json!({
                        "title": "Fix it", "body": "Why.",
                        "state": "open", "merged": false, "head": {"sha": "abc12340abc12340abc12340abc12340abc12340", "ref": "b", "repo": null},
                        "base": {"ref": "main"}, "draft": false, "html_url": "u", "mergeable_state": "clean"
                    }).to_string()),
                    ("GET", "/repos/o/r/pulls/8") => (200, json!({
                        "state": "open", "merged": false,
                        "head": {"sha": "abc12340abc12340abc12340abc12340abc12340", "ref": "b", "repo": {"full_name": "o/r",
                            "clone_url": "https://github.com/o/r.git", "default_branch": "trunk"}},
                        "base": {"ref": "main"}, "draft": false, "html_url": "u", "mergeable_state": "clean"
                    }).to_string()),
                    ("GET", "/repos/o/r/compare/main...abc12340abc12340abc12340abc12340abc12340") => (200, json!({
                        "behind_by": 2, "merge_base_commit": {"sha": "base123"}, "files": []
                    }).to_string()),
                    ("GET", "/repos/o/r/pulls/9" | "/repos/o/r/pulls/10") => {
                        let head = if path.ends_with("/9") { "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c" } else { "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b" };
                        (200, json!({
                            "state": "open", "merged": false, "head": {"sha": head, "ref": "b", "repo": null},
                            "base": {"ref": "main"}, "draft": false, "html_url": "u", "mergeable_state": "clean"
                        }).to_string())
                    }
                    ("GET", "/repos/o/r/pulls/11" | "/repos/o/r/pulls/12") => {
                        let merged = path.ends_with("/11");
                        (200, json!({
                            "state": "closed", "merged": merged, "merge_commit_sha": "m11",
                            "head": {"sha": "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c", "ref": "b", "repo": null},
                            "base": {"ref": "gone"}, "draft": false, "html_url": "u", "mergeable_state": "unknown"
                        }).to_string())
                    }
                    ("GET", "/repos/o/r/compare/main...0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b") => (200, json!({
                        "merge_base_commit": {"sha": "base123"}, "files": []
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
    fn an_approval_is_owed_by_the_review_decision() {
        assert!(review_owed(Some("CHANGES_REQUESTED")));
        assert!(review_owed(Some("REVIEW_REQUIRED")));
        assert!(!review_owed(Some("APPROVED")));
        assert!(!review_owed(None), "no review is required");
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(async {
                let cancellation = crate::runtime::Cancellation::new();
                for (answer, owed) in [
                    (r#"{"data":{"repository":{"pullRequest":{"reviewDecision":"CHANGES_REQUESTED"}}}}"#, Some(true)),
                    (r#"{"data":{"repository":{"pullRequest":{"reviewDecision":"APPROVED"}}}}"#, Some(false)),
                    (r#"{"data":{"repository":{"pullRequest":{"reviewDecision":null}}}}"#, Some(false)),
                    (r#"{"data":{"repository":{"pullRequest":null}}}"#, None),
                    (r#"{"errors":[{"message":"no access"}]}"#, None),
                ] {
                    let service = routed(answer);
                    let forge = GitHubRunForge::new(&service, &cancellation);
                    assert_eq!(forge.approval_owed("o/r#7").await.ok(), owed, "{answer}");
                }
            });
    }

    /// A PR's GraphQL answer with no review required, no queue and no thread.
    const PR_STATE: &str = r#"{"data":{"repository":{"pullRequest":{"reviewDecision":null,"isMergeQueueEnabled":false,"reviewThreads":{"nodes":[]}}}}}"#;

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
        assert!(forge.read_issue("o/r#7").await.is_ok());
        assert!(
            forge.issue_text("o/r#7").await.is_err(),
            "a failed editor lookup names no editor"
        );
        // The PR's GraphQL read failing fails the read, so the landing tries
        // again: no merge queue and no review decision are ever guessed.
        let unread = forge.read_change("o/r#7").await.expect_err("unread");
        assert_eq!(unread.kind, FailureKind::Rejected);
        let missing = routed(r#"{"data":{"repository":{"pullRequest":{"reviewDecision":null}}}}"#);
        assert!(
            GitHubRunForge::new(&missing, &cancellation)
                .read_change("o/r#7")
                .await
                .is_err(),
            "an answer that says nothing of a merge queue"
        );
        let answered = routed(PR_STATE);
        let forge = GitHubRunForge::new(&answered, &cancellation);
        unread_compares(&forge).await;
        let change = forge.read_change("o/r#7").await.expect("change");
        assert_eq!(
            change.mergeable,
            Mergeability::Behind,
            "the base is ahead of the head"
        );
        assert!(change.stale_base, "behind for a stale base alone");
        assert_eq!(change.merge_base.as_deref(), Some("base123"));
        assert_eq!(
            change.merge_base_head.as_deref(),
            Some("abc12340abc12340abc12340abc12340abc12340"),
            "the compare is of the head read"
        );
        assert_eq!(
            (change.title.as_str(), change.description.as_str()),
            ("Fix it", "Why.")
        );
        assert_eq!(
            change.source_project, None,
            "a deleted fork's source is unknown, not the target"
        );
        assert_eq!(
            forge
                .read_change("o/r#8")
                .await
                .expect("change")
                .source_project
                .as_deref(),
            Some("o/r")
        );
        let denied = forge
            .merge(
                "o/r#7",
                "abc12340abc12340abc12340abc12340abc12340",
                MergeMethod::Squash,
                None,
            )
            .await
            .expect_err("denied");
        assert_eq!(denied.kind, FailureKind::Denied);
        routed_squash_and_source(&forge).await;
    }

    #[test]
    fn a_stale_base_only_the_compare_shows_hides_no_owed_review() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(stale_and_owing());
    }

    async fn stale_and_owing() {
        let cancellation = crate::runtime::Cancellation::new();
        let owing = routed(
            r#"{"data":{"repository":{"pullRequest":{"reviewDecision":"REVIEW_REQUIRED","isMergeQueueEnabled":false,"reviewThreads":{"nodes":[]}}}}}"#,
        );
        let owed = GitHubRunForge::new(&owing, &cancellation)
            .read_change("o/r#7")
            .await
            .expect("owed");
        assert!(owed.behind, "whatever the forge names first");
        // GitHub says `clean` where no rule wants the PR up to date.
        assert!(
            matches!(&owed.mergeable, Mergeability::ReviewRequired(review)
                if review.kind == ReviewKind::Approval),
            "a stale base hides no owed review: {:?}",
            owed.mergeable
        );
        assert!(owed.stale_base);
    }

    /// GitHub names one state alone: a PR that is behind and owes a review
    /// reads as owing it.
    #[test]
    fn a_review_owed_is_told_before_a_base_behind() {
        for state in ["blocked", "behind"] {
            for (decision, kind) in [
                ("REVIEW_REQUIRED", ReviewKind::Approval),
                ("CHANGES_REQUESTED", ReviewKind::Changes),
            ] {
                assert!(
                    matches!(mergeability(state, decision, false),
                        Mergeability::ReviewRequired(review) if review.kind == kind),
                    "{state} {decision}"
                );
            }
        }
        assert_eq!(
            mergeability("behind", "APPROVED", false),
            Mergeability::Behind
        );
    }

    /// For an open PR, a compare that fails, or says nothing of `behind_by`,
    /// fails the read: a stale base is never guessed fresh. A merged or
    /// closed PR whose base branch is gone (its compare 404s) still reads.
    async fn unread_compares(forge: &GitHubRunForge<'_>) {
        for unread in ["o/r#9", "o/r#10"] {
            assert!(forge.read_change(unread).await.is_err(), "{unread}");
        }
        // Only a PR that isn't there reads as not found (#9788).
        for (change, kind) in [
            ("o/r#9", FailureKind::RelatedNotFound),
            ("o/r#99", FailureKind::NotFound),
        ] {
            let error = forge.read_change(change).await.expect_err(change);
            assert_eq!(error.kind, kind, "{change}");
        }
        let merged = forge.read_change("o/r#11").await.expect("merged");
        assert_eq!(merged.state, ChangeState::Merged);
        assert_eq!(merged.merge_commit.as_deref(), Some("m11"));
        assert!(!merged.stale_base, "not behind");
        assert_eq!(merged.merge_base, None, "no merge base");
        let closed = forge.read_change("o/r#12").await.expect("closed");
        assert_eq!(closed.state, ChangeState::Closed);
        assert_eq!(closed.merge_commit, None);
    }

    /// Only errors that are all the enqueue's own, of a type that refuses or
    /// denies, say it was not taken.
    #[test]
    fn an_enqueue_answer_is_queued_refused_denied_or_unknown() {
        let error =
            |kind: &str| json!({"type": kind, "path": ["enqueuePullRequest"], "message": "m"});
        let entry = json!({"enqueuePullRequest": {"mergeQueueEntry": {"state": "QUEUED"}}});
        let none = json!({"enqueuePullRequest": null});
        assert_eq!(
            enqueue_result(&json!({"data": entry})),
            Ok(MergeResult::Queued)
        );
        for kind in ["UNPROCESSABLE", "NOT_FOUND"] {
            let answer = json!({"data": none, "errors": [error(kind)]});
            assert!(
                matches!(enqueue_result(&answer), Ok(MergeResult::Refused(_))),
                "{answer}"
            );
        }
        for kind in ["FORBIDDEN", "INSUFFICIENT_SCOPES"] {
            let answer = json!({"data": none, "errors": [error("UNPROCESSABLE"), error(kind)]});
            let denied = enqueue_result(&answer).expect_err("denied");
            assert_eq!(denied.kind, FailureKind::Denied, "{answer}");
        }
        let elsewhere = json!({"type": "NOT_FOUND", "path": ["enqueuePullRequest", "mergeQueueEntry"], "message": "m"});
        for errors in [
            json!([{"message": "Something went wrong while executing your query. This may be the result of a timeout"}]),
            json!([error("UNPROCESSABLE"), error("SERVICE_UNAVAILABLE")]),
            json!([{"type": "UNPROCESSABLE", "message": "m"}]),
            json!([elsewhere]),
            json!("timeout"),
            json!([]),
            Value::Null,
        ] {
            let answer = json!({"data": none, "errors": errors});
            assert!(
                matches!(enqueue_result(&answer), Ok(MergeResult::Unknown(_))),
                "{answer}"
            );
        }
        // What the mutation returned beside an error leaves the outcome open.
        for data in [
            entry,
            json!({"enqueuePullRequest": {"mergeQueueEntry": null}}),
        ] {
            for kind in ["UNPROCESSABLE", "FORBIDDEN"] {
                let answer = json!({"data": data, "errors": [error(kind)]});
                assert!(
                    matches!(enqueue_result(&answer), Ok(MergeResult::Unknown(_))),
                    "{answer}"
                );
            }
        }
    }

    #[test]
    fn a_queue_lookup_or_pr_read_that_shows_nothing_fails() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(unclear_reads());
    }

    async fn unclear_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        for (answer, queued) in [
            (
                r#"{"data":{"repository":{"pullRequest":{"mergeQueueEntry":{"state":"QUEUED"}}}}}"#,
                Some(true),
            ),
            (
                r#"{"data":{"repository":{"pullRequest":{"mergeQueueEntry":null}}}}"#,
                Some(false),
            ),
            (r#"{"data":{"repository":{"pullRequest":null}}}"#, None),
            (r#"{"data":null}"#, None),
        ] {
            let service = routed(answer);
            let forge = GitHubRunForge::new(&service, &cancellation);
            assert_eq!(forge.queued("o/r#7").await.ok(), queued, "{answer}");
        }
        let head = json!({"sha": "a".repeat(40), "ref": "b"});
        for pull in [
            json!({}),
            json!({"merged": false, "head": head}),
            json!({"state": "odd", "merged": false, "head": head}),
            json!({"state": "closed", "head": head}),
            json!({"state": "closed", "merged": true}),
            json!({"merged": true, "head": head}),
            json!({"state": "odd", "merged": true, "head": head}),
            json!({"state": "open", "merged": true, "head": head}),
            json!({"state": "closed", "merged": false, "head": {"sha": "abc1234", "ref": "b"}}),
        ] {
            let (service, _) = scripted(vec![
                ("GET", "/repos/o/r/pulls/7", 200, pull.clone()),
                (
                    "POST",
                    "/graphql",
                    200,
                    serde_json::from_str(PR_STATE).expect("PR state"),
                ),
            ]);
            let forge = GitHubRunForge::new(&service, &cancellation);
            let unread = forge.read_change("o/r#7").await.expect_err("unread");
            assert_eq!(unread.kind, FailureKind::Other, "{pull}");
        }
    }

    /// A flag the method contradicts is refused before any call; the other
    /// protocol-2 calls need no call on GitHub.
    async fn routed_squash_and_source(forge: &GitHubRunForge<'_>) {
        for (method, squash) in [
            (MergeMethod::Squash, Some(false)),
            (MergeMethod::Merge, Some(true)),
            (MergeMethod::Rebase, Some(true)),
        ] {
            let refused = forge
                .merge(
                    "o/r#7",
                    "abc12340abc12340abc12340abc12340abc12340",
                    method,
                    squash,
                )
                .await
                .expect_err("refused");
            assert_eq!(refused.kind, FailureKind::Rejected);
        }
        let flagged = forge
            .merge(
                "o/r#7",
                "abc12340abc12340abc12340abc12340abc12340",
                MergeMethod::Squash,
                Some(true),
            )
            .await
            .expect_err("sent");
        assert_eq!(flagged.kind, FailureKind::Denied, "the method decides");
        assert_eq!(
            forge.source_clone("o/r#8").await.expect("source"),
            SourceClone {
                clone_url: "https://github.com/o/r.git".to_owned(),
                default_branch: "trunk".to_owned()
            }
        );
        assert!(source_clone(&json!({"head": {"repo": null}})).is_err());
        assert!(
            source_clone(&json!({"head": {"repo": {"clone_url": "u"}}})).is_err(),
            "no default branch is no guess"
        );
        assert_eq!(
            forge
                .rebase(
                    "o/r#7",
                    "abc12340abc12340abc12340abc12340abc12340",
                    RebaseWait::PROTOCOL_2
                )
                .await
                .expect("rebase"),
            RebaseResult::Unavailable
        );
        forge.set_squash("o/r#7", false).await.expect("no flag");
        forge.recheck_mergeability("o/r#7").await.expect("no call");
        assert_eq!(
            forge.approvals_state("o/r#7").await.expect("none"),
            Approvals::default()
        );
    }
    /// A service that answers the comparison, tree, and blob reads of
    /// `merge_base` and `raw_file`.
    fn trees() -> OctocrabGitHubService {
        use http_body_util::Full;
        let client = octocrab::OctocrabBuilder::new_empty()
            .with_service(tower::service_fn(move |request: http::Request<octocrab::OctoBody>| {
                let path = request.uri().path().to_owned();
                let (status, body) = match path.as_str() {
                    "/repos/o/r/compare/ra...rb" => (200, json!({"merge_base_commit": {"sha": "ra"}})),
                    "/repos/o/r/git/trees/mb" => (200, json!({"truncated": false, "tree": [
                        {"path": "dir", "type": "tree", "sha": "t1"}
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
    fn a_file_is_read_through_the_trees_that_hold_it() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(tree_checks());
    }

    async fn tree_checks() {
        let cancellation = crate::runtime::Cancellation::new();
        let service = trees();
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert!(
            forge.raw_file("o/r", "run.sh", "cut-base").await.is_err(),
            "a truncated tree is an error"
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
            forge.raw_file("o/r", "dir/none", "mb").await.expect("none"),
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

    #[test]
    fn accounts_and_issue_authors_map() {
        let ann = Account {
            id: "5".to_owned(),
            login: "ann".to_owned(),
        };
        assert_eq!(
            account(&json!({"id": 5, "login": "ann"})),
            Some(ann.clone())
        );
        assert_eq!(
            account(&json!({"databaseId": 5, "login": "ann"})),
            Some(ann.clone())
        );
        assert_eq!(account(&json!({"id": 10137, "login": "ghost"})), None);
        assert_eq!(account(&json!({"login": "ann"})), None);
        assert_eq!(account(&Value::Null), None);
        let issue = issue_view(&json!({"state": "open", "user": {"id": 5, "login": "ann"}}));
        assert_eq!(issue.author, Some(ann));
        let deleted =
            issue_view(&json!({"state": "open", "user": {"id": 10137, "login": "ghost"}}));
        assert_eq!(deleted.author, None);
    }

    #[test]
    fn permission_answers_map_to_tiers() {
        let answer = |role: &str, permission: &str, flags: &[&str]| {
            let permissions = ["admin", "maintain", "push", "triage", "pull"]
                .iter()
                .map(|flag| ((*flag).to_owned(), json!(flags.contains(flag))))
                .collect::<serde_json::Map<_, _>>();
            json!({"permission": permission, "role_name": role, "user": {"permissions": permissions}})
        };
        let all = ["admin", "maintain", "push", "triage", "pull"];
        assert_eq!(
            permission_tier(&answer("admin", "admin", &all)),
            AccessTier::Admin
        );
        assert_eq!(
            permission_tier(&answer("maintain", "write", &all[1..])),
            AccessTier::Maintain
        );
        assert_eq!(
            permission_tier(&answer("write", "write", &all[2..])),
            AccessTier::Write
        );
        assert_eq!(
            permission_tier(&answer("triage", "read", &all[3..])),
            AccessTier::Read
        );
        assert_eq!(
            permission_tier(&answer("read", "read", &all[4..])),
            AccessTier::Read
        );
        assert_eq!(
            permission_tier(&answer(
                "release-manager",
                "write",
                &["maintain", "push", "pull"]
            )),
            AccessTier::Maintain,
            "a custom role takes the tier of its highest flag"
        );
        assert_eq!(
            permission_tier(&json!({"permission": "write", "role_name": "maintain"})),
            AccessTier::Maintain,
            "the maintain role is not read from the `permission` field"
        );
        assert_eq!(
            permission_tier(&answer("none", "none", &[])),
            AccessTier::None
        );
    }

    #[test]
    fn content_edits_map_to_distinct_editors_oldest_first() {
        let zoe = account(&json!({"login": "zoe", "databaseId": 9}));
        let zoe = zoe.as_ref();
        assert_eq!(
            content_editors(zoe, CREATED, &[]).expect("never edited"),
            []
        );
        let editors = content_editors(
            zoe,
            CREATED,
            &[
                edit("2026-01-03T00:00:00Z", 1, "ann"),
                edit("2026-01-02T00:00:00Z", 2, "bob"),
                edit("2026-01-01T00:00:00Z", 1, "ann"),
                edit(CREATED, 9, "zoe"),
            ],
        )
        .expect("editors");
        assert_eq!(
            editors
                .iter()
                .map(|editor| editor.login.as_str())
                .collect::<Vec<_>>(),
            ["ann", "bob"]
        );
        assert_eq!(editors[1].id, "2");
        for unnamed in [
            json!({"editedAt": "2026-01-01T00:00:00Z", "editor": null}),
            edit("2026-01-01T00:00:00Z", 10137, "ghost"),
        ] {
            assert!(
                content_editors(
                    zoe,
                    CREATED,
                    &[edit("2026-01-02T00:00:00Z", 1, "ann"), unnamed]
                )
                .is_err()
            );
        }
        for deleted_author in [
            json!({"editedAt": CREATED, "editor": null}),
            edit(CREATED, 10137, "ghost"),
        ] {
            assert!(
                content_editors(
                    None,
                    CREATED,
                    &[edit("2026-01-02T00:00:00Z", 1, "ann"), deleted_author]
                )
                .is_err(),
                "two unnamed accounts are no match"
            );
        }
    }

    #[test]
    fn an_edit_in_the_second_of_creation_is_checked() {
        let zoe = account(&json!({"login": "zoe", "databaseId": 9}));
        let original = edit(CREATED, 9, "zoe");
        for nodes in [
            [edit(CREATED, 2, "eve"), original.clone()],
            [original.clone(), edit(CREATED, 2, "eve")],
        ] {
            let editors = content_editors(zoe.as_ref(), CREATED, &nodes).expect("editors");
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].login, "eve");
        }
        let unnamed = json!({"editedAt": CREATED, "editor": null});
        assert!(content_editors(zoe.as_ref(), CREATED, &[unnamed, original]).is_err());
    }

    #[test]
    fn pull_answers_map_their_source_and_size() {
        assert_eq!(
            source_project(&json!({"head": {"repo": {"full_name": "o/r"}}})).as_deref(),
            Some("o/r")
        );
        assert_eq!(
            source_project(&json!({"head": {"repo": {"full_name": "fork/r"}}})).as_deref(),
            Some("fork/r")
        );
        assert_eq!(source_project(&json!({"head": {"repo": null}})), None);
        assert_eq!(
            change_size_of(&json!({"additions": 12, "deletions": 3})),
            Some(ChangeSize {
                additions: 12,
                deletions: 3
            })
        );
        assert_eq!(
            change_size_of(&json!({"additions": 12, "deletions": null})),
            None
        );
        assert_eq!(change_size_of(&json!({})), None);
    }

    /// A service answering each request with the first unused scripted answer
    /// for its method and path (404 when none is left), logging every
    /// request as `METHOD path body`. A status of 0 drops the connection
    /// with no answer. A `null` answer is a comment's ([`echo`]).
    fn scripted(
        answers: Vec<(&'static str, &'static str, u16, Value)>,
    ) -> (
        OctocrabGitHubService,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        use http_body_util::{BodyExt, Full};
        use std::sync::{Arc, Mutex};
        let answers = Arc::new(Mutex::new(answers));
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&log);
        let posted = Arc::new(Mutex::new(Vec::new()));
        let client = octocrab::OctocrabBuilder::new_empty()
            .with_service(tower::service_fn(
                move |request: http::Request<octocrab::OctoBody>| {
                    let answers = Arc::clone(&answers);
                    let seen = Arc::clone(&seen);
                    let posted = Arc::clone(&posted);
                    async move {
                        let method = request.method().as_str().to_owned();
                        let path = request.uri().path().to_owned();
                        // An answer whose path holds a query is for that query alone.
                        let full = request
                            .uri()
                            .path_and_query()
                            .map_or_else(|| path.clone(), |full| full.as_str().to_owned());
                        let sent = request.into_body().collect().await.map_or_else(
                            |_| String::new(),
                            |body| String::from_utf8_lossy(&body.to_bytes()).into_owned(),
                        );
                        seen.lock()
                            .expect("log")
                            .push(format!("{method} {path} {sent}"));
                        let mut answers = answers.lock().expect("answers");
                        let (status, body) = answers
                            .iter()
                            .position(|(m, p, _, _)| *m == method && (*p == path || *p == full))
                            .map_or_else(
                                || (404, json!({})),
                                |index| {
                                    let (_, _, status, body) = answers.remove(index);
                                    (status, body)
                                },
                            );
                        drop(answers);
                        if status == 0 {
                            return Err::<_, Box<dyn std::error::Error + Send + Sync>>(
                                "connection reset by peer".into(),
                            );
                        }
                        let body = if body.is_null() {
                            echo(&posted, &method, &path, &sent)
                        } else {
                            body
                        };
                        Ok(http::Response::builder()
                            .status(status)
                            .header("content-type", "application/json")
                            .body(Full::new(bytes::Bytes::from(body.to_string())))
                            .expect("response"))
                    }
                },
            ))
            .with_auth(octocrab::AuthState::None)
            .build()
            .expect("client");
        (OctocrabGitHubService::with_test_client(client), log)
    }

    fn edit(at: &str, id: u64, login: &str) -> Value {
        json!({"editedAt": at, "editor": {"login": login, "databaseId": id}})
    }

    /// When the test issues were created; GitHub keeps each one's original
    /// body as an edit at this time.
    const CREATED: &str = "2025-12-31T00:00:00Z";

    fn edits_page(author: &Value, nodes: &[Value], next: Option<&str>) -> Value {
        json!({"data": {"repository": {"issue": {"author": author, "createdAt": CREATED, "userContentEdits": {
            "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
            "nodes": nodes
        }}}}})
    }

    #[test]
    fn the_account_and_tiers_use_the_documented_routes() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(account_and_tier_reads());
    }

    async fn account_and_tier_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(vec![
            ("GET", "/user", 200, json!({"id": 5, "login": "run-bot"})),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                200,
                json!({"permission": "write", "role_name": "maintain",
                    "user": {"id": 1, "login": "ann"}}),
            ),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                200,
                json!({"permission": "write", "role_name": "write",
                    "user": {"id": 1, "login": "ann"}}),
            ),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                502,
                json!({"message": "Bad Gateway"}),
            ),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                410,
                json!({"message": "Gone"}),
            ),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                200,
                json!({"permission": "admin", "role_name": "admin",
                    "user": {"id": 2, "login": "ann"}}),
            ),
            (
                "GET",
                "/repos/o/r/collaborators/ann/permission",
                200,
                json!({"permission": "admin", "role_name": "admin"}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let me = forge.current_user().await.expect("user");
        assert_eq!(me.login, "run-bot");
        assert_eq!(forge.current_user().await.expect("kept"), me);
        let ann = Account {
            id: "1".to_owned(),
            login: "ann".to_owned(),
        };
        assert_eq!(
            forge.access_level("o/r", &ann).await.expect("tier"),
            AccessTier::Maintain
        );
        // A `write` collaborator is below Maintain.
        assert_eq!(
            forge.access_level("o/r", &ann).await.expect("tier"),
            AccessTier::Write
        );
        // Only a 404 says the account is no collaborator: a 410 is a failed
        // read, as a 502 is.
        for why in ["a 502 is no tier", "a 410 is no tier"] {
            let answer = forge.access_level("o/r", &ann).await;
            assert_eq!(answer.expect_err(why).kind, FailureKind::Other, "{why}");
        }
        for why in ["another account's login", "an answer that names no one"] {
            let answer = forge.destination_access("o/r", &ann).await;
            assert_eq!(answer.expect_err(why).kind, FailureKind::Other);
        }
        let log = log.lock().expect("log").clone();
        assert_eq!(
            log.iter()
                .filter(|line| line.starts_with("GET /user "))
                .count(),
            1,
            "the account is read once"
        );
    }

    #[test]
    fn editors_sources_and_sizes_use_the_documented_routes() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(editor_source_and_size_reads());
    }

    /// The answers `editor_source_and_size_reads` is scripted with.
    fn editor_source_and_size_answers() -> Vec<(&'static str, &'static str, u16, Value)> {
        let zoe = json!({"login": "zoe", "databaseId": 9});
        vec![
            (
                "POST",
                "/graphql",
                200,
                edits_page(
                    &zoe,
                    &[
                        edit("2026-01-03T00:00:00Z", 1, "ann"),
                        edit("2026-01-02T00:00:00Z", 2, "bob"),
                    ],
                    Some("c1"),
                ),
            ),
            (
                "POST",
                "/graphql",
                200,
                edits_page(
                    &zoe,
                    &[
                        edit("2026-01-01T00:00:00Z", 1, "ann"),
                        edit(CREATED, 9, "zoe"),
                    ],
                    None,
                ),
            ),
            ("POST", "/graphql", 200, edits_page(&zoe, &[], None)),
            (
                "POST",
                "/graphql",
                200,
                edits_page(
                    &Value::Null,
                    &[
                        edit("2026-01-01T00:00:00Z", 1, "ann"),
                        json!({"editedAt": CREATED, "editor": null}),
                    ],
                    None,
                ),
            ),
            (
                "POST",
                "/graphql",
                200,
                edits_page(
                    &zoe,
                    &[json!({"editedAt": "2026-01-01T00:00:00Z", "editor": null})],
                    None,
                ),
            ),
            (
                "POST",
                "/graphql",
                200,
                serde_json::from_str(PR_STATE).expect("PR state"),
            ),
            (
                "POST",
                "/graphql",
                200,
                serde_json::from_str(PR_STATE).expect("PR state"),
            ),
            (
                "GET",
                "/repos/o/r/pulls/7",
                200,
                json!({"state": "open", "head": {"sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "ref": "b", "repo": {"full_name": "fork/r"}},
                    "base": {"ref": "main"}}),
            ),
            (
                "GET",
                "/repos/o/r/pulls/8",
                200,
                json!({"state": "open", "head": {"sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "ref": "b", "repo": null}, "base": {"ref": "main"}}),
            ),
            (
                "GET",
                "/repos/o/r/compare/main...aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                200,
                json!({"behind_by": 0}),
            ),
            (
                "GET",
                "/repos/o/r/compare/main...aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                200,
                json!({"behind_by": 0}),
            ),
            (
                "GET",
                "/repos/o/r/pulls/7",
                200,
                json!({"additions": 12, "deletions": 3}),
            ),
            ("GET", "/repos/o/r/pulls/8", 200, json!({"additions": null})),
        ]
    }

    async fn editor_source_and_size_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(editor_source_and_size_answers());
        let forge = GitHubRunForge::new(&service, &cancellation);
        let editors = forge.issue_editors("o/r#7").await.expect("editors");
        assert_eq!(
            editors
                .iter()
                .map(|editor| editor.login.as_str())
                .collect::<Vec<_>>(),
            ["ann", "bob"]
        );
        assert_eq!(forge.issue_editors("o/r#7").await.expect("unedited"), []);
        assert!(
            forge.issue_editors("o/r#7").await.is_err(),
            "an unnamed author and an unnamed editor are no match"
        );
        assert!(forge.issue_editors("o/r#7").await.is_err());
        let source =
            |change: Result<ChangeRequest, Failure>| change.expect("change").source_project;
        assert_eq!(
            source(forge.read_change("o/r#7").await).as_deref(),
            Some("fork/r")
        );
        assert_eq!(source(forge.read_change("o/r#8").await), None);
        assert_eq!(
            forge.change_size("o/r#7").await.expect("size"),
            Some(ChangeSize {
                additions: 12,
                deletions: 3
            })
        );
        assert_eq!(forge.change_size("o/r#8").await.expect("no figure"), None);
        assert_eq!(forge.change_size("o/r#9").await.expect("failed read"), None);
        let log = log.lock().expect("log").clone();
        let pages = log
            .iter()
            .filter(|line| line.contains("userContentEdits"))
            .collect::<Vec<_>>();
        assert!(pages[0].contains(r#""c":null"#), "{}", pages[0]);
        assert!(pages[1].contains(r#""c":"c1""#), "{}", pages[1]);
    }

    #[tokio::test]
    async fn audit_items_and_comment_writers_are_read() {
        let row = |number: u64, title: &str| {
            json!({"number": number, "title": title, "state": "closed", "body": "B",
                "repository_url": "https://api.github.com/repos/o/r",
                "html_url": format!("https://github.com/o/r/issues/{number}"),
                "user": {"id": 1, "login": "ann"}})
        };
        let mut pull = row(8, "/audit: x");
        pull["pull_request"] = json!({});
        let comment = |author: Value| {
            json!({"data": {"node": {"author": author, "createdAt": CREATED,
                "userContentEdits": {"pageInfo": {"hasNextPage": false},
                    "nodes": [edit("2026-01-02T00:00:00Z", 2, "bob"), edit(CREATED, 1, "ann")]}}}})
        };
        let issues_page = |query| {
            let base = "/repos/o/r/issues?state=all&sort=created&direction=desc";
            Box::leak(format!("{base}{query}").into_boxed_str()) as &'static str
        };
        let note = "/repos/o/r/issues/comments/77";
        let ann = json!({"login": "ann", "databaseId": 1});
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(vec![
            (
                "GET",
                issues_page("&per_page=2&page=1"),
                200,
                json!([row(9, "/audit: y"), pull]),
            ),
            (
                "GET",
                issues_page("&per_page=2&page=2"),
                200,
                json!([row(7, "x /audit: ")]),
            ),
            (
                "GET",
                issues_page("&per_page=2&page=1"),
                200,
                json!({"message": "odd"}),
            ),
            ("GET", note, 200, json!({"node_id": "IC_77"})),
            ("POST", "/graphql", 200, comment(ann)),
            ("GET", note, 200, json!({"node_id": "IC_77"})),
            ("POST", "/graphql", 200, comment(Value::Null)),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let first = forge
            .list_audit_items("o/r", "/audit: ", None, 2)
            .await
            .expect("page");
        assert_eq!(first.items.len(), 1);
        assert_eq!(first.items[0].reference, "o/r#9");
        assert!(!first.items[0].open);
        assert_eq!(first.next.as_deref(), Some("2"));
        let ending = forge
            .list_audit_items("o/r", "/audit: ", first.next.as_deref(), 2)
            .await
            .expect("last page");
        assert_eq!((ending.items.len(), ending.next), (0, None));
        assert!(
            forge
                .list_audit_items("o/r", "/audit: ", None, 2)
                .await
                .is_err()
        );
        let (author, editors) = forge.comment_writers("o/r#9", "77").await.expect("writers");
        assert_eq!(author.login, "ann");
        assert_eq!(editors.len(), 1);
        assert_eq!(editors[0].login, "bob");
        assert!(
            forge.comment_writers("o/r#9", "77").await.is_err(),
            "a deleted author"
        );
        let log = log.lock().expect("log").join("\n");
        assert!(log.contains(r#""id":"IC_77""#), "{log}");
    }

    #[tokio::test]
    async fn a_section_whose_edit_history_is_unreadable_does_not_count() {
        use larch_core::audit_epic_run::decisions::collect;
        const ID: &str = "20261101T000000Z-00aa";
        let body = format!(
            "<!-- larch:audit-epic-run-decisions:start {ID} -->\n## The operator's decisions (2026-11-01)\n\n1. taken: x\n   words: -\n<!-- larch:audit-epic-run-decisions:end {ID} -->\n"
        );
        let ann = json!({"login": "ann", "databaseId": 1});
        let whole = edits_page(&ann, &[], None);
        let edits = "/data/repository/issue/userContentEdits";
        let without = |at: &str, key: &str| {
            let mut page = whole.clone();
            let part = page.pointer_mut(&format!("{edits}{at}")).expect("part");
            part.as_object_mut().expect("object").remove(key);
            page
        };
        let unnamed = json!({"editedAt": CREATED, "editor": null});
        for (page, counted) in [
            (whole.clone(), 1),
            (edits_page(&ann, &[edit(CREATED, 1, "ann")], None), 1),
            // The issues list still names the author, but the edit history
            // names neither the author nor the editor at creation.
            (edits_page(&Value::Null, &[unnamed], None), 0),
            (without("/pageInfo", "hasNextPage"), 0),
            (without("", "pageInfo"), 0),
            (without("", "nodes"), 0),
        ] {
            let cancellation = crate::runtime::Cancellation::new();
            let (service, _) = scripted(vec![
                (
                    "GET",
                    "/repos/o/r/issues?state=all&sort=created&direction=desc&per_page=50&page=1",
                    200,
                    json!([{"number": 9, "title": "/audit-epic-run: x", "state": "open",
                        "body": body, "repository_url": "https://api.github.com/repos/o/r",
                        "user": {"id": 1, "login": "ann"}}]),
                ),
                (
                    "GET",
                    "/repos/o/r/issues/9/comments?per_page=100&page=1",
                    200,
                    json!([]),
                ),
                ("POST", "/graphql", 200, page),
                (
                    "GET",
                    "/repos/o/r/collaborators/ann/permission",
                    200,
                    json!({"role_name": "write", "user": {"id": 1, "login": "ann"}}),
                ),
            ]);
            let forge = GitHubRunForge::new(&service, &cancellation);
            let read = collect(&forge, "o/r", 1, 1).await.expect("read");
            assert_eq!(read.items.len(), counted, "{:?}", read.not_counted);
            if counted == 0 {
                let why = "its editors can't be read".to_owned();
                assert_eq!(read.not_counted, [("o/r#9, body".to_owned(), why)]);
            }
        }
    }

    /// The epic issue `o/r#7` with body `B`, as GitHub's issue read answers.
    fn epic_issue() -> Value {
        let mut issue: Value =
            serde_json::from_str(include_str!("../../../fixtures/github_issue.json"))
                .expect("issue fixture");
        issue["number"] = json!(7);
        issue["url"] = json!("https://api.github.com/repos/o/r/issues/7");
        issue["html_url"] = json!("https://github.com/o/r/issues/7");
        issue["body"] = json!("B");
        issue["updated_at"] = json!("2026-07-19T00:00:00Z");
        issue
    }

    #[tokio::test]
    async fn an_audit_item_is_an_issue_with_its_page() {
        let cancellation = crate::runtime::Cancellation::new();
        let mut issue = epic_issue();
        issue["title"] = json!("T");
        issue["labels"] = json!([]);
        issue["assignees"] = json!([]);
        let (service, log) = scripted(vec![
            ("POST", "/repos/o/r/issues", 201, issue.clone()),
            ("GET", "/repos/o/r/issues/7", 200, issue),
        ]);
        let filed = GitHubRunForge::new(&service, &cancellation)
            .create_audit_item("o/r", "T", "B")
            .await;
        let page = "https://github.com/o/r/issues/7".to_owned();
        assert_eq!(filed, Ok(("o/r#7".to_owned(), page)));
        assert_eq!(log.lock().expect("log").len(), 2);
    }

    #[test]
    fn a_lost_body_write_is_read_again_and_a_refused_one_is_denied() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(lost_and_refused_body_writes());
    }

    async fn lost_and_refused_body_writes() {
        let cancellation = crate::runtime::Cancellation::new();
        let reads =
            |count: usize| (0..count).map(|_| ("GET", "/repos/o/r/issues/7", 200, epic_issue()));
        // A server error on the write: the read-back shows the body unchanged.
        let mut answers: Vec<_> = reads(4).collect();
        answers.push((
            "PATCH",
            "/repos/o/r/issues/7",
            502,
            json!({"message": "Bad Gateway"}),
        ));
        let (service, _) = scripted(answers);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let lost = forge
            .write_epic_body("o/r#7", "B", "B2")
            .await
            .expect_err("the write did not land");
        assert!(
            matches!(lost.kind, FailureKind::Timeout | FailureKind::Other),
            "{lost}"
        );
        // A permission refusal of the write is no lost answer.
        let mut answers: Vec<_> = reads(3).collect();
        answers.push((
            "PATCH",
            "/repos/o/r/issues/7",
            403,
            json!({"message": "Resource not accessible by integration"}),
        ));
        let (service, _) = scripted(answers);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let refused = forge
            .write_epic_body("o/r#7", "B", "B2")
            .await
            .expect_err("the write is refused");
        assert_eq!(refused.kind, FailureKind::Denied, "{refused}");
    }

    #[test]
    fn session_comments_count_by_their_authors_access() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(counted_by_access());
    }

    /// Whatever the association says, the permission answer decides.
    async fn counted_by_access() {
        let costs = "<!-- implement-epic:costs:20261201T100000Z-00aa -->";
        let row = |id: u64, login: &str, association: &str, body: &str| {
            json!({
                "id": id, "body": body, "author_association": association,
                "created_at": "2026-12-01T10:00:00Z",
                "user": {"login": login, "id": id},
            })
        };
        let comments = json!([
            row(1, "member", "MEMBER", costs),
            row(2, "helper", "COLLABORATOR", costs),
            row(3, "writer", "NONE", costs),
            row(4, "gone", "MEMBER", costs),
            row(5, "talker", "OWNER", "hello"),
        ]);
        let access = |login: &str, id: u64, role: &str| json!({"permission": "write", "role_name": role, "user": {"login": login, "id": id}});
        let reads = |last: (u16, Value)| {
            vec![
                (
                    "GET",
                    "/repos/o/r/issues/7/comments?per_page=100&page=1",
                    200,
                    comments.clone(),
                ),
                (
                    "GET",
                    "/repos/o/r/collaborators/member/permission",
                    200,
                    access("member", 1, "read"),
                ),
                (
                    "GET",
                    "/repos/o/r/collaborators/helper/permission",
                    200,
                    access("helper", 2, "triage"),
                ),
                (
                    "GET",
                    "/repos/o/r/collaborators/writer/permission",
                    200,
                    access("writer", 3, "write"),
                ),
                (
                    "GET",
                    "/repos/o/r/collaborators/gone/permission",
                    last.0,
                    last.1,
                ),
            ]
        };
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(reads((404, json!({"message": "Not Found"}))));
        let forge = GitHubRunForge::new(&service, &cancellation);
        let read = session_comments(&forge, "o/r#7").await.expect("comments");
        let trusted: Vec<&str> = read
            .iter()
            .filter(|comment| comment.trusted)
            .map(|comment| comment.author.as_str())
            .collect();
        assert_eq!(trusted, ["writer"]);
        assert_eq!(read.len(), 5, "the others are listed, not trusted");
        assert!(
            !log.lock()
                .expect("log")
                .iter()
                .any(|line| line.contains("talker")),
            "a comment that is no record costs no read"
        );

        let (service, _) = scripted(reads((502, json!({"message": "Bad Gateway"}))));
        let forge = GitHubRunForge::new(&service, &cancellation);
        let refused = session_comments(&forge, "o/r#7").await.expect_err("unread");
        assert!(
            refused.contains("gone's access to o/r can't be read"),
            "{refused}"
        );
    }

    #[test]
    fn an_issues_comments_are_read_over_every_page_oldest_first() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(comments_over_pages());
    }

    fn comment_rows(first: u64, count: u64) -> Value {
        Value::Array(
            (first..first + count)
                .map(|id| {
                    json!({
                        "id": id, "body": format!("c{id}"), "author_association": "NONE",
                        "created_at": format!("2026-12-01T10:00:{:02}Z", id % 60),
                        "user": {"login": "ann", "id": 7},
                    })
                })
                .collect(),
        )
    }

    async fn comments_over_pages() {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, _) = scripted(vec![
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=100&page=1",
                200,
                comment_rows(1, 100),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=100&page=2",
                200,
                comment_rows(101, 1),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let comments = forge.comments("o/r#5").await.expect("comments");
        assert_eq!(comments.len(), 101, "both pages are read");
        assert!(
            comments
                .iter()
                .zip(1..)
                .all(|(comment, id)| comment.id == id.to_string()
                    && comment.body == format!("c{id}")
                    && !comment.system),
            "in the forge's order, oldest first"
        );
        assert_eq!(
            (
                comments[100].author.as_str(),
                comments[100].author_id.as_str(),
                comments[100].created_at.as_str()
            ),
            ("ann", "7", "2026-12-01T10:00:41Z")
        );
    }

    #[test]
    fn a_comment_list_the_page_limit_would_cut_is_refused() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(comments_past_the_page_limit());
    }

    /// Ten full pages: the page limit would cut the newest comments.
    async fn comments_past_the_page_limit() {
        let cancellation = crate::runtime::Cancellation::new();
        let route = "/repos/o/r/issues/5/comments";
        let (service, log) = scripted(
            (0..10)
                .map(|page| ("GET", route, 200, comment_rows(page * 100 + 1, 100)))
                .collect(),
        );
        let forge = GitHubRunForge::new(&service, &cancellation);
        let refused = forge
            .comments("o/r#5")
            .await
            .expect_err("a cut list is refused");
        assert!(refused.detail.contains("more than 1000"), "{refused}");
        assert_eq!(log.lock().expect("log").len(), 10);
    }

    #[test]
    fn a_comment_answer_that_is_no_list_is_refused() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(comments_that_are_no_list());
    }

    /// #9465: read as no comments, it would allow a second post.
    async fn comments_that_are_no_list() {
        use http_body_util::Full;
        for body in ["[{\"id\": 1", r#"{"message": "odd"}"#, ""] {
            let client = octocrab::OctocrabBuilder::new_empty()
                .with_service(tower::service_fn(
                    move |_: http::Request<octocrab::OctoBody>| {
                        std::future::ready(Ok::<_, std::convert::Infallible>(
                            http::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(bytes::Bytes::from(body)))
                                .expect("response"),
                        ))
                    },
                ))
                .with_auth(octocrab::AuthState::None)
                .build()
                .expect("client");
            let service = OctocrabGitHubService::with_test_client(client);
            let cancellation = crate::runtime::Cancellation::new();
            let refused = GitHubRunForge::new(&service, &cancellation)
                .comments("o/r#5")
                .await
                .expect_err("no list of comments");
            assert!(refused.detail.contains("no list"), "{body}: {refused}");
        }
    }

    /// Comment rows in GitHub's REST shape whose bodies hold `bytes` bytes
    /// each, ids from `first`.
    fn sized_comments(first: u64, count: u64, bytes: usize) -> Value {
        Value::Array(
            (first..first + count)
                .map(|id| comment_answer(id, "5", &format!("c{id}{}", "x".repeat(bytes))))
                .collect(),
        )
    }

    /// Comment `id` on `o/r#<issue>`, as GitHub answers it.
    fn comment_answer(id: u64, issue: &str, body: &str) -> Value {
        let user =
            serde_json::from_str::<Value>(include_str!("../../../fixtures/github_issue.json"))
                .expect("issue fixture")["user"]
                .clone();
        json!({
            "id": id, "node_id": format!("C_{id}"),
            "url": format!("https://api.github.com/repos/o/r/issues/comments/{id}"),
            "html_url": format!("https://github.com/o/r/issues/{issue}#issuecomment-{id}"),
            "body": body,
            "user": user, "author_association": "MEMBER",
            "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:00:00Z",
        })
    }

    /// A comment answer for a `null` scripted one: a POST to
    /// `.../issues/<n>/comments` posts a comment of the body `sent`, and a GET
    /// lists those posted so far, so a comment's read-back finds it.
    fn echo(posted: &std::sync::Mutex<Vec<Value>>, method: &str, path: &str, sent: &str) -> Value {
        let mut posted = posted.lock().expect("posted");
        if method == "GET" {
            return Value::Array(posted.clone());
        }
        let issue = path
            .trim_end_matches("/comments")
            .rsplit('/')
            .next()
            .unwrap_or("0");
        let body = serde_json::from_str::<Value>(sent)
            .ok()
            .and_then(|sent| sent.get("body").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        let comment = comment_answer(posted.len() as u64 + 1, issue, &body);
        posted.push(comment.clone());
        comment
    }

    /// Bytes in one comment body: 100 such comments pass the 2 MiB response
    /// cap, 50 fit.
    const LARGE_COMMENT: usize = 22_000;

    #[test]
    fn a_comment_page_past_the_cap_is_read_in_smaller_pages_and_the_write_lands() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(comments_past_the_cap());
    }

    /// The checkpoint's comment write on an issue whose first 100 comments
    /// pass the cap: the list read and the posted comment's list read-back
    /// both fall back to pages of 50.
    async fn comments_past_the_cap() {
        let cancellation = crate::runtime::Cancellation::new();
        let route = "/repos/o/r/issues/5/comments";
        let mut posted = sized_comments(130, 1, 0)[0].clone();
        posted["body"] = json!("session");
        let mut last = sized_comments(101, 29, LARGE_COMMENT);
        last.as_array_mut().expect("rows").push(posted.clone());
        let (service, log) = scripted(vec![
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=100&page=1",
                200,
                sized_comments(1, 100, LARGE_COMMENT),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=1",
                200,
                sized_comments(1, 50, LARGE_COMMENT),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=2",
                200,
                sized_comments(51, 50, LARGE_COMMENT),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=3",
                200,
                sized_comments(101, 29, LARGE_COMMENT),
            ),
            ("POST", route, 201, posted),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=100",
                200,
                sized_comments(1, 100, LARGE_COMMENT),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=1",
                200,
                sized_comments(1, 50, LARGE_COMMENT),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=2",
                200,
                sized_comments(51, 50, LARGE_COMMENT),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=3",
                200,
                last,
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let comments = forge.comments("o/r#5").await.expect("comments");
        assert!(
            comments
                .iter()
                .zip(1..)
                .all(|(comment, id)| comment.id == id.to_string()),
            "every comment, in the forge's order"
        );
        assert_eq!(comments.len(), 129);
        let id = forge
            .post_comment("o/r#5", "session")
            .await
            .expect("the write lands");
        assert_eq!(id, "130");
        assert_eq!(log.lock().expect("log").len(), 9, "every answer is used");
    }

    /// #9525: a refused comment is told from one whose outcome is unknown.
    #[test]
    fn a_failed_comment_says_whether_it_was_refused() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(failed_comments());
    }

    async fn failed_comments() {
        let cancellation = crate::runtime::Cancellation::new();
        let route = "/repos/o/r/issues/5/comments";
        for (status, kind) in [
            (403, FailureKind::Rejected),
            (404, FailureKind::Rejected),
            (408, FailureKind::Other),
            (422, FailureKind::Rejected),
            (429, FailureKind::Rejected),
            (500, FailureKind::Other),
            (502, FailureKind::Other),
            // It landed, and its answer can't be read.
            (201, FailureKind::Other),
        ] {
            let (service, log) = scripted(vec![("POST", route, status, json!({"message": "no"}))]);
            let forge = GitHubRunForge::new(&service, &cancellation);
            let failed = forge.post_comment("o/r#5", "text").await;
            assert_eq!(failed.expect_err("failed").kind, kind, "{status}");
            let posts = log
                .lock()
                .expect("log")
                .iter()
                .filter(|line| line.starts_with("POST"))
                .count();
            assert_eq!(posts, 1, "{status}: sent once");
        }
        // Never sent.
        let (service, log) = scripted(Vec::new());
        let forge = GitHubRunForge::new(&service, &cancellation);
        let private = forge
            .post_comment("o/r#5", "see -----BEGIN RSA PRIVATE KEY-----")
            .await
            .expect_err("refused");
        assert_eq!(private.kind, FailureKind::Rejected);
        assert!(log.lock().expect("log").is_empty());
    }

    #[test]
    fn a_comment_past_the_cap_on_its_own_is_refused_by_route() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(one_comment_past_the_cap());
    }

    async fn one_comment_past_the_cap() {
        let cancellation = crate::runtime::Cancellation::new();
        let huge = || sized_comments(1, 1, 2 * 1024 * 1024);
        let (service, log) = scripted(vec![
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=100&page=1",
                200,
                huge(),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=1",
                200,
                huge(),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=25&page=1",
                200,
                huge(),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=5&page=1",
                200,
                huge(),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=1&page=1",
                200,
                huge(),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let refused = forge
            .comments("o/r#5")
            .await
            .expect_err("one comment past the cap");
        assert!(
            refused.detail.contains(
                "/repos/o/r/issues/5/comments: row 1 alone passes the 2097152-byte response cap"
            ),
            "{refused}"
        );
        assert_eq!(log.lock().expect("log").len(), 5);
    }

    #[test]
    fn a_comment_page_too_large_to_read_is_read_again_in_smaller_pages() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(comments_in_smaller_pages());
    }

    /// Page 1 of 100 passes the 2 MiB response limit, as #9138's epic does
    /// (#9356): it is read again in pages of 50, then 25, which go on from
    /// where the larger pages stopped.
    async fn comments_in_smaller_pages() {
        let cancellation = crate::runtime::Cancellation::new();
        let large = json!([{"body": "x".repeat(2 * 1024 * 1024)}]);
        let (service, log) = scripted(vec![
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=100&page=1",
                200,
                large.clone(),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=1",
                200,
                comment_rows(1, 50),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=50&page=2",
                200,
                large,
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=25&page=3",
                200,
                comment_rows(51, 25),
            ),
            (
                "GET",
                "/repos/o/r/issues/5/comments?per_page=25&page=4",
                200,
                comment_rows(76, 3),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let comments = forge.comments("o/r#5").await.expect("comments");
        assert!(
            comments
                .iter()
                .zip(1..)
                .all(|(comment, id)| comment.id == id.to_string()),
            "every comment once, oldest first"
        );
        assert_eq!(comments.len(), 78);
        assert_eq!(log.lock().expect("log").len(), 5);
    }

    #[test]
    fn a_comment_is_read_and_deleted_by_id_on_the_epic_only() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(comment_by_id());
    }

    async fn comment_by_id() {
        let cancellation = crate::runtime::Cancellation::new();
        let comment = |issue: u64| {
            json!({
                "id": 41, "body": "part", "author_association": "MEMBER",
                "created_at": "2026-12-01T10:00:00Z",
                "user": {"login": "run-bot"},
                "issue_url": format!("https://api.github.com/repos/o/r/issues/{issue}"),
            })
        };
        let (service, log) = scripted(vec![
            ("GET", "/repos/o/r/issues/comments/41", 200, comment(7)),
            ("GET", "/repos/o/r/issues/comments/41", 200, comment(8)),
            (
                "GET",
                "/repos/o/r/issues/comments/42",
                404,
                json!({"message": "Not Found"}),
            ),
            (
                "GET",
                "/repos/o/r/issues/comments/43",
                502,
                json!({"message": "Bad Gateway"}),
            ),
            ("DELETE", "/repos/o/r/issues/comments/41", 204, Value::Null),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let read = forge
            .read_comment("o/r#7", "41")
            .await
            .expect("read")
            .expect("on the epic");
        assert_eq!(
            (
                read.id.as_str(),
                read.author.as_str(),
                read.trusted,
                read.body.as_str()
            ),
            ("41", "run-bot", false, "part"),
            "a member may have read access only"
        );
        assert_eq!(
            (read.created_at.as_str(), read.system),
            ("2026-12-01T10:00:00Z", false)
        );
        assert_eq!(
            forge.read_comment("o/r#7", "41").await,
            Ok(None),
            "another issue's"
        );
        assert_eq!(forge.read_comment("o/r#7", "42").await, Ok(None), "missing");
        assert_eq!(
            forge
                .read_comment("o/r#7", "43")
                .await
                .expect_err("an outage is no missing comment")
                .kind,
            FailureKind::Other
        );
        assert!(forge.read_comment("o/r#7", "x").await.is_err());
        forge.delete_comment("o/r#7", "41").await.expect("deleted");
        assert!(
            log.lock()
                .expect("log")
                .iter()
                .any(|line| line.starts_with("DELETE /repos/o/r/issues/comments/41"))
        );
    }

    #[test]
    fn a_body_write_whose_connection_drops_is_a_timeout() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(dropped_body_write());
    }

    async fn dropped_body_write() {
        let cancellation = crate::runtime::Cancellation::new();
        let read = ("GET", "/repos/o/r/issues/7", 200, epic_issue());
        let dropped_read = ("GET", "/repos/o/r/issues/7", 0, json!({}));
        // The write's connection drops, and so does each of its three reads
        // of the issue; the owner's own read-back then finds the body as it
        // was, so the write never reached GitHub.
        let (service, log) = scripted(vec![
            read.clone(),
            read.clone(),
            ("PATCH", "/repos/o/r/issues/7", 0, json!({})),
            dropped_read.clone(),
            dropped_read.clone(),
            dropped_read,
            read,
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let lost = forge
            .write_epic_body("o/r#7", "B", "B2")
            .await
            .expect_err("the write did not land");
        assert_eq!(lost.kind, FailureKind::Timeout, "{lost}");
        assert_eq!(log.lock().expect("log").len(), 7, "every answer is used");
    }

    #[test]
    fn a_closed_issue_reads_how_it_was_closed_and_an_open_one_its_done_title() {
        let closed = |reason: Value| {
            issue_view(&json!({"state": "closed", "title": "Fix", "state_reason": reason}))
                .resolution
        };
        assert_eq!(closed(json!("completed")), Some(Resolution::Completed));
        assert_eq!(closed(Value::Null), Some(Resolution::Completed));
        assert_eq!(closed(json!("not_planned")), Some(Resolution::NotPlanned));
        assert_eq!(closed(json!("duplicate")), Some(Resolution::Duplicate));
        assert_eq!(closed(json!("other")), Some(Resolution::Other));
        let open = |title: String| issue_view(&json!({"state": "open", "title": title})).resolution;
        assert_eq!(
            open(format!("{DONE_PREFIX}Fix")),
            Some(Resolution::Completed)
        );
        assert_eq!(open(format!("{IMPLEMENTING_PREFIX}Fix")), None);
        assert_eq!(open("Fix".to_owned()), None);
    }

    #[test]
    fn a_sub_issue_add_refused_at_the_limit_is_the_child_limit() {
        // The sub-issue add's refusal and the parent read after it.
        let refusal = status_failure(
            422,
            &json!({
                "message": "Validation Failed",
                "errors": [{"resource": "Issue", "code": "custom", "field": "sub_issue_id"}],
                "status": "422"
            }),
            "/repos/o/r/issues/1/sub_issues",
        );
        let parent = |total: u64| json!({"number": 1, "state": "open", "sub_issues_summary": {"total": total, "completed": 0, "percent_completed": 0}});
        let limited = child_limit(refusal.clone(), &parent(SUB_ISSUE_LIMIT));
        assert_eq!(limited.kind, FailureKind::ChildLimit);
        assert_eq!(limited.detail, refusal.detail);
        assert_eq!(child_limit(refusal.clone(), &parent(99)), refusal);
        assert_eq!(child_limit(refusal.clone(), &json!({"number": 1})), refusal);
        let denied = status_failure(403, &json!({"message": "Forbidden"}), "sub_issues");
        assert_eq!(
            child_limit(denied.clone(), &parent(SUB_ISSUE_LIMIT)),
            denied
        );
    }

    #[test]
    fn a_sub_issue_add_refused_for_its_parent_is_another_parent() {
        let route = "/repos/o/r/issues/1/sub_issues";
        let errors = json!({
            "message": "Validation Failed",
            "errors": [{"resource": "Issue", "code": "custom", "field": "sub_issue_id", "message": "Sub issue may only have one parent"}],
            "status": "422"
        });
        let refused = other_parent(status_failure(422, &errors, route), &errors);
        assert_eq!(refused.kind, FailureKind::OtherParent);
        let message = json!({"message": "Sub issue may only have one parent"});
        assert_eq!(
            other_parent(status_failure(422, &message, route), &message).kind,
            FailureKind::OtherParent
        );
        let plain = json!({"message": "Validation Failed", "errors": [{"code": "custom"}]});
        let rejected = status_failure(422, &plain, route);
        assert_eq!(other_parent(rejected.clone(), &plain), rejected);
        let denied = status_failure(403, &message, route);
        assert_eq!(other_parent(denied.clone(), &message), denied);
    }

    #[test]
    fn a_person_close_names_the_last_closer() {
        let events = [
            json!({"event": "closed", "actor": {"login": "bob"}}),
            json!({"event": "reopened", "actor": {"login": "ann"}}),
            json!({"event": "closed", "actor": {"login": "alice"}}),
            json!({"event": "labeled", "actor": {"login": "carl"}}),
        ];
        assert_eq!(closer_login(&events).as_deref(), Some("alice"));
        assert_eq!(
            closer_login(&[json!({"event": "closed", "actor": null})]),
            None
        );
        assert_eq!(closer_login(&[]), None);
    }

    #[test]
    fn a_person_close_whose_events_read_fails_has_no_closer_name() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(closer_without_events());
    }

    async fn closer_without_events() {
        let cancellation = crate::runtime::Cancellation::new();
        let mut closed = epic_issue();
        closed["state"] = json!("closed");
        // No pull request closed the issue, and its events read fails: the
        // closer is a person or a push with no name, and no error.
        let (service, log) = scripted(vec![
            ("GET", "/repos/o/r/issues/7", 200, closed),
            (
                "POST",
                "/graphql",
                200,
                json!({"data": {"repository": {"issues": {
                    "nodes": [{"number": 7, "closedByPullRequestsReferences": {
                        "nodes": [], "pageInfo": {"hasNextPage": false}}}],
                    "pageInfo": {"hasNextPage": false, "endCursor": null}
                }}}}),
            ),
            (
                "GET",
                "/repos/o/r/issues/7/events",
                403,
                json!({"message": "Resource not accessible by integration"}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert_eq!(
            forge.closed_by("o/r#7").await.expect("best-effort name"),
            Some(Closer::Other(None))
        );
        assert!(
            log.lock()
                .expect("log")
                .iter()
                .any(|request| request.starts_with("GET /repos/o/r/issues/7/events")),
            "the events read was tried"
        );
    }

    #[test]
    fn an_open_linked_pr_is_no_closer() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(closer_with_an_open_linked_pr());
    }

    async fn closer_with_an_open_linked_pr() {
        let cancellation = crate::runtime::Cancellation::new();
        let mut closed = epic_issue();
        closed["state"] = json!("closed");
        // A person closed the issue while its open PR, with a closing
        // keyword, is listed among its closure references: the closer is
        // the person, not the PR.
        let (service, _log) = scripted(vec![
            ("GET", "/repos/o/r/issues/7", 200, closed),
            (
                "POST",
                "/graphql",
                200,
                json!({"data": {"repository": {"issues": {
                    "nodes": [{"number": 7, "closedByPullRequestsReferences": {
                        "nodes": [{"url": "https://github.com/o/r/pull/8", "merged": false}],
                        "pageInfo": {"hasNextPage": false}}}],
                    "pageInfo": {"hasNextPage": false, "endCursor": null}
                }}}}),
            ),
            (
                "GET",
                "/repos/o/r/issues/7/events",
                200,
                json!([{"event": "closed", "actor": {"login": "alice"}}]),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert_eq!(
            forge.closed_by("o/r#7").await.expect("closer"),
            Some(Closer::Other(Some("alice".to_owned())))
        );
    }

    #[test]
    fn the_default_branch_checks_skip_tag_and_pull_request_runs() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(default_branch_reads());
    }

    async fn default_branch_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let runs = json!({"total_count": 3, "workflow_runs": [
            {"id": 1, "name": "ci", "head_branch": "main", "event": "push", "run_attempt": 3, "status": "completed", "conclusion": "failure"},
            {"id": 2, "name": "ci", "head_branch": "main", "event": "pull_request", "status": "completed", "conclusion": "success"},
            {"id": 3, "name": "release", "head_branch": "v1", "event": "push", "status": "completed", "conclusion": "success"}
        ]});
        let jobs = json!({"total_count": 1, "jobs": [{"id": 7, "name": "build", "status": "completed",
            "conclusion": "failure", "steps": [{"name": "Set up job", "conclusion": "failure"}]}]});
        let (service, log) = scripted(vec![
            ("GET", "/repos/o/r", 200, json!({"default_branch": "main"})),
            ("GET", "/repos/o/r/actions/runs", 200, runs),
            ("GET", "/repos/o/r/actions/runs/1/jobs", 200, jobs),
            (
                "GET",
                "/repos/o/r/commits/c1/check-runs",
                200,
                json!({"total_count": 0, "check_runs": []}),
            ),
            (
                "GET",
                "/repos/o/r/commits/c1/status",
                200,
                listed("statuses", &json!([])),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let read = forge
            .default_branch_checks("o/r", "c1")
            .await
            .expect("read");
        let (checks, retries) = (read.checks, read.retries);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].label(), "ci/build");
        assert_eq!(checks[0].infra.as_deref(), Some("system-failure"));
        assert_eq!(retries.get("ci/build"), Some(&2));
        let sent = log.lock().expect("log").clone();
        assert!(
            !sent
                .iter()
                .any(|line| line.contains("runs/2/") || line.contains("runs/3/")),
            "{sent:?}"
        );
    }

    /// A run of workflow 5 at the head: its number, status and conclusion.
    fn run_of(number: u64, status: &str, conclusion: &str) -> Value {
        json!({"id": number, "name": "ci", "workflow_id": 5, "run_number": number, "run_attempt": 1,
            "head_repository": {"id": 1}, "head_branch": "f", "head_sha": "h1", "event": "pull_request",
            "pull_requests": [{"number": 8}], "status": status, "conclusion": conclusion,
            "html_url": format!("run/{number}")})
    }

    /// `run` with `change` laid over it.
    fn with(mut run: Value, change: &Value) -> Value {
        for (key, value) in change.as_object().expect("an object") {
            run[key] = value.clone();
        }
        run
    }

    fn job_of(id: u64, name: &str, conclusion: &str) -> Value {
        json!({"id": id, "name": name, "status": "completed", "conclusion": conclusion})
    }

    type Answer = (&'static str, &'static str, u16, Value);

    /// A whole list of `rows` under `key`, as GitHub answers its first page.
    fn listed(key: &str, rows: &Value) -> Value {
        json!({"total_count": rows.as_array().map_or(0, Vec::len), key: rows})
    }

    /// The answers of a head's reads: its runs, then each run's jobs.
    fn head_answers(runs: &[Value], jobs: Vec<(&'static str, Value)>) -> Vec<Answer> {
        let mut answers = vec![
            ("GET", "/repos/o/r", 200, json!({"default_branch": "main"})),
            (
                "GET",
                "/repos/o/r/actions/runs",
                200,
                listed("workflow_runs", &json!(runs)),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/status",
                200,
                listed("statuses", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                listed("check_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/pulls/5",
                200,
                json!({"base": {"ref": "main"}}),
            ),
        ];
        answers.extend(
            jobs.into_iter()
                .map(|(path, jobs)| ("GET", path, 200, listed("jobs", &jobs))),
        );
        answers
    }

    const JOBS_1: &str = "/repos/o/r/actions/runs/1/jobs";
    const JOBS_2: &str = "/repos/o/r/actions/runs/2/jobs";

    #[test]
    fn the_newest_run_of_each_workflow_event_and_target_is_judged() {
        let old = || run_of(1, "completed", "cancelled");
        let new = || run_of(2, "completed", "success");
        let left = |runs: Vec<Value>| -> Vec<u64> {
            newest_runs(runs)
                .0
                .iter()
                .filter_map(|run| run["id"].as_u64())
                .collect()
        };
        assert_eq!(left(vec![old(), new()]), [2]);
        assert_eq!(
            left(vec![new(), old()]),
            [2],
            "whatever the listing's order"
        );
        let push = json!({"event": "push", "pull_requests": []});
        assert_eq!(left(vec![with(old(), &push), with(new(), &push)]), [2]);
        for (change, why) in [
            (
                json!({"workflow_id": 6}),
                "another workflow of the same name",
            ),
            (json!({"event": "pull_request_target"}), "another event"),
            (json!({"pull_requests": [{"number": 9}]}), "another PR"),
            (json!({"head_repository": {"id": 2}}), "a fork's"),
            (json!({"workflow_id": null}), "no workflow id"),
            (json!({"run_number": null}), "no run number"),
        ] {
            assert_eq!(left(vec![old(), with(new(), &change)]), [1, 2], "{why}");
        }
        let tag = with(with(new(), &push), &json!({"head_branch": "v1"}));
        assert_eq!(left(vec![with(old(), &push), tag]), [1, 2], "a tag's push");
        let shared = json!({"pull_requests": [{"number": 8}, {"number": 9}]});
        assert_eq!(
            left(vec![with(old(), &shared), with(new(), &shared)]),
            [1, 2],
            "whose run it is can't be told"
        );
        let fork = json!({"pull_requests": [], "display_title": "Fix"});
        assert_eq!(
            left(vec![with(old(), &fork), with(new(), &fork)]),
            [1, 2],
            "no PR is known, and a title is none"
        );
        let again = with(old(), &json!({"run_attempt": 2}));
        assert_eq!(
            newest_runs(vec![old(), again.clone(), again.clone()]),
            (vec![again], vec![]),
            "one run listed again replaces none"
        );
        assert_eq!(newest_runs(vec![old(), new()]), (vec![new()], vec![old()]));
    }

    #[test]
    fn a_forks_runs_are_told_apart_by_the_only_pr_of_their_head() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(fork_reads());
    }

    async fn fork_reads() {
        const PULLS: &str = "/repos/o/r/pulls?state=all&head=fork%3Af";
        let cancellation = crate::runtime::Cancellation::new();
        let fork = |title: &str| {
            json!({"pull_requests": [], "display_title": title,
                "head_repository": {"id": 7, "owner": {"login": "fork"}}})
        };
        let pull = |number: u64, id: u64| json!({"number": number, "head": {"repo": {"id": id}}});
        for (status, pulls, failed, why) in [
            (200, json!([pull(8, 7)]), false, "one PR, its title changed"),
            (200, json!([pull(8, 7), pull(9, 7)]), true, "two PRs"),
            (200, json!([pull(8, 6)]), true, "another repository's PR"),
            (200, json!([]), true, "no PR"),
            (404, json!({}), true, "a failed read"),
        ] {
            let runs = [
                with(run_of(2, "completed", "success"), &fork("New title")),
                with(run_of(1, "completed", "failure"), &fork("Title")),
            ];
            let mut answers = head_answers(
                &runs,
                vec![
                    (JOBS_1, json!([job_of(10, "a", "failure")])),
                    (JOBS_2, json!([job_of(20, "a", "success")])),
                ],
            );
            answers.push(("GET", PULLS, status, pulls));
            let (service, _) = scripted(answers);
            let read = GitHubRunForge::new(&service, &cancellation)
                .all_checks("o/r", "h1")
                .await
                .expect("checks");
            assert_eq!(read.iter().any(Check::failed), failed, "{why}");
        }
        let alone = [with(run_of(2, "completed", "success"), &fork("Title"))];
        let (service, log) = scripted(head_answers(&alone, vec![(JOBS_2, json!([]))]));
        GitHubRunForge::new(&service, &cancellation)
            .all_checks("o/r", "h1")
            .await
            .expect("checks");
        let sent = log.lock().expect("log").clone();
        assert!(!sent.iter().any(|line| line.contains("/pulls")), "{sent:?}");
    }

    #[test]
    fn a_waiting_run_keeps_its_jobs_beside_the_approval() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(waiting_reads());
    }

    async fn waiting_reads() {
        use larch_core::implement_epic::ci::{CiVerdict, Decision, decide};
        let cancellation = crate::runtime::Cancellation::new();
        let open = |status: &str| json!({"id": 21, "name": "b", "status": status});
        let manual = Decision::Final(CiVerdict::Manual);
        for (jobs, checks, decision) in [
            (json!([]), 1, manual.clone()),
            (json!([job_of(20, "a", "success")]), 2, manual.clone()),
            (json!([open("waiting")]), 1, manual),
            (json!([open("in_progress")]), 2, Decision::Wait),
            (
                json!([job_of(20, "a", "failure")]),
                2,
                Decision::Final(CiVerdict::Red),
            ),
        ] {
            let runs = [run_of(2, "waiting", "")];
            let (service, _) = scripted(head_answers(&runs, vec![(JOBS_2, jobs.clone())]));
            let read = GitHubRunForge::new(&service, &cancellation)
                .all_checks("o/r", "h1")
                .await
                .expect("checks");
            assert_eq!(read.len(), checks, "{jobs}");
            assert_eq!(decide(&read, &BTreeMap::new(), 100, false), decision);
        }
    }

    #[test]
    fn a_label_change_that_starts_a_replacement_is_judged_by_the_replacement() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(replaced_reads());
    }

    async fn replaced_reads() {
        use larch_core::implement_epic::ci::{CiVerdict, Decision, decide};
        let cancellation = crate::runtime::Cancellation::new();
        let old = || run_of(1, "completed", "cancelled");
        let green = json!([
            job_of(20, "a (1)", "success"),
            job_of(21, "a (2)", "success")
        ]);
        let failed = json!([
            job_of(20, "a (1)", "success"),
            job_of(21, "a (2)", "failure")
        ]);
        let failing = Decision::Final(CiVerdict::Red);
        for (new, jobs, checks, decision, why) in [
            (
                "success",
                &green,
                2,
                Decision::Final(CiVerdict::Green),
                "green",
            ),
            ("failure", &failed, 2, failing.clone(), "its own failure"),
            ("", &json!([]), 1, Decision::Wait, "no job yet"),
            ("", &green, 3, Decision::Wait, "the next job not listed yet"),
            (
                "cancelled",
                &json!([]),
                1,
                failing.clone(),
                "cancelled before a job",
            ),
            (
                "startup_failure",
                &json!([]),
                1,
                failing.clone(),
                "never started",
            ),
        ] {
            let status = if new.is_empty() {
                "in_progress"
            } else {
                "completed"
            };
            let runs = vec![run_of(2, status, new), old()];
            let (service, log) = scripted(head_answers(&runs, vec![(JOBS_2, jobs.clone())]));
            let read = GitHubRunForge::new(&service, &cancellation)
                .all_checks("o/r", "h1")
                .await
                .expect("checks");
            assert_eq!(read.len(), checks, "{why}");
            assert_eq!(
                decide(&read, &BTreeMap::new(), 100, false),
                decision,
                "{why}"
            );
            let sent = log.lock().expect("log").clone();
            assert!(!sent.iter().any(|line| line.contains("runs/1/")), "{why}");
        }
        let jobs = json!([job_of(10, "a", "cancelled")]);
        let (service, _) = scripted(head_answers(&[old()], vec![(JOBS_1, jobs)]));
        let read = GitHubRunForge::new(&service, &cancellation)
            .all_checks("o/r", "h1")
            .await
            .expect("checks");
        assert_eq!(
            decide(&read, &BTreeMap::new(), 100, false),
            failing,
            "cancelled for good"
        );
    }

    /// The default branch's CI of h1, whose `run` 1 with `jobs` was cancelled,
    /// when the lookup of later pushes answers `later`.
    async fn cancelled_push(
        run: Value,
        jobs: Value,
        later: Option<(u16, Value)>,
    ) -> Result<DefaultCi, Failure> {
        const LATER: &str =
            "/repos/o/r/actions/workflows/5/runs?branch=main&event=push&per_page=20";
        const GATE: &str = "/repos/o/r/check-runs/11/annotations";
        let cancellation = crate::runtime::Cancellation::new();
        let failure = |message: &str| json!({"annotation_level": "failure", "message": message});
        let messages = json!([
            failure("Process completed with exit code 1."),
            failure("publish result=cancelled")
        ]);
        let mut answers = head_answers(&[run], vec![(JOBS_1, jobs)]);
        answers.push(("GET", GATE, 200, messages));
        answers.extend(later.map(|(status, runs)| ("GET", LATER, status, runs)));
        let (service, _) = scripted(answers);
        let read = GitHubRunForge::new(&service, &cancellation)
            .default_ci("o/r", "h1", "main", None)
            .await?;
        Ok(read.expect("CI"))
    }

    fn push_run(number: u64, conclusion: &str) -> Value {
        let push = json!({"event": "push", "head_branch": "main", "pull_requests": []});
        with(run_of(number, "completed", conclusion), &push)
    }

    #[test]
    fn a_push_the_next_one_cancelled_is_superseded() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(superseded_reads());
    }

    async fn superseded_reads() {
        let step = |id: u64, name: &str, step: &str| {
            json!({"id": id, "name": name, "status": "completed", "conclusion": "failure",
                "steps": [{"name": step, "conclusion": "failure"}]})
        };
        let publish = job_of(10, "publish", "cancelled");
        let none = json!([]);
        let stopped = json!([publish, job_of(12, "build", "success")]);
        let infra = json!([publish, step(12, "build", "Set up job")]);
        let infra_only = json!([step(12, "build", "Set up job")]);
        let ended = || push_run(1, "cancelled");
        let gate = json!([publish, step(11, "gate", "Require publish to pass")]);
        let next = json!({"head_sha": "h2"});
        for (jobs, change, gone, left, why) in [
            (&stopped, next.clone(), 1, 1, "the next push"),
            (&none, next.clone(), 1, 0, "before a job started"),
            (&gate, next.clone(), 2, 0, "a gate of the cancelled job"),
            (&infra, next.clone(), 1, 1, "an infrastructure failure"),
            (&infra_only, next.clone(), 0, 1, "no cancelled job"),
            (&infra_only, json!({}), 0, 1, "a retry with no newer push"),
            (
                &stopped,
                json!({"head_sha": "h0", "run_number": 0}),
                0,
                2,
                "an older push",
            ),
            (
                &stopped,
                json!({"head_sha": "h2", "head_branch": "v1"}),
                0,
                2,
                "a tag",
            ),
            (
                &stopped,
                json!({"head_sha": "h2", "event": "schedule"}),
                0,
                2,
                "no push",
            ),
            (
                &stopped,
                json!({"head_sha": "h2", "workflow_id": 6}),
                0,
                2,
                "another workflow",
            ),
            (&stopped, json!({}), 0, 2, "the same commit"),
        ] {
            let later = listed(
                "workflow_runs",
                &json!([with(push_run(3, "success"), &change)]),
            );
            let read = cancelled_push(ended(), jobs.clone(), Some((200, later)))
                .await
                .expect("read");
            let sizes = (read.superseded.len(), read.checks.len());
            assert_eq!(sizes, (gone, left), "{why}");
            assert!(read.superseded.iter().all(|check| check.url == "run/1"));
            let superseded = change == next;
            for check in &read.checks {
                assert_eq!(read.no_rerun.contains(&check.job), superseded, "{why}");
                let failed = check.failed() && check.name == "build";
                assert_eq!(check.infra.is_some(), failed, "{why}");
            }
        }
        // A run still going may list another job: it stays open by itself.
        let going = with(
            push_run(1, ""),
            &json!({"status": "in_progress", "conclusion": null}),
        );
        for (jobs, left) in [(json!([publish]), 1), (stopped.clone(), 2)] {
            let later = listed(
                "workflow_runs",
                &json!([with(push_run(3, "success"), &next)]),
            );
            let read = cancelled_push(going.clone(), jobs, Some((200, later)))
                .await
                .expect("read");
            assert_eq!((read.superseded.len(), read.checks.len()), (1, left));
            let open = |check: &Check| check.state == CheckState::Running;
            assert!(read.checks.iter().any(open));
        }
        let code = json!([publish, job_of(12, "build", "failure")]);
        let read = cancelled_push(ended(), code, None)
            .await
            .expect("decided unasked");
        assert_eq!((read.superseded.len(), read.checks.len()), (0, 2));
        let later = |total: u64, change: &Value| json!({"total_count": total, "workflow_runs": [with(push_run(3, "success"), change)]});
        for (status, answer) in [
            (500, json!({})),
            (200, json!({})),
            (200, later(2, &json!({}))),
            (200, later(1, &json!({"run_number": null}))),
            (200, later(1, &json!({"head_sha": null}))),
        ] {
            let read = cancelled_push(ended(), stopped.clone(), Some((status, answer))).await;
            assert!(read.is_err(), "an unread lookup settles nothing");
        }
    }

    #[test]
    fn a_newer_push_is_looked_up_only_among_runs_told_apart() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(unplaced_pushes());
    }

    async fn unplaced_pushes() {
        let stopped = json!([job_of(10, "publish", "cancelled")]);
        let ended = || push_run(1, "cancelled");
        // The same old run twice, where a newer push would be the second.
        let twice = with(push_run(1, "cancelled"), &json!({}));
        let twice = listed("workflow_runs", &json!([twice, twice]));
        let read = cancelled_push(ended(), stopped.clone(), Some((200, twice))).await;
        let error = read.expect_err("a run listed twice").detail;
        assert!(error.ends_with("`workflow_runs` lists 1 twice"), "{error}");
        // A cancelled run that can't be placed among the pushes.
        for field in ["workflow_id", "run_number", "head_sha"] {
            let run = with(ended(), &json!({field: null}));
            let later = listed("workflow_runs", &json!([push_run(3, "success")]));
            let read = cancelled_push(run, stopped.clone(), Some((200, later))).await;
            let error = read.expect_err(field).detail;
            let why = format!("the cancelled run 1 has no usable `{field}`");
            assert_eq!(error, why);
        }
    }

    #[test]
    fn a_replaced_push_run_is_named_and_its_jobs_are_not_read() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(async {
                let cancellation = crate::runtime::Cancellation::new();
                let runs = [push_run(2, "success"), push_run(1, "failure")];
                let jobs = vec![(JOBS_2, json!([job_of(20, "a", "success")]))];
                let mut answers = head_answers(&runs, jobs);
                answers.push(("GET", JOBS_1, 500, json!({})));
                let (service, log) = scripted(answers);
                let read = GitHubRunForge::new(&service, &cancellation)
                    .default_ci("o/r", "h1", "main", None)
                    .await
                    .expect("read")
                    .expect("CI");
                assert_eq!(read.replaced, BTreeSet::from(["1".to_owned()]));
                let run = ("20".to_owned(), "2".to_owned());
                assert_eq!(read.runs, BTreeMap::from([run]));
                let sent = log.lock().expect("log").clone();
                assert!(
                    !sent.iter().any(|line| line.contains("runs/1/")),
                    "{sent:?}"
                );
                let jobs: Vec<&str> = read.checks.iter().map(|check| check.job.as_str()).collect();
                assert_eq!(jobs, ["20"]);
            });
    }

    /// A page of `count` green jobs from id `first` on, of `total`.
    fn job_page(first: u64, count: u64, total: u64) -> Value {
        let jobs: Vec<Value> = (first..first + count)
            .map(|id| job_of(id, &format!("job {id}"), "success"))
            .collect();
        json!({"total_count": total, "jobs": jobs})
    }

    /// The gate of a head with one green run, a push, whose jobs and commit
    /// statuses `lists` answers in turn, and the requests sent; then what the
    /// default branch reads of the same.
    async fn gate_with(
        lists: &[(&'static str, u16, Value)],
    ) -> (Result<Gate, Failure>, usize, Result<Vec<Check>, Failure>) {
        let cancellation = crate::runtime::Cancellation::new();
        let world = || {
            let mut answers = head_answers(&[push_run(1, "success")], vec![]);
            answers.retain(|(_, path, _, _)| lists.iter().all(|(listed, _, _)| listed != path));
            answers.extend(
                lists
                    .iter()
                    .map(|(path, status, page)| ("GET", *path, *status, page.clone())),
            );
            scripted(answers)
        };
        let (service, log) = world();
        let gate = GitHubRunForge::new(&service, &cancellation)
            .gating_ci("o/r#5", "h1")
            .await;
        let (service, _) = world();
        let default = GitHubRunForge::new(&service, &cancellation)
            .default_branch_checks("o/r", "h1")
            .await
            .map(|read| read.checks);
        let sent = log.lock().expect("log").len();
        (gate, sent, default)
    }

    /// Neither gate reads anything from `lists`, for the reason `why`.
    async fn unread(lists: &[(&'static str, u16, Value)], why: &str) {
        let (gate, _, default) = gate_with(lists).await;
        for error in [gate.expect_err(why), default.expect_err(why)] {
            assert_eq!(error.kind, FailureKind::Other);
            assert!(error.detail.contains(why), "{why}: {}", error.detail);
        }
    }

    #[test]
    fn a_ci_list_not_known_to_be_whole_is_a_failed_read() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(unwhole_lists());
    }

    async fn unwhole_lists() {
        // A failure past the bound, after 1000 green jobs.
        let mut past: Vec<Value> = (0..10)
            .map(|page| job_page(page * 100 + 1, 100, 1001))
            .collect();
        past.push(job_page(1001, 1, 1001));
        past[10]["jobs"][0]["conclusion"] = json!("failure");
        for (pages, why) in [
            (
                past,
                "1001 `jobs` are over the limit of 1000 (10 pages of 100)",
            ),
            (
                vec![job_page(1, 100, 150), json!({})],
                "page=2: the answer holds no `jobs` list",
            ),
            (
                vec![job_page(1, 100, 150), json!("no object")],
                "the answer holds no `jobs` list",
            ),
            (
                vec![job_page(1, 100, 250), job_page(1, 100, 250)],
                "`jobs` lists 1 twice",
            ),
            (vec![job_page(1, 60, 70)], "`jobs` ended at 60 of 70"),
            (
                vec![job_page(1, 100, 200), job_page(101, 0, 200)],
                "`jobs` ended at 100 of 200",
            ),
            (
                vec![job_page(1, 100, 150), job_page(101, 50, 151)],
                "the total of `jobs` changed from 150 to 151 between two pages",
            ),
            (vec![job_page(1, 2, 1)], "`jobs` ended at 2 of 1"),
            (
                vec![json!({"jobs": []})],
                "the answer gives no total of `jobs`",
            ),
        ] {
            let lists: Vec<_> = pages.into_iter().map(|page| (JOBS_1, 200, page)).collect();
            unread(&lists, why).await;
        }
        unread(&[(JOBS_1, 502, json!({}))], "returned 502").await;
    }

    #[test]
    fn an_entry_that_cannot_be_judged_is_a_failed_read() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(unusable_entries());
    }

    async fn unusable_entries() {
        const RUNS: &str = "/repos/o/r/actions/runs";
        const STATUS: &str = "/repos/o/r/commits/h1/status";
        let jobs = || (JOBS_1, 200, job_page(1, 1, 1));
        let run = |change: &Value| {
            let runs = json!([with(push_run(1, "success"), change)]);
            (RUNS, 200, listed("workflow_runs", &runs))
        };
        let status = json!({"id": 3, "state": "success", "context": "ci"});
        for (path, key, entry, change, field) in [
            (
                JOBS_1,
                "jobs",
                job_of(1, "a", "success"),
                json!({"id": null}),
                "id",
            ),
            (
                JOBS_1,
                "jobs",
                job_of(1, "a", "success"),
                json!({"name": null}),
                "name",
            ),
            (
                JOBS_1,
                "jobs",
                job_of(1, "a", "success"),
                json!({"status": 1}),
                "status",
            ),
            (JOBS_1, "jobs", job_of(1, "a", ""), json!({}), "conclusion"),
            (
                RUNS,
                "workflow_runs",
                push_run(1, "success"),
                json!({"id": "1"}),
                "id",
            ),
            (
                RUNS,
                "workflow_runs",
                push_run(1, ""),
                json!({}),
                "conclusion",
            ),
            (
                STATUS,
                "statuses",
                status.clone(),
                json!({"context": ""}),
                "context",
            ),
            (STATUS, "statuses", status, json!({"state": null}), "state"),
        ] {
            let page = listed(key, &json!([with(entry, &change)]));
            let mut lists = vec![(path, 200, page)];
            if path != JOBS_1 {
                lists.push(jobs());
            }
            let why = format!("an entry of `{key}` has no usable `{field}`");
            unread(&lists, &why).await;
        }
        for (path, key) in [(RUNS, "workflow_runs"), (STATUS, "statuses")] {
            let lists = [(path, 200, json!({"total_count": 0})), jobs()];
            unread(&lists, &format!("the answer holds no `{key}` list")).await;
        }
        // Only the default branch's CI leaves runs out by their event and ref.
        for change in [json!({"event": null}), json!({"head_branch": null})] {
            let (gate, _, default) = gate_with(&[run(&change), jobs()]).await;
            assert!(gate.is_ok());
            assert!(default.is_err());
        }
        let (gate, _, default) = gate_with(&[("/repos/o/r", 200, json!({})), jobs()]).await;
        assert!(gate.is_ok());
        let error = default.expect_err("no default branch").detail;
        assert_eq!(error, "/repos/o/r names no default branch");
    }

    #[test]
    fn a_state_larch_does_not_know_is_a_failed_read() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(unknown_states());
    }

    async fn unknown_states() {
        const RUNS: &str = "/repos/o/r/actions/runs";
        const STATUS: &str = "/repos/o/r/commits/h1/status";
        let jobs = || (JOBS_1, 200, job_page(1, 1, 1));
        let run = |change: &Value| {
            let runs = json!([with(push_run(1, "success"), change)]);
            (RUNS, 200, listed("workflow_runs", &runs))
        };
        for (field, word) in [("status", "done"), ("conclusion", "succeeded")] {
            let change = json!({field: word});
            let why = |key: &str| format!("an entry of `{key}` has no usable `{field}`");
            let job = listed("jobs", &json!([with(job_of(1, "a", "success"), &change)]));
            unread(&[(JOBS_1, 200, job)], &why("jobs")).await;
            unread(&[run(&change), jobs()], &why("workflow_runs")).await;
        }
        let status = json!([{"id": 3, "state": "passed", "context": "ci"}]);
        let lists = [(STATUS, 200, listed("statuses", &status)), jobs()];
        unread(&lists, "an entry of `statuses` has no usable `state`").await;
        // A conclusion only a run has.
        let failed = [run(&json!({"conclusion": "startup_failure"})), jobs()];
        let (gate, _, _) = gate_with(&failed).await;
        let Ok(Gate::Ours { checks, .. }) = gate else {
            panic!("a run that did not start is judged: {gate:?}");
        };
        assert!(checks.iter().any(Check::failed));
    }

    #[test]
    fn a_whole_ci_list_is_judged_to_its_last_page() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(whole_lists());
    }

    async fn whole_lists() {
        let mut last = job_page(201, 5, 205);
        last["jobs"][4]["conclusion"] = json!("failure");
        let pages = [
            (JOBS_1, 200, job_page(1, 100, 205)),
            (JOBS_1, 200, job_page(101, 100, 205)),
            (JOBS_1, 200, last),
        ];
        let failed = |checks: &[Check]| -> Vec<String> {
            let failed = checks.iter().filter(|check| check.failed());
            failed.map(|check| check.job.clone()).collect()
        };
        let (gate, _, default) = gate_with(&pages).await;
        let Ok(Gate::Ours { checks, .. }) = gate else {
            panic!("a whole list gates the head: {gate:?}");
        };
        assert_eq!((checks.len(), failed(&checks)), (205, vec!["205".into()]));
        assert_eq!(failed(&default.expect("whole")), ["205"]);

        // The total shows a full last page whole, at the limit too.
        let full: Vec<_> = (0..10)
            .map(|page| (JOBS_1, 200, job_page(page * 100 + 1, 100, 1000)))
            .collect();
        let (gate, sent, _) = gate_with(&full).await;
        let Ok(Gate::Ours { checks, .. }) = gate else {
            panic!("1000 of 1000 is whole: {gate:?}");
        };
        assert_eq!(checks.len(), 1000);
        // The PR, three reads of the required checks (the protection refused,
        // then the branch, then its rules), the check runs, the workflow
        // runs, ten pages, and the statuses.
        assert_eq!(sent, 17);
    }

    #[test]
    fn a_gate_that_failed_with_an_infrastructure_failure_is_infrastructure() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(gate_reads());
    }

    /// The checks of h1, whose failed gate job 8 has the annotation `pages`:
    /// the jobs of zhupanov/larch's Actions run 51502866640.
    async fn gate_checks(pages: Vec<(&'static str, u16, Value)>) -> Result<Vec<Check>, Failure> {
        let cancellation = crate::runtime::Cancellation::new();
        let runs = json!({"total_count": 1, "workflow_runs": [
            {"id": 1, "name": "CI", "status": "completed", "conclusion": "failure"}]});
        let jobs = json!({"total_count": 2, "jobs": [
            {"id": 7, "name": "rust-deny", "status": "completed", "conclusion": "failure", "steps": [
                {"name": "Set up job", "conclusion": "success"},
                {"name": "Build EmbarkStudios/cargo-deny-action@bb119f7", "conclusion": "failure"}
            ]},
            {"id": 8, "name": "rust-gate", "status": "completed", "conclusion": "failure", "steps": [
                {"name": "Set up job", "conclusion": "success"},
                {"name": "Require every Rust lane to pass", "conclusion": "failure"},
                {"name": "Complete job", "conclusion": "success"}
            ]}
        ]});
        let mut answers = vec![
            ("GET", "/repos/o/r", 200, json!({"default_branch": "main"})),
            ("GET", "/repos/o/r/actions/runs", 200, runs),
            ("GET", "/repos/o/r/actions/runs/1/jobs", 200, jobs),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                listed("check_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/status",
                200,
                listed("statuses", &json!([])),
            ),
        ];
        answers.extend(
            pages
                .into_iter()
                .map(|(path, status, body)| ("GET", path, status, body)),
        );
        let (service, _) = scripted(answers);
        GitHubRunForge::new(&service, &cancellation)
            .all_checks("o/r", "h1")
            .await
    }

    #[test]
    fn a_checkout_stopped_by_the_jobs_time_limit_is_retried() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(time_limited_reads());
    }

    /// The checks of h1, whose cancelled job 10, `job`, has the annotations
    /// `notes` and is named by the gate job 11.
    async fn checks_behind_a_gate(job: &Value, notes: &Value) -> Vec<Check> {
        const NOTES: &str = "/repos/o/r/check-runs/10/annotations";
        const GATE: &str = "/repos/o/r/check-runs/11/annotations";
        let cancellation = crate::runtime::Cancellation::new();
        let failure = |message: &str| json!({"annotation_level": "failure", "message": message});
        let gate = with(
            job_of(11, "gate", "failure"),
            &json!({"steps": [{"name": "Require gitleaks to pass", "conclusion": "failure"}]}),
        );
        let named = json!([
            failure("Process completed with exit code 1."),
            failure("gitleaks result=cancelled")
        ]);
        let mut answers = head_answers(
            &[run_of(1, "completed", "cancelled")],
            vec![(JOBS_1, json!([job, gate]))],
        );
        answers.push(("GET", NOTES, 200, notes.clone()));
        answers.push(("GET", GATE, 200, named));
        let (service, _) = scripted(answers);
        GitHubRunForge::new(&service, &cancellation)
            .all_checks("o/r", "h1")
            .await
            .expect("checks")
    }

    /// The steps and annotations of zhupanov/larch's Actions job 159961998118.
    async fn time_limited_reads() {
        let failure = |message: &str| json!({"annotation_level": "failure", "message": message});
        let limit = failure("The job has exceeded the maximum execution time of 15m0s");
        let stopped = failure("The operation was canceled.");
        let lost = failure("The runner has received a shutdown signal.");
        let steps = |names: &[(&str, &str)]| -> Value {
            names
                .iter()
                .map(|(name, conclusion)| json!({"name": name, "conclusion": conclusion}))
                .collect()
        };
        let checkout = [
            ("Set up job", "success"),
            ("Start gitleaks checkout timing", "success"),
            ("Checkout gitleaks source", "cancelled"),
            ("Run ./.github/actions/main-cache-keys", "skipped"),
            ("Scan working tree", "skipped"),
            ("Record gitleaks phase timing metadata", "success"),
            ("Post Checkout gitleaks source", "success"),
            ("Complete job", "success"),
        ];
        let changed = |at: usize, step: (&'static str, &'static str)| {
            let mut changed = checkout;
            changed[at] = step;
            steps(&changed)
        };
        let hung = steps(&[
            ("Set up job", "success"),
            ("Checkout gitleaks source", "success"),
            ("Run tests", "cancelled"),
        ]);
        let hung_first = steps(&[
            ("Set up job", "success"),
            ("Build release", "cancelled"),
            ("Checkout gitleaks source", "cancelled"),
        ]);
        let cleanup_failed = steps(&[
            ("Set up job", "success"),
            ("Run actions/checkout@v4", "success"),
            ("Run tests", "cancelled"),
            ("Post Run actions/checkout@v4", "failure"),
        ]);
        let ended = json!([limit, stopped]);
        for (steps, notes, infra, why) in [
            (steps(&checkout), &ended, true, "the time limit"),
            (
                changed(5, ("Record gitleaks phase timing metadata", "failure")),
                &ended,
                true,
                "a cleanup step that failed for want of the checkout",
            ),
            (
                steps(&checkout),
                &json!([stopped]),
                false,
                "cancelled by a person or a newer run",
            ),
            (
                steps(&checkout),
                &json!([stopped, lost]),
                false,
                "no time limit, whatever else is said",
            ),
            (
                changed(1, ("Build release", "success")),
                &ended,
                false,
                "a step of its own ran before",
            ),
            (
                changed(1, ("Build checkout service", "success")),
                &ended,
                false,
                "a build named for a checkout ran before",
            ),
            (
                changed(6, ("Post Checkout gitleaks source", "failure")),
                &json!([stopped]),
                false,
                "a person's cancellation, then a failed cleanup",
            ),
            (
                cleanup_failed,
                &ended,
                false,
                "the limit reached in a test step, then a failed cleanup",
            ),
            (hung, &ended, false, "the limit reached in a test step"),
            (hung_first, &ended, false, "the limit reached in a build"),
        ] {
            assert_time_limited(steps, notes, infra, why).await;
        }
    }

    /// Reads a cancelled job of these steps, and the gate behind it, on a PR and
    /// on the default branch.
    async fn assert_time_limited(steps: Value, notes: &Value, infra: bool, why: &str) {
        use larch_core::implement_epic::ci::{CiVerdict, Decision, decide};
        let job = with(
            job_of(10, "gitleaks", "cancelled"),
            &json!({"steps": steps}),
        );
        let read = checks_behind_a_gate(&job, notes).await;
        let reasons: Vec<Option<&str>> = read.iter().map(|check| check.infra.as_deref()).collect();
        let decision = decide(&read, &BTreeMap::new(), 100, false);
        if infra {
            assert_eq!(
                reasons,
                [Some("source-fetch"), Some("needs-failed")],
                "{why}"
            );
            assert_eq!(decision, Decision::Retry(vec![read[0].clone()]), "{why}");
        } else {
            assert_eq!(reasons, [None, None], "{why}");
            assert_eq!(decision, Decision::Final(CiVerdict::Red), "{why}");
        }
        let messages: Vec<String> = notes
            .as_array()
            .expect("a list")
            .iter()
            .map(|note| text(note, "message"))
            .collect();
        let default = default_job_check("ci", &job, &messages);
        assert_eq!(default.infra.is_some(), infra, "{why}");
    }

    #[test]
    fn a_malformed_annotation_is_a_failed_read() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(malformed_annotations());
    }

    async fn malformed_annotations() {
        const ROUTE: &str = "/repos/o/r/check-runs/8/annotations";
        const FIRST: &str = "/repos/o/r/check-runs/8/annotations?per_page=100&page=1";
        const SECOND: &str = "/repos/o/r/check-runs/8/annotations?per_page=100&page=2";
        let need = json!({"annotation_level": "failure", "message": "rust-deny result=failure"});
        let exit = with(
            need.clone(),
            &json!({"message": "Process completed with exit code 1."}),
        );
        let mut full = vec![need; 99];
        full.push(exit);
        for (entry, field) in [
            (json!({}), "annotation_level"),
            (json!({"message": "own"}), "annotation_level"),
            (
                json!({"annotation_level": "fatal", "message": "own"}),
                "annotation_level",
            ),
            (json!({"annotation_level": "failure"}), "message"),
            (
                json!({"annotation_level": "failure", "message": null}),
                "message",
            ),
        ] {
            let pages = vec![
                (FIRST, 200, json!(full)),
                (SECOND, 200, json!([entry.clone()])),
            ];
            let error = gate_checks(pages).await.expect_err("malformed").detail;
            let why = format!("{ROUTE}: an annotation has no usable `{field}`");
            assert_eq!(error, why, "{entry}");
        }
    }

    /// The annotations of zhupanov/larch's Actions run 51502866640.
    async fn gate_reads() {
        const GATE: &str = "/repos/o/r/check-runs/8/annotations";
        const FIRST: &str = "/repos/o/r/check-runs/8/annotations?per_page=100&page=1";
        const SECOND: &str = "/repos/o/r/check-runs/8/annotations?per_page=100&page=2";
        const UNREAD: Option<&str> = Some("unread");
        let failure = |message: &str| json!({"annotation_level": "failure", "message": message});
        let exit = failure("Process completed with exit code 1.");
        let need = failure("rust-deny result=failure");
        let own = failure("coverage is under 88%");
        let warning = json!({"annotation_level": "warning", "message": "slow runner"});
        let unmatched = failure("tests result=failure");
        let runner = failure("The self-hosted runner lost communication with the server.");
        let mut full = vec![need.clone(); 99];
        full.push(exit.clone());
        for (pages, infra, why) in [
            (
                vec![(GATE, 200, json!([exit, need, warning]))],
                Some("needs-failed"),
                "only the failed need",
            ),
            (
                vec![(GATE, 200, json!([exit, unmatched]))],
                None,
                "a job that did not fail in the run",
            ),
            (vec![(GATE, 200, json!([need]))], None, "no exit code"),
            (
                vec![(GATE, 200, json!([exit, need, own]))],
                None,
                "a reason of its own",
            ),
            (
                vec![(FIRST, 200, json!(full)), (SECOND, 200, json!([own]))],
                None,
                "a reason of its own on a later page",
            ),
            (
                vec![(FIRST, 200, json!(full)), (SECOND, 200, json!([runner]))],
                Some("runner-lost"),
                "a runner message on a later page",
            ),
            (vec![(GATE, 403, json!({}))], None, "a refused read"),
            (vec![(GATE, 404, json!({}))], None, "no annotations kept"),
            (
                vec![(FIRST, 200, json!(full)), (SECOND, 500, json!({}))],
                UNREAD,
                "a page that cannot be read",
            ),
            (
                vec![(FIRST, 200, json!(full)), (SECOND, 200, json!({}))],
                UNREAD,
                "a page that is no list",
            ),
            (
                vec![(GATE, 200, json!([exit, need, failure("")]))],
                None,
                "an empty message is a reason of its own",
            ),
        ] {
            let checks = gate_checks(pages).await;
            if infra == UNREAD {
                assert!(checks.is_err(), "{why}");
                continue;
            }
            let checks = checks.expect("checks");
            assert_eq!(checks[0].infra.as_deref(), Some("action-image"), "{why}");
            assert_eq!(checks[1].infra.as_deref(), infra, "{why}");
        }
    }

    #[test]
    fn the_gating_ci_is_the_heads_checks_and_no_start_is_sent() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(gating_reads());
    }

    async fn gating_reads() {
        use larch_core::implement_epic::forge::{Gate, StartResult};
        let cancellation = crate::runtime::Cancellation::new();
        let repo = json!({"default_branch": "main"});
        let runs = listed("workflow_runs", &json!([]));
        let status = json!({"total_count": 1, "statuses": [{"id": 3, "state": "success", "context": "ci",
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:40Z",
            "target_url": "https://ci/3"}]});
        let (service, log) = scripted(vec![
            ("GET", "/repos/o/r", 200, repo.clone()),
            ("GET", "/repos/o/r/actions/runs", 200, runs.clone()),
            (
                "GET",
                "/repos/o/r/commits/h1/status",
                200,
                listed("statuses", &json!([])),
            ),
            ("GET", "/repos/o/r", 200, repo),
            ("GET", "/repos/o/r/actions/runs", 200, runs),
            ("GET", "/repos/o/r/commits/h1/status", 200, status),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                json!({"total_count": 0, "check_runs": []}),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                json!({"total_count": 0, "check_runs": []}),
            ),
            (
                "GET",
                "/repos/o/r/pulls/5",
                200,
                json!({"base": {"ref": "main"}}),
            ),
            (
                "GET",
                "/repos/o/r/pulls/5",
                200,
                json!({"base": {"ref": "main"}}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert_eq!(
            forge.gating_ci("o/r#5", "h1").await.expect("no checks"),
            Gate::Absent(Unshown {
                unread: Some("what checks main requires can't be read".to_owned()),
                refused: Some("the whole protection of main can't be read".to_owned()),
            })
        );
        let Gate::Ours {
            checks,
            url,
            seconds,
            project,
            notes,
            unshown: _,
        } = forge.gating_ci("o/r#5", "h1").await.expect("a status")
        else {
            panic!("a status on the head gates it");
        };
        assert_eq!((checks.len(), url, seconds), (1, None, Some(40)));
        assert_eq!(project, None);
        assert_eq!(notes, [""; 0]);
        let before = log.lock().expect("log").len();
        assert_eq!(
            forge.start_ci("o/r#5").await.expect("typed refusal"),
            StartResult::Unsupported
        );
        assert!(forge.ci_configured("o/r", "h1").await.expect("configured"));
        assert_eq!(forge.ci_pipelines("o/r#5").await.expect("none"), []);
        assert_eq!(log.lock().expect("log").len(), before, "nothing is sent");
    }

    #[test]
    fn an_update_refused_for_its_head_reads_the_branchs_own_ref() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(refused_updates());
    }

    async fn refused_updates() {
        let update = "/repos/o/r/pulls/5/update-branch";
        let reference = "/repos/fork/r/git/ref/heads/fix/%239747";
        let refused = || {
            let message = "expected head sha didn\u{2019}t match current head ref.";
            ("PUT", update, 422, json!({"message": message}))
        };
        // The PR's record still shows the old head; its branch is the fork's.
        let pull = || {
            let head = json!({"sha": "old", "ref": "fix/#9747", "repo": {"full_name": "fork/r"}});
            ("GET", "/repos/o/r/pulls/5", 200, json!({"head": head}))
        };
        let at = |sha: &str| ("GET", reference, 200, json!({"object": {"sha": sha}}));
        let cancellation = crate::runtime::Cancellation::new();
        let (service, _) = scripted(vec![
            refused(),
            pull(),
            at("new"),
            refused(),
            pull(),
            at("old"),
            refused(),
            pull(),
            ("GET", reference, 410, json!({"message": "Gone"})),
            (
                "PUT",
                update,
                422,
                json!({"message": "merge conflict between base and head"}),
            ),
            ("PUT", update, 422, json!({"message": "Validation Failed"})),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let send = || forge.update_branch("o/r#5", "old", false);
        assert_eq!(
            send().await.expect("moved"),
            UpdateResult::HeadMoved("new".to_owned())
        );
        for why in ["where its branch is", "can't be read"] {
            let answer = send().await.expect(why);
            assert!(
                matches!(&answer, UpdateResult::Refused(text) if text.contains(why)),
                "{answer:?}"
            );
        }
        assert_eq!(send().await.expect("conflict"), UpdateResult::Conflict);
        assert_eq!(
            send().await.expect_err("another 422").kind,
            FailureKind::Rejected
        );
    }

    #[test]
    fn a_branch_is_read_and_deleted_at_its_encoded_name() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(encoded_branches());
    }

    async fn encoded_branches() {
        let cancellation = crate::runtime::Cancellation::new();
        // Git allows no `?` in a ref, but the URL must not depend on that.
        for (name, read) in [
            ("a#b", "/repos/o/r/branches/a%23b"),
            ("a%41", "/repos/o/r/branches/a%2541"),
            ("a?b", "/repos/o/r/branches/a%3Fb"),
            ("a/b", "/repos/o/r/branches/a/b"),
        ] {
            let (service, log) = scripted(vec![
                (
                    "GET",
                    read,
                    200,
                    json!({"protected": true, "commit": {"sha": "abc"}}),
                ),
                ("GET", "/repos/o/r", 200, json!({"default_branch": name})),
                ("GET", "/repos/o/r", 200, json!({"node_id": "R_1"})),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"updateRefs": {"clientMutationId": null}}}),
                ),
                ("GET", "/repos/o/r", 200, json!({"node_id": "R_1"})),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"updateRefs": null}, "errors": [{"message": "moved"}]}),
                ),
                // Without the update's result nothing is confirmed.
                ("GET", "/repos/o/r", 200, json!({"node_id": "R_1"})),
                ("POST", "/graphql", 200, Value::Null),
                ("GET", "/repos/o/r", 200, json!({"node_id": "R_1"})),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"updateRefs": null}}),
                ),
            ]);
            let forge = GitHubRunForge::new(&service, &cancellation);
            let branch = forge.branch("o/r", name).await.expect(name).expect(name);
            assert!(branch.protected && branch.default, "{name}");
            assert_eq!(branch.head, "abc");
            forge.delete_branch("o/r", name, "abc").await.expect(name);
            let moved = forge.delete_branch("o/r", name, "abc").await;
            assert_eq!(moved.expect_err(name).kind, FailureKind::Rejected);
            for _ in 0..2 {
                let unconfirmed = forge.delete_branch("o/r", name, "abc").await;
                assert_eq!(unconfirmed.expect_err(name).kind, FailureKind::Other);
            }
            let log = log.lock().expect("log").clone();
            assert!(log[0].starts_with(&format!("GET {read} ")), "{log:?}");
            // The deletion names the tip the ref must still have.
            let sent = log[3].strip_prefix("POST /graphql ").expect("graphql");
            let sent: Value = serde_json::from_str(sent).expect("json");
            assert_eq!(
                sent["variables"]["i"],
                json!({"repositoryId": "R_1", "refUpdates": [{
                    "name": format!("refs/heads/{name}"), "beforeOid": "abc", "afterOid": "000"}]})
            );
        }
    }

    #[test]
    fn a_branch_read_that_leaves_out_a_fact_fails() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(async {
                let cancellation = crate::runtime::Cancellation::new();
                let commit = json!({"sha": "abc"});
                for (branch, repository) in [
                    (json!({"commit": commit}), json!({"default_branch": "main"})),
                    (
                        json!({"commit": commit, "protected": null}),
                        json!({"default_branch": "main"}),
                    ),
                    (json!({"commit": commit, "protected": false}), json!({})),
                    (
                        json!({"commit": commit, "protected": false}),
                        json!({"default_branch": ""}),
                    ),
                ] {
                    let (service, _) = scripted(vec![
                        ("GET", "/repos/o/r/branches/b", 200, branch),
                        ("GET", "/repos/o/r", 200, repository),
                    ]);
                    let forge = GitHubRunForge::new(&service, &cancellation);
                    let why = forge.branch("o/r", "b").await.expect_err("untold");
                    assert!(why.detail.contains("does not say"), "{}", why.detail);
                }
            });
    }

    #[test]
    fn every_open_pr_that_needs_a_branch_is_listed_or_the_read_fails() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(open_change_reads());
    }

    async fn open_change_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let onto = |page: u32, body: Value| {
            let route: &'static str = match page {
                1 => "/repos/o/r/pulls?state=open&base=a%2Fb&per_page=100&page=1",
                _ => "/repos/o/r/pulls?state=open&base=a%2Fb&per_page=100&page=2",
            };
            ("GET", route, 200, body)
        };
        let from = |reference: Value| {
            let body = json!({"data": {"repository": {"ref": reference}}});
            ("POST", "/graphql", 200, body)
        };
        let listed = |nodes: Value, page: Value| {
            from(json!({"associatedPullRequests": {"nodes": nodes, "pageInfo": page}}))
        };
        let pull = |number: u64, target: &str| json!({"number": number, "repository": {"nameWithOwner": target}});
        let first: Vec<Value> = (1..=100).map(|number| json!({"number": number})).collect();
        let (service, log) = scripted(vec![
            onto(1, json!(first)),
            onto(2, json!([{"number": 101}])),
            listed(
                json!([pull(5, "o/r")]),
                json!({"hasNextPage": true, "endCursor": "next"}),
            ),
            listed(json!([pull(6, "up/r")]), json!({"hasNextPage": false})),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let open = forge.open_changes("o/r", "a/b").await.expect("open");
        assert_eq!((open.onto.len(), open.onto[100].as_str()), (101, "o/r#101"));
        assert_eq!(open.from, ["o/r#5", "up/r#6"], "a fork's PR upstream too");
        assert_eq!(open.exists, Some(true));
        let sent = log.lock().expect("log").clone();
        assert!(sent[2].contains("refs/heads/a/b"), "{sent:?}");
        assert!(sent[3].contains(r#""c":"next""#), "{sent:?}");

        let missing = scripted(vec![onto(1, json!([])), from(Value::Null)]).0;
        let forge = GitHubRunForge::new(&missing, &cancellation);
        let open = forge.open_changes("o/r", "a/b").await.expect("missing");
        let none = OpenChanges {
            exists: Some(false),
            ..OpenChanges::default()
        };
        assert_eq!(open, none);

        let whole = json!({"hasNextPage": false});
        for answers in [
            vec![onto(1, json!({"message": "no list"}))],
            vec![onto(1, json!([{"title": "no number"}]))],
            vec![
                onto(1, json!([])),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"repository": null}}),
                ),
            ],
            vec![onto(1, json!([])), listed(json!([{"number": 5}]), whole)],
            vec![onto(1, json!([])), listed(json!([]), Value::Null)],
            vec![
                onto(1, json!([])),
                listed(json!([]), json!({"hasNextPage": true, "endCursor": null})),
            ],
            // The branch goes missing between two pages.
            vec![
                onto(1, json!([])),
                listed(json!([]), json!({"hasNextPage": true, "endCursor": "next"})),
                from(Value::Null),
            ],
        ] {
            let (service, _) = scripted(answers);
            let forge = GitHubRunForge::new(&service, &cancellation);
            forge
                .open_changes("o/r", "a/b")
                .await
                .expect_err("not whole");
        }
    }

    /// #9786: every PR from a branch is read, and none that targets it is asked
    /// for: the scripted service answers no other request.
    #[test]
    fn the_prs_from_a_branch_are_read_without_those_onto_it() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(async {
                let cancellation = crate::runtime::Cancellation::new();
                let from = |page: u32, body: Value| {
                    let route: &'static str = match page {
                        1 => "/repos/o/r/pulls?state=open&head=o:a%2Fb&per_page=100&page=1",
                        _ => "/repos/o/r/pulls?state=open&head=o:a%2Fb&per_page=100&page=2",
                    };
                    ("GET", route, 200, body)
                };
                let first: Vec<Value> = (1..=100).map(|number| json!({"number": number})).collect();
                let (service, log) = scripted(vec![
                    from(1, json!(first)),
                    from(2, json!([{"number": 101}])),
                ]);
                let forge = GitHubRunForge::new(&service, &cancellation);
                let read = forge.changes_from("o/r", "a/b").await.expect("read");
                assert_eq!((read.len(), read[100].as_str()), (101, "o/r#101"));
                let sent = log.lock().expect("log").clone();
                assert_eq!(sent.len(), 2, "{sent:?}");
                assert!(sent.iter().all(|sent| !sent.contains("base=")), "{sent:?}");

                for body in [json!({"message": "no list"}), json!([{"title": "x"}])] {
                    let (service, _) = scripted(vec![from(1, body)]);
                    let forge = GitHubRunForge::new(&service, &cancellation);
                    let read = forge.changes_from("o/r", "a/b").await;
                    read.expect_err("not whole");
                }
            });
    }

    /// A valid ref with characters a URL path or query would misread.
    const ODD_REF: &str = "fix/#9755%41+&";

    #[test]
    fn a_ref_name_is_encoded_in_the_pr_search_and_compares() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(encoded_compares());
    }

    async fn encoded_compares() {
        let cancellation = crate::runtime::Cancellation::new();
        let compared = |route: &'static str| {
            let answer = json!({"behind_by": 1, "files": [], "commits": [], "total_commits": 0,
                "merge_base_commit": {"sha": "mb"}});
            ("GET", route, 200, answer)
        };
        let head = "1111111111111111111111111111111111111111";
        let from =
            "/repos/o/r/compare/fix/%239755%2541%2B%26...1111111111111111111111111111111111111111";
        let to = "/repos/o/r/compare/main...fix/%239755%2541%2B%26";
        let (service, _) = scripted(vec![
            (
                "GET",
                "/repos/o/r/pulls?state=open&head=o:fix%2F%239755%2541%2B%26",
                200,
                json!([{"number": 5}]),
            ),
            (
                "GET",
                "/repos/o/r/pulls/5",
                200,
                json!({"state": "open", "merged": false, "head": {"sha": head, "ref": "b"},
                    "base": {"ref": ODD_REF}}),
            ),
            (
                "POST",
                "/graphql",
                200,
                json!({"data": {"repository": {"pullRequest": {"isMergeQueueEnabled": false}}}}),
            ),
            compared(from),
            compared(from),
            compared(from),
            compared(to),
            compared(from),
            compared(to),
            compared(from),
            compared(to),
            compared(from),
            compared(to),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let found = forge.find_change("o/r", ODD_REF).await.expect("found");
        assert_eq!(found.expect("a PR").reference, "o/r#5");
        assert!(forge.behind_of("o/r", ODD_REF, head).await.expect("behind"));
        for (left, right) in [(ODD_REF, head), ("main", ODD_REF)] {
            forge.diff("o/r", left, right).await.expect("diff");
            let base = forge.merge_base("o/r", left, right).await.expect("base");
            assert_eq!(base.as_deref(), Some("mb"));
            let commits = forge.commits_between("o/r", left, right).await;
            assert_eq!(commits.expect("commits"), Vec::<String>::new());
        }
    }

    #[test]
    fn a_ref_name_is_encoded_in_the_rule_run_and_tree_reads() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(encoded_reads());
    }

    async fn encoded_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, _) = scripted(vec![
            (
                "GET",
                "/repos/o/r/branches/fix/%239755%2541%2B%26/protection/required_status_checks",
                200,
                json!({"contexts": ["classic"]}),
            ),
            (
                "GET",
                "/repos/o/r/rules/branches/fix/%239755%2541%2B%26",
                200,
                json!([{"type": "required_status_checks",
                    "parameters": {"required_status_checks": [{"context": "rule"}]}}]),
            ),
            (
                "GET",
                "/repos/o/r/rules/branches/fix/%239755%2541%2B%26",
                200,
                json!([]),
            ),
            not_protected("/repos/o/r/branches/fix/%239755%2541%2B%26/protection"),
            (
                "GET",
                "/repos/o/r/actions/runs?branch=fix%2F%239755%2541%2B%26&status=success&per_page=20",
                200,
                json!({"workflow_runs": []}),
            ),
            (
                "GET",
                "/repos/o/r/git/trees/fix/%239755%2541%2B%26",
                200,
                json!({"tree": [{"path": "f", "type": "blob", "mode": "100644", "sha": "s1"}]}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let repository = repository("o/r").expect("repository");
        assert_eq!(
            forge
                .required_checks(&repository, ODD_REF)
                .await
                .expect("required")
                .checks
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["classic", "rule"]
        );
        let rulesets = forge.rulesets_of(&repository, ODD_REF).await;
        assert_eq!(rulesets.expect("rulesets"), []);
        let protection = forge.protection_of(&repository, ODD_REF, "me").await;
        assert!(protection.expect("protection").is_none());
        let durations = forge.durations("o/r", ODD_REF).await;
        assert_eq!(durations.expect("durations"), BTreeMap::new());
        let entry = forge.entry("o/r", ODD_REF, "f", &mut Trees::new()).await;
        assert_eq!(entry.expect("entry").expect("a file").1, "s1");
    }

    #[test]
    fn the_gate_s_commit_reads_use_the_documented_routes_and_refuse_partial_answers() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(commit_reads());
    }

    async fn commit_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(vec![
            (
                "GET",
                "/repos/o/r/commits/abc1234/pulls?per_page=100&page=1",
                200,
                json!([{"number": 5, "base": {"repo": {"full_name": "o/r"}}}, {"number": 6}]),
            ),
            (
                "GET",
                "/repos/o/r/commits/bad/pulls",
                200,
                json!([{"title": "no number"}]),
            ),
            (
                "GET",
                "/repos/o/r/commits/obj/pulls",
                200,
                json!({"number": 5}),
            ),
            (
                "GET",
                "/repos/o/r/commits/abc1234",
                200,
                json!({"sha": "abc1234ff", "parents": [{"sha": "p1"}, {"sha": "p2"}]}),
            ),
            (
                "GET",
                "/repos/o/r/commits/root",
                200,
                json!({"sha": "root00", "parents": []}),
            ),
            (
                "GET",
                "/repos/o/r/commits/bare",
                200,
                json!({"sha": "bare00"}),
            ),
            (
                "GET",
                "/repos/o/r/commits/null",
                200,
                json!({"sha": "null00", "parents": null}),
            ),
            (
                "GET",
                "/repos/o/r/commits/text",
                200,
                json!({"sha": "text00", "parents": "p1"}),
            ),
            ("GET", "/repos/o/r/commits/list", 200, json!([{"sha": "x"}])),
            (
                "GET",
                "/repos/o/r/commits/none",
                200,
                json!({"parents": []}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        assert_eq!(
            forge.commit_changes("o/r", "abc1234").await.expect("pulls"),
            ["o/r#5", "o/r#6"]
        );
        assert!(
            forge.commit_changes("o/r", "bad").await.is_err(),
            "an entry with no number"
        );
        assert!(forge.commit_changes("o/r", "obj").await.is_err(), "no list");
        assert_eq!(
            forge.commit("o/r", "abc1234").await.expect("commit"),
            Commit {
                id: "abc1234ff".to_owned(),
                parents: vec!["p1".to_owned(), "p2".to_owned()],
            }
        );
        assert_eq!(
            forge.commit("o/r", "root").await.expect("root").parents,
            Vec::<String>::new()
        );
        for sha in ["bare", "null", "text"] {
            let read = forge.commit("o/r", sha).await;
            assert!(read.is_err(), "{sha}: no list of parents");
        }
        assert!(forge.commit("o/r", "list").await.is_err(), "not one object");
        assert!(forge.commit("o/r", "none").await.is_err(), "no id");
        assert_eq!(
            forge.commit("o/r", "gone").await.expect_err("missing").kind,
            FailureKind::NotFound
        );
        let sent = log.lock().expect("log").clone();
        assert!(
            sent.iter().all(|line| line.starts_with("GET ")),
            "reads alone: {sent:?}"
        );
    }

    #[test]
    fn the_gate_s_commit_comparison_reads_every_page_and_refuses_partial_answers() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(compare_reads());
    }

    async fn compare_reads() {
        let cancellation = crate::runtime::Cancellation::new();
        let first: Vec<Value> = (0..100)
            .map(|index| json!({"sha": format!("c{index}")}))
            .collect();
        let (service, _) = scripted(vec![
            (
                "GET",
                "/repos/o/r/compare/main...h1?per_page=100&page=1",
                200,
                json!({"total_commits": 101, "commits": first}),
            ),
            (
                "GET",
                "/repos/o/r/compare/main...h1?per_page=100&page=2",
                200,
                json!({"total_commits": 101, "commits": [{"sha": "c100"}]}),
            ),
            (
                "GET",
                "/repos/o/r/compare/main...bare",
                200,
                json!({"files": []}),
            ),
            (
                "GET",
                "/repos/o/r/compare/main...noid",
                200,
                json!({"commits": [{"sha": ""}]}),
            ),
            ("GET", "/repos/o/r/compare/main...list", 200, json!([])),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let between = forge
            .commits_between("o/r", "main", "h1")
            .await
            .expect("paged");
        assert_eq!(between.len(), 101);
        assert_eq!(between.last().map(String::as_str), Some("c100"));
        assert!(
            forge.commits_between("o/r", "main", "bare").await.is_err(),
            "no commits list"
        );
        assert!(
            forge.commits_between("o/r", "main", "noid").await.is_err(),
            "an entry with no id"
        );
        assert!(
            forge.commits_between("o/r", "main", "list").await.is_err(),
            "not one object"
        );
    }

    const APPROVAL_HEAD: &str = "1111111111111111111111111111111111111111";

    /// The compare of `base` with [`APPROVAL_HEAD`].
    fn approval_compare(base: &str) -> &'static str {
        if base == "feat" {
            "/repos/o/r/compare/feat...1111111111111111111111111111111111111111"
        } else {
            "/repos/o/r/compare/main...1111111111111111111111111111111111111111"
        }
    }

    /// The PR `o/r#7` at [`APPROVAL_HEAD`] on `base`, owing a review, with
    /// no open thread, no merge queue and no required deployments: its REST
    /// and GraphQL answers, and a compare not behind for each of up to 5
    /// reads of the PR.
    fn approval_pull(base: &str) -> Vec<(&'static str, &'static str, u16, Value)> {
        let graphql = json!({"data": {"repository": {"mergeQueue": null, "pullRequest": {
            "reviewDecision": "REVIEW_REQUIRED", "isMergeQueueEnabled": false,
            "reviewThreads": {"pageInfo": {"hasNextPage": false}, "nodes": [{"isResolved": true}]}
        }, "ref": {"branchProtectionRule": {"requiresDeployments": false}}}}});
        let mut answers = vec![
            (
                "GET",
                "/repos/o/r/pulls/7",
                200,
                json!({
                    "state": "open", "merged": false, "draft": false, "html_url": "u",
                    "head": {"sha": APPROVAL_HEAD, "ref": "b", "repo": null},
                    "base": {"ref": base}, "mergeable_state": "blocked"
                }),
            ),
            ("POST", "/graphql", 200, graphql.clone()),
            ("POST", "/graphql", 200, graphql.clone()),
            ("POST", "/graphql", 200, graphql.clone()),
            ("POST", "/graphql", 200, graphql.clone()),
            ("POST", "/graphql", 200, graphql),
            ("GET", "/user", 200, json!({"id": 5, "login": "run-bot"})),
            (
                "GET",
                "/repos/o/r/collaborators/run-bot/permission",
                200,
                json!({"permission": "admin", "role_name": "admin",
                    "user": {"id": 5, "login": "run-bot"}}),
            ),
        ];
        let compare = json!({"behind_by": 0, "merge_base_commit": {"sha": "m"}});
        for _ in 0..approvals::TRIES {
            answers.push(("GET", approval_compare(base), 200, compare.clone()));
        }
        answers
    }

    /// A tree with no keep file, at `tree`.
    fn no_keep(tree: &'static str) -> (&'static str, &'static str, u16, Value) {
        (
            "GET",
            tree,
            200,
            json!({"sha": "t", "tree": [{"path": "README.md", "type": "blob", "sha": "r"}]}),
        )
    }

    fn not_protected(route: &'static str) -> (&'static str, &'static str, u16, Value) {
        (
            "GET",
            route,
            404,
            json!({"message": "Branch not protected"}),
        )
    }

    /// A ruleset's own answer: its name and whether the user may bypass it.
    fn ruleset_answer(route: &'static str, name: &str) -> (&'static str, &'static str, u16, Value) {
        (
            "GET",
            route,
            200,
            json!({"id": 5, "name": name, "current_user_can_bypass": "always"}),
        )
    }

    async fn requirement_of(
        answers: Vec<(&'static str, &'static str, u16, Value)>,
    ) -> (String, Vec<String>) {
        requirement_with(answers, &[MergeMethod::Squash]).await
    }

    /// The requirement of `o/r#7` with `methods` the landing's methods.
    async fn requirement_with(
        answers: Vec<(&'static str, &'static str, u16, Value)>,
        methods: &[MergeMethod],
    ) -> (String, Vec<String>) {
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(answers);
        let mut forge = GitHubRunForge::new(&service, &cancellation);
        forge.read_poll = Duration::ZERO;
        let target = ApprovalTarget::Change {
            change: "o/r#7",
            head: APPROVAL_HEAD,
            methods,
        };
        let requirement = forge.approval_requirement(target).await.expect("read");
        let log = log.lock().expect("log").clone();
        (requirement.to_string(), log)
    }

    #[test]
    fn a_stacked_pr_reads_its_own_base_branch() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(stacked_reads());
    }

    async fn stacked_reads() {
        // `main` is protected with a review; the PR's base `feat` has no rule.
        let mut answers = approval_pull("feat");
        answers.extend([
            no_keep("/repos/o/r/git/trees/feat"),
            not_protected("/repos/o/r/branches/feat/protection"),
            ("GET", "/repos/o/r/rules/branches/feat", 200, json!([])),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                json!({
                    "enforce_admins": {"enabled": false},
                    "required_pull_request_reviews": {"required_approving_review_count": 1}
                }),
            ),
        ]);
        // The review decision is of `feat`'s rules: none owed there.
        for answer in answers.iter_mut().filter(|answer| answer.1 == "/graphql") {
            answer.3 = json!({"data": {"repository": {"mergeQueue": null, "pullRequest": {"reviewDecision": null,
                "isMergeQueueEnabled": false,
                "reviewThreads": {"pageInfo": {"hasNextPage": false}, "nodes": []}}}}});
        }
        let (line, log) = requirement_of(answers).await;
        assert_eq!(line, "none");
        assert!(
            !log.iter().any(|line| line.contains("/branches/main/")),
            "the default branch's rules are never read: {log:?}"
        );
        // A ruleset over every branch applies to `feat` too.
        let mut answers = approval_pull("feat");
        answers.extend([
            no_keep("/repos/o/r/git/trees/feat"),
            not_protected("/repos/o/r/branches/feat/protection"),
            (
                "GET",
                "/repos/o/r/rules/branches/feat",
                200,
                json!([{
                    "type": "pull_request", "ruleset_id": 5,
                    "parameters": {"required_approving_review_count": 1}
                }]),
            ),
            ruleset_answer("/repos/o/r/rulesets/5", "all"),
        ]);
        let (line, _) = requirement_of(answers).await;
        assert_eq!(line, "lift ruleset all: 1 approving review(s)");
    }

    #[test]
    fn a_required_merge_queue_keeps_the_pr() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(queue_reads());
    }

    async fn queue_reads() {
        let mut answers = approval_pull("main");
        answers.extend([
            no_keep("/repos/o/r/git/trees/main"),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                json!({
                    "enforce_admins": {"enabled": false},
                    "required_pull_request_reviews": {"required_approving_review_count": 1}
                }),
            ),
            (
                "GET",
                "/repos/o/r/rules/branches/main",
                200,
                json!([
                    {"type": "merge_queue", "ruleset_id": 5, "parameters": {}}
                ]),
            ),
            ruleset_answer("/repos/o/r/rulesets/5", "queue"),
        ]);
        let (line, _) = requirement_of(answers).await;
        assert_eq!(line, "kept merge queue required");
        let mut answers = approval_pull("main");
        answers.extend([
            no_keep("/repos/o/r/git/trees/main"),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                json!({
                    "enforce_admins": {"enabled": false},
                    "required_pull_request_reviews": {"required_approving_review_count": 1,
                        "require_last_push_approval": true}
                }),
            ),
            ("GET", "/repos/o/r/rules/branches/main", 200, json!([])),
        ]);
        let (line, _) = requirement_of(answers).await;
        assert_eq!(
            line,
            "lift protection on main: 1 approving review(s), last push approval"
        );
    }

    #[test]
    fn a_lift_is_one_admin_merge_at_the_agreed_head_between_two_notes() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(admin_merge_sends());
    }

    /// The answers of one lift of `o/r#7` on a `main` owing one review: the
    /// repository's id, the PR read before and after its requirement, the
    /// requirement's reads, two notes with their read-backs, and the merge.
    fn lift_answers() -> Vec<(&'static str, &'static str, u16, Value)> {
        let mut answers = approval_pull("main");
        answers.extend([
            (
                "GET",
                "/repos/o/r",
                200,
                json!({"id": 99, "full_name": "o/r"}),
            ),
            no_keep("/repos/o/r/git/trees/main"),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                json!({
                    "enforce_admins": {"enabled": false},
                    "required_pull_request_reviews": {"required_approving_review_count": 1}
                }),
            ),
            ("GET", "/repos/o/r/rules/branches/main", 200, json!([])),
            ("POST", "/repos/o/r/issues/7/comments", 201, Value::Null),
            ("GET", "/repos/o/r/issues/7/comments", 200, Value::Null),
            (
                "PUT",
                "/repos/o/r/pulls/7/merge",
                200,
                json!({"sha": "a".repeat(40), "merged": true, "message": "Pull Request successfully merged"}),
            ),
            ("POST", "/repos/o/r/issues/7/comments", 201, Value::Null),
            ("GET", "/repos/o/r/issues/7/comments", 200, Value::Null),
        ]);
        // The PR is read before and after its requirement.
        let pull = answers[0].clone();
        let graphql = answers[1].clone();
        let compare = answers
            .iter()
            .find(|answer| answer.1.contains("/compare/"))
            .cloned()
            .expect("compare");
        for _ in 0..4 {
            answers.push(pull.clone());
            answers.push(graphql.clone());
            answers.push(compare.clone());
        }
        answers
    }

    /// One lift of `o/r#7` at [`APPROVAL_HEAD`] against `answers`, its
    /// state in `state`: the report and the calls sent.
    async fn lift_o_r_7(
        answers: Vec<(&'static str, &'static str, u16, Value)>,
        state: &std::path::Path,
    ) -> (LiftReport, Vec<String>) {
        use larch_core::implement_epic::{
            forge::{Authorization, LiftKind, LiftMerge, StillAuthorized},
            lift::LiftSettings,
        };
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(answers);
        let mut forge = GitHubRunForge::new(&service, &cancellation);
        forge.read_poll = Duration::ZERO;
        let settings = LiftSettings {
            state_dir: state.to_owned(),
            lifts: 3,
            lift_seconds: 30,
        };
        let authorization = Authorization {
            kind: LiftKind::Answer,
            reference: "q3".to_owned(),
            words: "lift it".to_owned(),
        };
        let still: &StillAuthorized<'_> = &|| Box::pin(std::future::ready(Ok(())));
        let merge = LiftMerge {
            method: MergeMethod::Squash,
            squash: None,
        };
        let report = forge
            .merge_lifting_approval(LiftRequest {
                change: "o/r#7",
                head: APPROVAL_HEAD,
                authorization: &authorization,
                still_authorized: still,
                merge: &merge,
                settings: &settings,
            })
            .await
            .expect("lift");
        let log = log.lock().expect("log").clone();
        (report, log)
    }

    /// #9199: the lift's reads, then the first note, the merge with the
    /// agreed head as `sha`, and the second note; no setting is written.
    async fn admin_merge_sends() {
        let state = tempfile::tempdir().expect("state"); // lint-tempfile-dir: ok a disposable lift state directory
        let (report, log) = lift_o_r_7(lift_answers(), state.path()).await;
        assert_eq!(
            report.lines,
            ["bypassed\tprotection on main: 1 approving review(s)\tu"]
        );
        // The requirement's GraphQL calls are reads: none is a mutation.
        let graphql: Vec<&String> = log
            .iter()
            .filter(|line| line.starts_with("POST /graphql "))
            .collect();
        assert!(!graphql.is_empty(), "{log:#?}");
        assert!(
            graphql.iter().all(|line| !line.contains("mutation")),
            "{graphql:#?}"
        );
        let writes: Vec<&String> = log
            .iter()
            .filter(|line| !line.starts_with("GET ") && !line.starts_with("POST /graphql "))
            .collect();
        assert_eq!(writes.len(), 3, "{writes:#?}");
        assert!(writes[0].starts_with("POST /repos/o/r/issues/7/comments "));
        assert!(writes[0].contains(&format!(
            "<!-- larch:approval-lift answer q3 o/r#7 {APPROVAL_HEAD} -->"
        )));
        let sent: Value = serde_json::from_str(
            writes[1]
                .strip_prefix("PUT /repos/o/r/pulls/7/merge ")
                .expect("the merge"),
        )
        .expect("merge body");
        assert_eq!(
            sent,
            json!({"sha": APPROVAL_HEAD, "merge_method": "squash"})
        );
        assert!(writes[2].starts_with("POST /repos/o/r/issues/7/comments "));
        assert!(writes[2].contains(&"a".repeat(40)), "{}", writes[2]);
        assert!(state.path().join("github.com_99_7.lifts").exists());
        assert!(!state.path().join("github.com_99.lock").exists());
    }

    /// #9199: a repository read that fails before anything is sent is
    /// `lifted none`, never an error, and sends nothing.
    #[test]
    fn a_failed_repository_read_lifts_nothing() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(async {
                let state = tempfile::tempdir().expect("state"); // lint-tempfile-dir: ok a disposable lift state directory
                let answers = vec![("GET", "/repos/o/r", 502, json!({}))];
                let (report, log) = lift_o_r_7(answers, state.path()).await;
                assert_eq!(report.lines.len(), 1);
                assert!(
                    report.lines[0].starts_with("lifted none\ta read failed: "),
                    "{report:?}"
                );
                assert!(log.iter().all(|line| line.starts_with("GET ")), "{log:#?}");
            });
    }

    #[test]
    fn a_merge_status_still_worked_out_is_read_again() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(unknown_status_reads());
    }

    /// The PR's answers on a `main` owing one review, its first REST answer
    /// `unknown`, then `later` more answers with the state each names.
    fn unknown_then(later: &[&str]) -> Vec<(&'static str, &'static str, u16, Value)> {
        let mut answers = approval_pull("main");
        answers.extend([
            no_keep("/repos/o/r/git/trees/main"),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                json!({
                    "enforce_admins": {"enabled": false},
                    "required_pull_request_reviews": {"required_approving_review_count": 1}
                }),
            ),
            ("GET", "/repos/o/r/rules/branches/main", 200, json!([])),
        ]);
        let pull = answers[0].clone();
        let graphql = answers[1].clone();
        answers[0].3["mergeable_state"] = json!("unknown");
        for state in later {
            let mut next = pull.clone();
            next.3["mergeable_state"] = json!(state);
            answers.push(next);
            answers.push(graphql.clone());
        }
        answers
    }

    async fn unknown_status_reads() {
        let pulls = |log: &[String]| {
            log.iter()
                .filter(|line| line.starts_with("GET /repos/o/r/pulls/7 "))
                .count()
        };
        let (line, log) = requirement_of(unknown_then(&["unknown"; 4])).await;
        assert_eq!(line, "kept unreadable: merge status");
        assert_eq!(pulls(&log), 5, "tried 5 times");
        let (line, log) = requirement_of(unknown_then(&["blocked"])).await;
        assert_eq!(line, "lift protection on main: 1 approving review(s)");
        assert_eq!(pulls(&log), 2, "read again once");
        let (line, _) = requirement_of(unknown_then(&["dirty"])).await;
        assert_eq!(line, "kept conflict");
        for (state, status) in [
            ("unknown", None),
            ("", None),
            ("blocked", Some(MergeStatus::Clear)),
            ("dirty", Some(MergeStatus::Conflict)),
            ("behind", Some(MergeStatus::Behind)),
            ("odd", Some(MergeStatus::Other("odd".to_owned()))),
        ] {
            assert_eq!(
                pr_merge_status(&json!({"mergeable_state": state})),
                status,
                "{state}"
            );
        }
    }

    #[test]
    fn a_merge_queue_is_read_from_the_base_branch_and_never_guessed() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(branch_queue_reads());
    }

    /// `main`'s answers: no keep file, protection owing one review, no
    /// ruleset.
    fn plain_main() -> [(&'static str, &'static str, u16, Value); 3] {
        [
            no_keep("/repos/o/r/git/trees/main"),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                json!({
                    "enforce_admins": {"enabled": false},
                    "required_pull_request_reviews": {"required_approving_review_count": 1}
                }),
            ),
            ("GET", "/repos/o/r/rules/branches/main", 200, json!([])),
        ]
    }

    async fn branch_queue_reads() {
        // The queue's GraphQL read fails every try: never "no queue".
        let mut answers: Vec<_> = approval_pull("main")
            .into_iter()
            .filter(|answer| answer.1 != "/graphql")
            .collect();
        let good = approval_pull("main")
            .into_iter()
            .find(|answer| answer.1 == "/graphql")
            .expect("graphql");
        // The PR's read and the protection's come before the queue's.
        answers.extend([good.clone(), good.clone()]);
        for _ in 0..approvals::TRIES {
            answers.push(("POST", "/graphql", 502, json!({"message": "Bad Gateway"})));
        }
        answers.extend([good.clone(), good.clone()]);
        answers.extend(plain_main());
        let (line, _) = requirement_of(answers).await;
        assert_eq!(line, "kept unreadable: merge queue");
        // Classic protection's "Require merge queue" shows only as the
        // branch's queue; a branch read with no PR looks for it too.
        let queued = json!({"data": {"repository": {"mergeQueue": {"id": "MQ_1"},
            "ref": {"branchProtectionRule": {"requiresDeployments": false}}}}});
        let mut answers = vec![
            ("GET", "/user", 200, json!({"id": 5, "login": "run-bot"})),
            (
                "GET",
                "/repos/o/r/collaborators/run-bot/permission",
                200,
                json!({"permission": "admin", "role_name": "admin",
                    "user": {"id": 5, "login": "run-bot"}}),
            ),
            ("POST", "/graphql", 200, queued.clone()),
            ("POST", "/graphql", 200, queued),
        ];
        answers.extend(plain_main());
        let cancellation = crate::runtime::Cancellation::new();
        let (service, log) = scripted(answers);
        let mut forge = GitHubRunForge::new(&service, &cancellation);
        forge.read_poll = Duration::ZERO;
        let target = ApprovalTarget::Branch {
            project: "o/r",
            branch: "main",
            methods: &[MergeMethod::Squash],
        };
        let line = forge
            .approval_requirement(target)
            .await
            .expect("read")
            .to_string();
        assert_eq!(line, "kept merge queue required");
        assert!(
            log.lock()
                .expect("log")
                .iter()
                .any(|line| line.contains("mergeQueue(branch:$b)")
                    && line.contains("\"b\":\"main\"")),
            "the base branch's queue is read"
        );
        assert_eq!(
            branch_queue(&json!({"repository": {"mergeQueue": null}})),
            Ok(false)
        );
        assert!(branch_queue(&json!({"repository": {}})).is_err());
    }

    /// `main`'s answers: no keep file, the classic protection `protection`
    /// and the rules `rules`, with ruleset 5 named `all`.
    fn main_with(protection: Value, rules: Value) -> Vec<(&'static str, &'static str, u16, Value)> {
        let mut answers = approval_pull("main");
        answers.extend([
            no_keep("/repos/o/r/git/trees/main"),
            (
                "GET",
                "/repos/o/r/branches/main/protection",
                200,
                protection,
            ),
            ("GET", "/repos/o/r/rules/branches/main", 200, rules),
            ruleset_answer("/repos/o/r/rulesets/5", "all"),
        ]);
        answers
    }

    #[test]
    fn branch_rules_an_admin_merge_would_bypass_keep_the_pr() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(branch_rule_reads());
    }

    async fn branch_rule_reads() {
        let reviews = json!({"required_approving_review_count": 1});
        let (line, _) = requirement_of(main_with(
            json!({"enforce_admins": {"enabled": false}, "required_pull_request_reviews": reviews}),
            json!([
                {"type": "pull_request", "ruleset_id": 5, "parameters": reviews},
                {"type": "required_signatures", "ruleset_id": 5},
                {"type": "deletion", "ruleset_id": 5}
            ]),
        ))
        .await;
        assert_eq!(line, "kept ruleset all: required_signatures");
        let (line, _) = requirement_of(main_with(
            json!({"enforce_admins": {"enabled": false}, "required_pull_request_reviews": reviews,
                "required_signatures": {"enabled": true}}),
            json!([]),
        ))
        .await;
        assert_eq!(line, "kept protection on main: required_signatures");
        // "Require deployments to succeed" shows only in GraphQL.
        let deployments = |rule: Value| {
            let mut answers = main_with(
                json!({"enforce_admins": {"enabled": false}, "required_pull_request_reviews": reviews}),
                json!([]),
            );
            for answer in answers.iter_mut().filter(|answer| answer.1 == "/graphql") {
                answer.3["data"]["repository"]["ref"] = rule.clone();
            }
            answers
        };
        let (line, _) = requirement_of(deployments(
            json!({"branchProtectionRule": {"requiresDeployments": true}}),
        ))
        .await;
        assert_eq!(line, "kept protection on main: required_deployments");
        let (line, _) = requirement_of(deployments(json!({"branchProtectionRule": null}))).await;
        assert_eq!(
            line, "kept unreadable: branch protection",
            "a protected branch whose rule GraphQL does not name"
        );
        // Linear history keeps the PR only where the admin merge could use a
        // merge commit.
        let linear = json!({"enforce_admins": {"enabled": false},
            "required_pull_request_reviews": reviews, "required_linear_history": {"enabled": true}});
        for (methods, expected) in [
            (
                &[MergeMethod::Squash][..],
                "lift protection on main: 1 approving review(s)",
            ),
            (
                &[MergeMethod::Squash, MergeMethod::Merge][..],
                "kept protection on main: required_linear_history",
            ),
        ] {
            let (line, _) = requirement_with(main_with(linear.clone(), json!([])), methods).await;
            assert_eq!(line, expected, "methods {methods:?}");
        }
        // A ruleset allowing only squash on a repository that also allows
        // merge commits keeps a PR the admin merge could merge with one.
        let squash_only = json!([{"type": "pull_request", "ruleset_id": 5, "parameters": {
            "required_approving_review_count": 1, "allowed_merge_methods": ["squash"]}}]);
        let open = json!({"enforce_admins": {"enabled": false}});
        for (methods, expected) in [
            (
                &[MergeMethod::Squash, MergeMethod::Merge][..],
                "kept ruleset all: allowed_merge_methods",
            ),
            (
                &[MergeMethod::Squash][..],
                "lift ruleset all: 1 approving review(s)",
            ),
        ] {
            let answers = main_with(open.clone(), squash_only.clone());
            let (line, _) = requirement_with(answers, methods).await;
            assert_eq!(line, expected, "methods {methods:?}");
        }
        // Strict checks: a PR behind its base is kept though GitHub says
        // `blocked`, the review it owes hiding `behind`.
        let strict = json!({"enforce_admins": {"enabled": false},
            "required_pull_request_reviews": reviews,
            "required_status_checks": {"strict": true, "contexts": []}});
        let compare = (
            "GET",
            approval_compare("main"),
            200,
            json!({"behind_by": 2, "merge_base_commit": {"sha": "m"}}),
        );
        let without_compare = |answers: Vec<(&'static str, &'static str, u16, Value)>| {
            answers
                .into_iter()
                .filter(|answer| answer.1 != approval_compare("main"))
                .collect::<Vec<_>>()
        };
        let mut answers = without_compare(main_with(strict.clone(), json!([])));
        answers.extend([compare.clone(), compare.clone()]);
        let (line, _) = requirement_of(answers).await;
        assert_eq!(line, "kept behind its base");
        // The PR's own read takes the one compare; the strict read finds none.
        let mut answers = without_compare(main_with(strict, json!([])));
        answers.push(compare);
        let (line, _) = requirement_of(answers).await;
        assert_eq!(line, "kept unreadable: compare", "a compare never read");
    }

    #[test]
    fn a_policy_read_that_fails_every_try_is_unreadable() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(failed_policy_reads());
    }

    async fn failed_policy_reads() {
        let mut answers = approval_pull("main");
        answers.extend([
            no_keep("/repos/o/r/git/trees/main"),
            ("GET", "/repos/o/r/rules/branches/main", 200, json!([])),
        ]);
        for _ in 0..approvals::TRIES {
            answers.push((
                "GET",
                "/repos/o/r/branches/main/protection",
                502,
                json!({"message": "Bad Gateway"}),
            ));
        }
        let (line, log) = requirement_of(answers).await;
        assert_eq!(line, "kept unreadable: branch protection");
        assert_eq!(
            log.iter()
                .filter(|line| line.starts_with("GET /repos/o/r/branches/main/protection "))
                .count(),
            5,
            "tried 5 times"
        );
        // Without admin rights GitHub hides the protection: never `none`.
        let mut answers = approval_pull("main");
        answers.extend([
            no_keep("/repos/o/r/git/trees/main"),
            ("GET", "/repos/o/r/rules/branches/main", 200, json!([])),
        ]);
        for _ in 0..approvals::TRIES {
            answers.push((
                "GET",
                "/repos/o/r/branches/main/protection",
                403,
                json!({"message": "Must have admin rights to Repository."}),
            ));
        }
        let (line, _) = requirement_of(answers).await;
        assert_eq!(line, "kept unreadable: branch protection");
    }

    #[test]
    fn branch_rules_that_gate_a_merge_map() {
        let details =
            BTreeMap::from([(5, json!({"name": "r", "current_user_can_bypass": "always"}))]);
        let gated = branch_rulesets(
            &[
                json!({"type": "required_status_checks", "ruleset_id": 5, "parameters": {
                    "required_status_checks": [], "strict_required_status_checks_policy": true}}),
                json!({"type": "creation", "ruleset_id": 5}),
                json!({"type": "deletion", "ruleset_id": 5}),
                json!({"type": "non_fast_forward", "ruleset_id": 5}),
                json!({"type": "copilot_code_review", "ruleset_id": 5}),
                json!({"type": "required_deployments", "ruleset_id": 5}),
                json!({"type": "workflows", "ruleset_id": 5}),
                json!({"type": "code_scanning", "ruleset_id": 5}),
                json!({"type": "required_linear_history", "ruleset_id": 5}),
                json!({"type": "update", "ruleset_id": 5}),
                json!({"type": "a_rule_not_yet_known", "ruleset_id": 5}),
            ],
            &details,
        )
        .expect("rulesets");
        assert!(gated[0].strict);
        assert_eq!(
            gated[0].gates,
            [
                "required_deployments",
                "workflows",
                "code_scanning",
                "required_linear_history",
                "update",
                "a_rule_not_yet_known"
            ]
        );
        let classic = classic_protection(
            &json!({"enforce_admins": {"enabled": false},
                "required_status_checks": {"strict": true, "contexts": []},
                "required_signatures": {"enabled": true}, "lock_branch": {"enabled": true},
                "required_linear_history": {"enabled": true}, "allow_force_pushes": {"enabled": true}}),
            "run-bot",
        )
        .expect("protection");
        assert!(classic.strict);
        let limited = branch_rulesets(
            &[
                json!({"type": "pull_request", "ruleset_id": 5, "parameters": {
                    "allowed_merge_methods": ["squash", "rebase", "a_method_not_yet_known"]}}),
            ],
            &details,
        )
        .expect("rulesets");
        assert_eq!(
            limited[0].merge_methods,
            Some(vec![MergeMethod::Squash, MergeMethod::Rebase]),
            "a method larch does not know counts as not allowed"
        );
        assert_eq!(
            gated[0].merge_methods, None,
            "no pull_request rule, no limit"
        );
        assert_eq!(
            classic.gates,
            [
                "required_signatures",
                "lock_branch",
                "required_linear_history"
            ]
        );
    }

    #[test]
    fn protection_and_ruleset_answers_map() {
        let protection = classic_protection(
            &json!({
                "enforce_admins": {"enabled": true},
                "required_pull_request_reviews": {
                    "required_approving_review_count": 2,
                    "require_code_owner_reviews": true,
                    "bypass_pull_request_allowances": {"users": [{"login": "run-bot"}]}
                },
                "required_conversation_resolution": {"enabled": true},
                "required_status_checks": {"contexts": ["ci"], "checks": [{"context": "ci"}, {"context": "lint"}]}
            }),
            "run-bot",
        )
        .expect("protection");
        assert_eq!(
            protection,
            ClassicProtection {
                reviews: 2,
                last_push: false,
                code_owners: true,
                enforce_admins: true,
                bypass: true,
                conversations: true,
                checks: ["ci", "lint"]
                    .map(|context| RequiredCheck {
                        context: context.to_owned(),
                        app: None,
                    })
                    .to_vec(),
                strict: false,
                gates: Vec::new(),
            }
        );
        assert_eq!(
            classic_protection(&json!({}), "run-bot"),
            None,
            "admins enforced unread"
        );
        let details =
            BTreeMap::from([(5, json!({"name": "r", "current_user_can_bypass": "never"}))]);
        let rulesets = branch_rulesets(
            &[
                json!({"type": "pull_request", "ruleset_id": 5, "parameters": {
                    "required_approving_review_count": 1, "require_code_owner_review": true,
                    "required_review_thread_resolution": true}}),
                json!({"type": "required_status_checks", "ruleset_id": 5, "parameters": {
                    "required_status_checks": [{"context": "ci"}]}}),
            ],
            &details,
        )
        .expect("rulesets");
        assert_eq!(rulesets.len(), 1, "one ruleset, its rules joined");
        assert!(rulesets[0].pull_request && rulesets[0].code_owners && rulesets[0].conversations);
        assert!(!rulesets[0].can_bypass);
        assert_eq!(rulesets[0].checks.len(), 1);
        assert_eq!(rulesets[0].checks[0].to_string(), "ci");
        assert!(!rulesets[0].strict);
        assert_eq!(
            branch_rulesets(&[json!({"type": "deletion", "ruleset_id": 6})], &details),
            None,
            "a ruleset with no answer"
        );
        let open = review_state(&json!({"repository": {"pullRequest": {"reviewDecision": "APPROVED",
            "reviewThreads": {"pageInfo": {"hasNextPage": true}, "nodes": [{"isResolved": true}]}}}}))
        .expect("state");
        assert_eq!(
            open,
            (Some("APPROVED".to_owned()), None),
            "more threads than read"
        );
        assert!(review_state(&json!({"repository": {"pullRequest": null}})).is_err());
    }

    #[test]
    fn a_closed_issue_says_only_what_github_records() {
        let closure = |state: &str, reason: Value| {
            let read = super::super::issue_closure(&json!({
                "state": state, "state_reason": reason, "closed_at": "2026-01-02T23:30:00Z"
            }));
            (read.open, read.closed_at.is_some(), read.closed_as)
        };
        for (reason, closed_as) in [
            (json!("completed"), Some(Resolution::Completed)),
            (json!("not_planned"), Some(Resolution::NotPlanned)),
            (json!("duplicate"), Some(Resolution::Duplicate)),
            (json!("other"), None),
            (Value::Null, None),
        ] {
            assert_eq!(closure("closed", reason), (false, true, closed_as));
        }
        assert_eq!(closure("open", json!("reopened")), (true, false, None));
    }

    #[test]
    fn the_audit_s_reads_walk_first_parents_and_refuse_what_they_cannot_answer() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(audit_reads());
    }

    async fn audit_reads() {
        let row = |sha: String, minute: usize, parents: Vec<String>| {
            json!({"sha": sha, "parents": parents.iter().map(|sha| json!({"sha": sha})).collect::<Vec<_>>(),
                "commit": {"message": "m", "committer": {"date": format!("2026-01-02T{:02}:{:02}:00Z", minute / 60, minute % 60)}}})
        };
        // The head c200 merged `side`; c<n> was committed at minute n.
        let mut rows: Vec<Value> = (1..=200)
            .rev()
            .map(|n| row(format!("c{n}"), n, vec![format!("c{}", n - 1)]))
            .collect();
        rows[0] = row(
            "c200".to_owned(),
            200,
            vec!["c199".to_owned(), "side".to_owned()],
        );
        rows.insert(1, row("side".to_owned(), 199, vec!["c1".to_owned()]));
        let cancellation = crate::runtime::Cancellation::new();
        let (service, _log) = scripted(vec![
            (
                "GET",
                "/repos/o/r/commits?sha=release%2F1&per_page=100&page=1",
                200,
                json!(rows[..100]),
            ),
            (
                "GET",
                "/repos/o/r/commits?sha=release%2F1&per_page=100&page=1",
                200,
                json!(rows[..100]),
            ),
            (
                "GET",
                "/repos/o/r/commits?sha=release%2F1&per_page=100&page=1",
                200,
                json!(rows[..100]),
            ),
            (
                "GET",
                "/repos/o/r/commits?sha=c200&per_page=100&page=2",
                200,
                json!(rows[100..200]),
            ),
            (
                "GET",
                "/repos/o/r/issues/8",
                200,
                json!({"state": "closed"}),
            ),
            ("GET", "/repos/o/r/issues/9", 200, json!({})),
            (
                "GET",
                "/repos/o/r/issues/10",
                410,
                json!({"message": "This issue was deleted"}),
            ),
            (
                "GET",
                "/repos/o/r/issues/10",
                410,
                json!({"message": "This issue was deleted"}),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let at = |minute: i64| 1_767_312_000 + minute * 60;
        let read = async |since, pages| {
            forge
                .first_parent_commits("o/r", "release/1", at(since), at(200), pages)
                .await
                .map(|commits| {
                    commits
                        .into_iter()
                        .map(|commit| commit.sha)
                        .collect::<Vec<_>>()
                })
        };
        assert_eq!(
            read(198, 1).await.expect("one page"),
            ["c198", "c199", "c200"]
        );
        let two = read(50, 2).await.expect("two pages");
        assert_eq!((two.len(), two[0].as_str()), (151, "c50"));
        let limit = read(50, 1).await.expect_err("past the page limit");
        assert_eq!(limit.kind, FailureKind::Rejected);
        assert!(
            forge
                .first_parent_commits("o/none", "main", 0, 1, 1)
                .await
                .is_err()
        );
        let closed = forge.issue_closure("o/r#8").await.expect("closed");
        assert_eq!(
            (closed.open, closed.closed_at, closed.closed_as),
            (false, None, None)
        );
        assert!(forge.issue_closure("o/r#9").await.is_err(), "no state");
        let deleted = forge.issue_closure("o/r#10").await.expect_err("deleted");
        assert_eq!(deleted.kind, FailureKind::NotFound);
        let deleted = forge.read_issue("o/r#10").await.expect_err("deleted");
        assert_eq!(deleted.kind, FailureKind::NotFound);
    }

    /// #9793: a split's part is sought in the whole list or not at all.
    #[test]
    fn open_issues_are_read_whole_and_a_parent_by_its_reference() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(open_issues_and_parents());
    }

    async fn open_issues_and_parents() {
        let row = |number: usize| {
            json!({"number": number, "title": "The verb", "state": "open", "body": "B",
                "repository_url": "https://api.github.com/repos/o/r"})
        };
        let page = |page: usize| -> &'static str {
            format!("/repos/o/r/issues?state=open&per_page=100&page={page}").leak()
        };
        let mut first: Vec<Value> = (1..=100).map(row).collect();
        first[1]["pull_request"] = json!({});
        let full: Vec<Value> = (1..=100).map(row).collect();
        let pages: Vec<&str> = (1..=50).map(page).collect();
        let cancellation = crate::runtime::Cancellation::new();

        // Row 100 moved to the second page while it was read.
        let (service, _log) = scripted(vec![
            ("GET", pages[0], 200, json!(first)),
            ("GET", pages[1], 200, json!([row(100), row(101)])),
            ("GET", pages[0], 200, json!(first)),
            ("GET", pages[1], 200, json!([row(101)])),
        ]);
        let issues = GitHubRunForge::new(&service, &cancellation)
            .open_issues("o/r")
            .await
            .expect("whole");
        assert_eq!(issues.len(), 100);
        assert_eq!(issues[99].reference, "o/r#101");
        assert_eq!(issues[0].body, "B");

        // PR 2 closed between the pages, so row 101 was on neither.
        let mut moved = first.clone();
        moved.remove(1);
        moved.push(row(101));
        let (service, _log) = scripted(vec![
            ("GET", pages[0], 200, json!(first)),
            ("GET", pages[1], 200, json!([row(102)])),
            ("GET", pages[0], 200, json!(moved)),
            ("GET", pages[1], 200, json!([row(102)])),
        ]);
        let skipped = GitHubRunForge::new(&service, &cancellation)
            .open_issues("o/r")
            .await
            .expect_err("a row was skipped");
        assert!(
            skipped.detail.starts_with("o/r#2 left the open issues"),
            "{}",
            skipped.detail
        );

        let (service, _log) = scripted(
            pages
                .iter()
                .map(|page| ("GET", *page, 200, json!(full)))
                .collect(),
        );
        let cut = GitHubRunForge::new(&service, &cancellation)
            .open_issues("o/r")
            .await
            .expect_err("cut");
        assert!(cut.detail.contains("more than 5000 rows"), "{}", cut.detail);

        let parent = "/repos/o/r/issues/5/parent";
        let (service, _log) = scripted(vec![
            ("GET", parent, 200, row(1)),
            ("GET", parent, 200, row(2)),
            ("GET", parent, 404, json!({"message": "Not Found"})),
            ("GET", parent, 200, json!({})),
            ("GET", parent, 403, json!({"message": "Forbidden"})),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        for expected in [Parent::This, Parent::Other, Parent::None] {
            assert_eq!(
                forge.parent_of("o/r#5", "O/r#1").await.expect("read"),
                expected
            );
        }
        assert!(forge.parent_of("o/r#5", "o/r#1").await.is_err());
        assert!(forge.parent_of("o/r#5", "o/r#1").await.is_err());
    }

    #[test]
    fn a_commit_is_read_with_every_path_it_changed() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(reads_of_a_commit());
    }

    async fn reads_of_a_commit() {
        let answer = |sha: &str, tree: &str, parents: &[&str], files: &[Value]| {
            json!({"sha": sha, "files": files,
                "parents": parents.iter().map(|sha| json!({"sha": sha})).collect::<Vec<_>>(),
                "commit": {"message": "m", "tree": {"sha": tree},
                    "committer": {"date": "2026-01-02T00:00:00Z"}}})
        };
        let hundred: Vec<Value> = (0..100)
            .map(|n| json!({"filename": format!("f{n}")}))
            .collect();
        let renamed = json!({"filename": "new", "previous_filename": "old"});
        let cancellation = crate::runtime::Cancellation::new();
        let mut answers = vec![
            (
                "GET",
                "/repos/o/r/commits/release%2F1?per_page=100&page=1",
                200,
                answer("c1", "t1", &["c0"], &hundred),
            ),
            // The second page is the commit's, wherever the branch is by then.
            (
                "GET",
                "/repos/o/r/commits/c1?per_page=100&page=2",
                200,
                answer("c1", "t1", &["c0"], &[renamed]),
            ),
            (
                "GET",
                "/repos/o/r/commits/empty?per_page=100&page=1",
                200,
                answer("empty", "t1", &["c1"], &[]),
            ),
            (
                "GET",
                "/repos/o/r/commits/c1?per_page=1",
                200,
                answer("c1", "t1", &["c0"], &[]),
            ),
            (
                "GET",
                "/repos/o/r/commits/huge?per_page=100&page=1",
                200,
                answer("huge", "t2", &["c1"], &[]),
            ),
            (
                "GET",
                "/repos/o/r/commits/c1?per_page=1",
                200,
                answer("c1", "t1", &["c0"], &[]),
            ),
            (
                "GET",
                "/repos/o/r/commits/root?per_page=100&page=1",
                200,
                answer("root", "4b825dc642cb6eb9a060e54bf8d69288fbee4904", &[], &[]),
            ),
            (
                "GET",
                "/repos/o/r/commits/hugeroot?per_page=100&page=1",
                200,
                answer("hugeroot", "t4", &[], &[]),
            ),
            (
                "GET",
                "/repos/o/r/commits/0000000",
                422,
                json!({"message": "No commit found for SHA: 0000000"}),
            ),
        ];
        // GitHub lists no file past its limit.
        for page in 1..=30 {
            let path: &'static str =
                Box::leak(format!("/repos/o/r/commits/full?per_page=100&page={page}").into());
            answers.push(("GET", path, 200, answer("full", "t3", &["c1"], &hundred)));
        }
        let (service, _log) = scripted(answers);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let read = async |sha| forge.read_commit("o/r", sha).await;
        let paged = read("release/1").await.expect("two pages");
        assert_eq!(
            (paged.commit.sha.as_str(), paged.commit.parents.as_slice()),
            ("c1", &["c0".to_owned()][..])
        );
        assert_eq!(paged.files.len(), 102);
        assert_eq!(paged.files[100..], ["new", "old"]);
        assert!(paged.whole);
        for (sha, files, whole) in [
            ("empty", 0, true),
            ("huge", 0, false),
            ("root", 0, true),
            ("hugeroot", 0, false),
            ("full", 3000, false),
        ] {
            let commit = read(sha).await.expect(sha);
            assert_eq!((commit.files.len(), commit.whole), (files, whole), "{sha}");
        }
        let missing = read("0000000").await.expect_err("no such commit");
        assert_eq!(missing.kind, FailureKind::Rejected);
    }

    #[test]
    fn a_listed_commit_without_its_parents_is_no_root() {
        let row = |parents: Option<Value>| {
            let mut row =
                json!({"sha": "c1", "commit": {"committer": {"date": "2026-01-02T00:00:00Z"}}});
            if let Some(parents) = parents {
                row["parents"] = parents;
            }
            super::super::branch_commit(&row).map(|commit| commit.parents)
        };
        assert_eq!(row(Some(json!([]))), Ok(Vec::new()), "a root");
        for parents in [
            None,
            Some(Value::Null),
            Some(json!("c0")),
            Some(json!([{"url": "c0"}])),
        ] {
            assert!(row(parents.clone()).is_err(), "{parents:?}");
        }
    }

    const CHECKS: &str = "/repos/o/r/commits/h1/check-runs";
    const STATUSES: &str = "/repos/o/r/commits/h1/status";
    const CLASSIC: &str = "/repos/o/r/branches/main/protection/required_status_checks";
    const RULES: &str = "/repos/o/r/rules/branches/main";

    /// The check run `id` that `app` made.
    fn app_check(id: u64, app: u64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
        json!({"id": id, "name": name, "status": status, "conclusion": conclusion,
            "html_url": format!("https://ci/{id}"), "check_suite": {"id": 900 + app},
            "app": {"id": app, "slug": format!("app{app}")}})
    }

    /// The check run GitHub gives the Actions job `id` of `run`.
    fn actions_check(run: u64, id: u64, name: &str, conclusion: &str) -> Value {
        with(
            app_check(id, ACTIONS_APP, name, "completed", Some(conclusion)),
            &json!({"html_url": format!("https://github.com/o/r/actions/runs/{run}/job/{id}")}),
        )
    }

    /// No classic protection, and rulesets that require no check.
    fn unprotected() -> Vec<Answer> {
        let none = json!({"message": "Branch not protected"});
        vec![("GET", CLASSIC, 404, none), ("GET", RULES, 200, json!([]))]
    }

    /// The gate of `o/r#5` at `h1`, `first` answered before the usual reads
    /// of `runs` and `jobs`: its checks and its notes.
    fn gate_of(
        mut first: Vec<Answer>,
        runs: &[Value],
        jobs: Vec<(&'static str, Value)>,
    ) -> Result<(Vec<Check>, Vec<String>), Failure> {
        first.extend(head_answers(runs, jobs));
        let read = async {
            let (service, _) = scripted(first);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            forge.gating_ci("o/r#5", "h1").await
        };
        let gate = crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(read)?;
        Ok(match gate {
            Gate::Ours { checks, notes, .. } => (checks, notes),
            _ => (Vec::new(), Vec::new()),
        })
    }

    fn decided(checks: &[Check]) -> Decision {
        ci::decide(checks, &BTreeMap::new(), 0, true)
    }

    #[test]
    fn a_failed_check_of_another_app_is_red_beside_a_green_job() {
        for conclusion in ["failure", "success"] {
            let mut first = unprotected();
            let check = app_check(90, 9, "scan", "completed", Some(conclusion));
            first.push(("GET", CHECKS, 200, listed("check_runs", &json!([check]))));
            let runs = [run_of(1, "completed", "success")];
            let jobs = vec![(JOBS_1, json!([job_of(10, "a", "success")]))];
            let (checks, _) = gate_of(first, &runs, jobs).expect("gate");
            assert_eq!(checks.len(), 2, "{checks:?}");
            let verdict = if conclusion == "failure" {
                CiVerdict::Red
            } else {
                CiVerdict::Green
            };
            assert_eq!(decided(&checks), Decision::Final(verdict));
            assert_eq!(
                (checks[1].label().as_str(), checks[1].producer),
                ("app9/scan", Producer::App(9))
            );
            assert!(checks[1].job.parse::<u64>().is_err(), "no job to retry");
        }
    }

    #[test]
    fn a_workflow_with_no_jobs_keeps_its_own_state() {
        let other = with(
            run_of(2, "completed", "success"),
            &json!({"workflow_id": 6}),
        );
        let gate = |status: &str, conclusion: &str| {
            let runs = [run_of(1, status, conclusion), other.clone()];
            let jobs = vec![
                (JOBS_1, json!([])),
                (JOBS_2, json!([job_of(20, "b", "success")])),
            ];
            gate_of(unprotected(), &runs, jobs).expect("gate").0
        };
        assert_eq!(decided(&gate("queued", "")), Decision::Wait);
        let checks = gate("completed", "failure");
        assert_eq!(
            decided(&checks),
            Decision::Final(CiVerdict::Red),
            "no retry"
        );
        let failed: Vec<&Check> = checks.iter().filter(|check| check.failed()).collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(
            (failed[0].label().as_str(), failed[0].url.as_str()),
            ("ci/run", "run/1")
        );
        let lines = ci::render(
            CiVerdict::Red,
            &checks,
            &[],
            &BTreeMap::new(),
            "https://pr",
            false,
        );
        let named = lines.iter().filter(|line| line.starts_with("failed "));
        let named: Vec<&String> = named.collect();
        assert_eq!(named.len(), 1, "one finding for `checks red`: {lines:?}");
        assert!(named[0].contains("run/1"), "{named:?}");
    }

    #[test]
    fn an_actions_job_given_by_both_routes_is_one_check_and_a_discarded_run_none() {
        let lost = json!({"id": 20, "name": "a", "status": "completed", "conclusion": "failure",
            "steps": [{"name": "Set up job", "conclusion": "failure"}]});
        let runs = [
            run_of(2, "completed", "failure"),
            run_of(1, "completed", "cancelled"),
        ];
        let mut first = unprotected();
        let rows = json!([
            actions_check(2, 20, "a", "failure"),
            actions_check(2, 19, "a", "failure"),
            actions_check(1, 10, "a", "failure"),
            actions_check(1, 11, "only-in-the-old-run", "failure"),
        ]);
        first.push(("GET", CHECKS, 200, listed("check_runs", &rows)));
        let (checks, _) = gate_of(first, &runs, vec![(JOBS_2, json!([lost]))]).expect("gate");
        let Decision::Retry(retried) = decided(&checks) else {
            panic!("a lost runner is retried: {checks:?}");
        };
        let retried: Vec<&str> = retried.iter().map(|check| check.job.as_str()).collect();
        assert_eq!((checks.len(), retried), (1, vec!["20"]));
    }

    /// The answers that require `rows`, each a context and its app, by
    /// classic protection or by a ruleset.
    fn requiring(classic: bool, rows: &[(&str, Option<i64>)]) -> Vec<Answer> {
        let key = if classic { "app_id" } else { "integration_id" };
        let checks: Vec<Value> = rows
            .iter()
            .map(|(context, app)| json!({"context": context, key: app}))
            .collect();
        let contexts: Vec<&str> = rows.iter().map(|(context, _)| *context).collect();
        let mut answers = unprotected();
        if classic {
            answers[0] = (
                "GET",
                CLASSIC,
                200,
                json!({"contexts": contexts, "checks": checks}),
            );
        } else {
            answers[1].3 = json!([{"type": "required_status_checks", "ruleset_id": 1,
                "parameters": {"required_status_checks": checks}}]);
        }
        answers
    }

    #[test]
    fn a_required_check_is_answered_only_by_the_app_it_is_bound_to() {
        let given = |id: u64, app: u64| app_check(id, app, "ci", "completed", Some("success"));
        let nobody = with(given(70, 7), &json!({"app": null}));
        let green = Decision::Final(CiVerdict::Green);
        let bound: &[(&str, Option<i64>)] = &[("ci", Some(7))];
        let two: &[(&str, Option<i64>)] = &[("ci", Some(7)), ("ci", Some(8))];
        for classic in [true, false] {
            for (required, rows, expected, missing) in [
                (bound, vec![given(70, 7)], &green, vec![]),
                (
                    bound,
                    vec![given(80, 8)],
                    &Decision::Wait,
                    vec!["ci (app 7)"],
                ),
                (
                    bound,
                    vec![nobody.clone()],
                    &Decision::Wait,
                    vec!["ci (app 7)"],
                ),
                (bound, vec![], &Decision::Wait, vec!["ci (app 7)"]),
                (two, vec![given(70, 7)], &Decision::Wait, vec!["ci (app 8)"]),
                (two, vec![given(70, 7), given(80, 8)], &green, vec![]),
                (&[("ci", None)], vec![given(80, 8)], &green, vec![]),
                (&[("ci", Some(-1))], vec![given(80, 8)], &green, vec![]),
            ] {
                let mut first = requiring(classic, required);
                first.push(("GET", CHECKS, 200, listed("check_runs", &json!(rows))));
                let (checks, _) = gate_of(first, &[], vec![]).expect("gate");
                assert_eq!(&decided(&checks), expected, "{classic} {required:?}");
                let unanswered = checks
                    .iter()
                    .filter(|check| check.state == CheckState::Missing);
                let unanswered: Vec<&str> = unanswered.map(|check| check.name.as_str()).collect();
                assert_eq!(unanswered, missing, "{classic} {required:?}");
            }
        }
    }

    #[test]
    fn a_status_answers_a_bound_requirement_through_its_creators_app() {
        let status = json!({"id": 3, "context": "ci", "state": "success"});
        for (kind, login, green) in [
            ("Bot", "app7", true),
            ("Bot", "app8", false),
            ("User", "app7", false),
        ] {
            let contexts = json!([{"context": "ci", "state": "SUCCESS",
                "creator": {"__typename": kind, "login": login}}]);
            let mut first = requiring(true, &[("ci", Some(7))]);
            first.extend([
                ("GET", STATUSES, 200, listed("statuses", &json!([status]))),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"repository": {"object": {"status": {"contexts": contexts}}}}}),
                ),
                ("GET", "/apps/app7", 200, json!({"id": 7})),
                ("GET", "/apps/app8", 200, json!({"id": 8})),
            ]);
            let (checks, _) = gate_of(first, &[], vec![]).expect("gate");
            let expected = if green {
                Decision::Final(CiVerdict::Green)
            } else {
                Decision::Wait
            };
            assert_eq!(decided(&checks), expected, "{kind} {login}");
        }
    }

    #[test]
    fn only_a_pending_check_shown_not_to_be_required_is_optional() {
        let rows = json!([app_check(90, 9, "scan", "in_progress", None)]);
        let gate = |mut first: Vec<Answer>| {
            first.push(("GET", CHECKS, 200, listed("check_runs", &rows)));
            let runs = [run_of(1, "in_progress", "")];
            let job = json!({"id": 10, "name": "a", "status": "in_progress"});
            gate_of(first, &runs, vec![(JOBS_1, json!([job]))])
        };
        let (checks, notes) = gate(unprotected()).expect("gate");
        let shown: Vec<Optional> = checks.iter().map(|check| check.optional).collect();
        assert_eq!(shown, [Optional::No, Optional::Proven], "never a job");
        assert!(notes.is_empty(), "{notes:?}");

        // An account refused the protection route goes by the branch's
        // summary, the rules and the check's own answer.
        let refused = |answer: Option<bool>| {
            let summary = json!({"protected": true, "protection": {"required_status_checks": {"contexts": [], "checks": []}}});
            let row = json!([{"databaseId": 90, "isRequired": answer}]);
            vec![
                (
                    "GET",
                    CLASSIC,
                    403,
                    json!({"message": "Resource not accessible"}),
                ),
                ("GET", "/repos/o/r/branches/main", 200, summary),
                ("GET", RULES, 200, json!([])),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"repository": {"object": {"statusCheckRollup": {"contexts": {
                        "pageInfo": {"hasNextPage": false}, "nodes": row}}}}}}),
                ),
            ]
        };
        for (answer, optional, required) in [
            (Some(false), Optional::Ordinary, false),
            (Some(true), Optional::No, true),
            (None, Optional::No, false),
        ] {
            let (checks, _) = gate(refused(answer)).expect("gate");
            let scan = checks.last().expect("scan");
            assert_eq!((scan.optional, scan.required), (optional, required));
        }
        let mut unread = refused(None);
        unread.pop();
        let (checks, notes) = gate(unread).expect("gate");
        assert_eq!(checks.last().expect("scan").optional, Optional::No);
        assert_eq!(notes.len(), 1, "{notes:?}");

        // A requirement that can't be read judges nothing.
        let mut garbled = requiring(true, &[("ci", Some(-7))]);
        assert!(gate(std::mem::take(&mut garbled)).is_err());
        let mut failing = unprotected();
        failing[0] = ("GET", CLASSIC, 200, json!({"checks": [{"app_id": 7}]}));
        assert!(gate(failing).is_err());
    }

    #[test]
    fn protection_and_rulesets_keep_the_app_a_check_is_bound_to() {
        let rows = json!([{"context": "ci", "app_id": 7}, {"context": "ci", "app_id": 8},
            {"context": "lint", "app_id": -1}]);
        let classic = |rows: &Value| {
            let value = json!({"enforce_admins": {"enabled": false},
                "required_status_checks": {"contexts": ["ci", "lint", "old"], "checks": rows}});
            classic_protection(&value, "").map(|read| read.checks)
        };
        let named = |checks: &[RequiredCheck]| -> Vec<String> {
            checks.iter().map(ToString::to_string).collect()
        };
        assert_eq!(
            named(&classic(&rows).expect("read")),
            ["ci (app 7)", "ci (app 8)", "lint", "old"]
        );
        assert_eq!(classic(&json!([{"context": "ci", "app_id": "x"}])), None);
        let details = BTreeMap::from([(5, json!({"name": "r"}))]);
        let ruleset = |app: Value| {
            let rule = json!({"type": "required_status_checks", "ruleset_id": 5, "parameters": {
                "required_status_checks": [{"context": "ci", "integration_id": app}]}});
            branch_rulesets(&[rule], &details)
        };
        let read = ruleset(json!(7)).expect("read");
        assert_eq!(named(&read[0].checks), ["ci (app 7)"]);
        assert_eq!(ruleset(json!("x")), None);
    }

    #[test]
    fn a_malformed_protection_answer_is_unreadable() {
        for value in [
            Value::Null,
            json!({}),
            json!("none"),
            json!(7),
            json!([]),
            json!({"checks": null, "contexts": null}),
            json!({"checks": {}}),
            json!({"contexts": "ci"}),
        ] {
            // The dedicated route.
            let mut first = unprotected();
            first[0] = ("GET", CLASSIC, 200, value.clone());
            assert!(gate_of(first, &[], vec![]).is_err(), "{value}");
            // The branch's summary and the whole protection, where null says
            // that no check is required.
            let unset = value.is_null();
            let summary =
                json!({"protected": true, "protection": {"required_status_checks": value}});
            let first = summarized(200, summary);
            assert_eq!(gate_of(first, &[], vec![]).is_ok(), unset, "{value}");
            let whole =
                json!({"enforce_admins": {"enabled": false}, "required_status_checks": value});
            let read = classic_protection(&whole, "");
            assert_eq!(read.is_some(), unset, "{value}");
        }
        for (summary, read) in [
            (json!({"protected": false}), true),
            (json!({"name": "main"}), false),
            (json!({"protected": true, "protection": "off"}), false),
            (json!([]), false),
        ] {
            let gate = gate_of(summarized(200, summary.clone()), &[], vec![]);
            assert_eq!(gate.is_ok(), read, "{summary}");
        }
        let none = json!({"enforce_admins": {"enabled": false}});
        assert_eq!(classic_protection(&none, "").expect("read").checks, []);
        assert_eq!(classic_checks(Some(&json!({"contexts": []}))), Some(vec![]));
    }

    /// The protection route refused, the branch's summary answered `status`
    /// and `summary`, and rulesets that require no check.
    fn summarized(status: u16, summary: Value) -> Vec<Answer> {
        let refusal = json!({"message": "Resource not accessible"});
        vec![
            ("GET", CLASSIC, 403, refusal),
            ("GET", "/repos/o/r/branches/main", status, summary),
            ("GET", RULES, 200, json!([])),
        ]
    }

    #[test]
    fn a_check_run_with_no_app_is_told_by_its_job_url_or_its_suite() {
        let runs = [
            run_of(2, "completed", "success"),
            with(
                run_of(1, "completed", "cancelled"),
                &json!({"check_suite_id": 901}),
            ),
        ];
        let nobody = |row: Value| with(row, &json!({"app": null}));
        let in_suite = |id: u64| {
            json!({"html_url": format!("https://github.com/o/r/runs/{id}"),
                "check_suite": {"id": 901}})
        };
        for (row, counted) in [
            (nobody(actions_check(1, 10, "old", "failure")), false),
            (nobody(actions_check(2, 19, "gate", "failure")), false),
            (
                with(
                    nobody(actions_check(1, 11, "old", "failure")),
                    &in_suite(11),
                ),
                false,
            ),
            (nobody(actions_check(3, 30, "other", "failure")), true),
            // Another app's is never an Actions run's.
            (
                with(
                    actions_check(1, 12, "old", "failure"),
                    &json!({"app": {"id": 9, "slug": "app9"}}),
                ),
                true,
            ),
            (
                with(
                    app_check(13, 9, "old", "completed", Some("failure")),
                    &in_suite(13),
                ),
                true,
            ),
        ] {
            let mut first = unprotected();
            let rows = listed("check_runs", &json!([row]));
            first.push(("GET", CHECKS, 200, rows));
            let jobs = vec![(JOBS_2, json!([job_of(20, "a", "success")]))];
            let (checks, _) = gate_of(first, &runs, jobs).expect("gate");
            let red = decided(&checks) == Decision::Final(CiVerdict::Red);
            assert_eq!((checks.len() == 2, red), (counted, counted), "{row}");
        }
    }

    #[test]
    fn an_earlier_attempt_s_gate_is_no_failure_while_the_rerun_goes_on() {
        let rerun = |status: &str| with(run_of(1, status, ""), &json!({"run_attempt": 2}));
        let retried = json!([{"id": 20, "name": "x", "status": "in_progress"}]);
        for (run, jobs) in [
            (rerun("in_progress"), retried),
            (rerun("queued"), json!([])),
        ] {
            let mut first = unprotected();
            let rows = json!([actions_check(1, 11, "gate", "failure")]);
            first.push(("GET", CHECKS, 200, listed("check_runs", &rows)));
            let (checks, _) = gate_of(first, &[run], vec![(JOBS_1, jobs)]).expect("gate");
            assert_eq!(checks.len(), 1, "{checks:?}");
            assert_eq!(decided(&checks), Decision::Wait);
        }
    }

    #[test]
    fn a_pending_check_of_an_app_no_requirement_takes_is_optional() {
        let scan = |id: u64, app: u64, status: &str, end: Option<&str>| {
            app_check(id, app, "scan", status, end)
        };
        let passed = scan(70, 7, "completed", Some("success"));
        let other = scan(80, 8, "in_progress", None);
        let nobody = with(other.clone(), &json!({"app": null}));
        for (required, pending, optional) in [
            (Some(7), other.clone(), Optional::Proven),
            (Some(7), nobody, Optional::No),
            (Some(8), other.clone(), Optional::No),
            (None, other, Optional::No),
        ] {
            let mut first = requiring(true, &[("scan", required)]);
            let rows = listed("check_runs", &json!([passed, pending]));
            first.push(("GET", CHECKS, 200, rows));
            let (checks, _) = gate_of(first, &[], vec![]).expect("gate");
            assert_eq!(checks[1].optional, optional, "{required:?} {pending}");
        }
    }

    #[test]
    fn a_status_named_like_a_check_run_s_id_keeps_its_own_answer() {
        let status = json!({"id": 3, "context": "check-90", "state": "pending"});
        let run = json!({"databaseId": 90, "isRequired": true});
        let context = json!({"context": "check-90", "isRequired": false});
        for nodes in [json!([run, context]), json!([context, run])] {
            let mut first = summarized(200, json!({"protected": false}));
            let check = app_check(90, 9, "scan", "in_progress", None);
            let contexts = json!({"pageInfo": {"hasNextPage": false}, "nodes": nodes});
            first.extend([
                ("GET", CHECKS, 200, listed("check_runs", &json!([check]))),
                ("GET", STATUSES, 200, listed("statuses", &json!([status]))),
                (
                    "POST",
                    "/graphql",
                    200,
                    json!({"data": {"repository": {"object": {"statusCheckRollup":
                        {"contexts": contexts}}}}}),
                ),
            ]);
            let (checks, _) = gate_of(first, &[], vec![]).expect("gate");
            let read: Vec<(&str, bool, Optional)> = checks
                .iter()
                .map(|check| (check.job.as_str(), check.required, check.optional))
                .collect();
            assert_eq!(
                read,
                [
                    ("check-90", true, Optional::No),
                    ("status-check-90", false, Optional::Ordinary),
                ]
            );
        }
    }

    #[test]
    fn post_merge_waives_a_check_only_where_something_shows_it_optional() {
        let summary = || json!({"protected": true, "protection": {"required_status_checks": {"contexts": []}}});
        let refusal = || json!({"message": "Resource not accessible"});
        let mut no_rules = summarized(200, summary());
        no_rules[2] = ("GET", RULES, 403, refusal());
        let mut nothing = summarized(403, refusal());
        nothing[2] = no_rules[2].clone();
        for (mut answers, optional) in [
            (unprotected(), Optional::Proven),
            (summarized(200, summary()), Optional::Ordinary),
            (summarized(403, refusal()), Optional::No),
            (no_rules, Optional::No),
            (nothing, Optional::No),
        ] {
            let rows = json!([app_check(90, 9, "scan", "in_progress", None)]);
            answers.push(("GET", CHECKS, 200, listed("check_runs", &rows)));
            answers.extend(head_answers(&[], vec![]));
            let read = async {
                let (service, _) = scripted(answers);
                let cancellation = crate::runtime::Cancellation::new();
                let forge = GitHubRunForge::new(&service, &cancellation);
                forge.default_branch_checks("o/r", "h1").await
            };
            let read = crate::runtime::LarchRuntime::new()
                .expect("runtime")
                .block_on(read)
                .expect("read");
            assert_eq!(read.checks.len(), 1);
            assert_eq!(read.checks[0].optional, optional);
        }
    }

    fn pushed(after: &str, at: &str) -> absence::Push {
        absence::Push {
            after: after.to_owned(),
            at: format!("2026-01-01T{at}Z"),
        }
    }

    #[test]
    fn earlier_heads_are_those_of_the_open_pr_and_its_target() {
        let pushes = [
            pushed("h4", "13:00:00"),
            pushed("h3", "12:00:00"),
            pushed("h2", "11:58:00"),
            pushed("h1", "10:00:00"),
            pushed("h0", "09:00:00"),
        ];
        let heads = |opened: &str, retargeted: Option<&str>| {
            let opened = format!("2026-01-01T{opened}Z");
            let retargeted = retargeted.map(|at| format!("2026-01-01T{at}Z"));
            absence::earlier_heads(&pushes, "h4", &opened, retargeted.as_deref())
                .into_iter()
                .map(|head| (head.sha, head.pushed, head.stood))
                .collect::<Vec<_>>()
        };
        let head = |sha: &str, pushed, stood| (sha.to_owned(), pushed, stood);
        let latest = [head("h3", true, true), head("h2", true, false)];
        // The PR was opened with `h1`; `h0` was replaced before.
        let opened = heads("10:30:00", None);
        assert_eq!(opened[..2], latest);
        assert_eq!(opened[2..], [head("h1", false, true)]);
        // `h3` was there when the target changed.
        assert_eq!(
            heads("10:30:00", Some("12:30:00")),
            [head("h3", false, true)]
        );
        assert_eq!(heads("10:30:00", Some("13:30:00")), []);
        assert_eq!(absence::earlier_heads(&pushes, "gone", "", None), []);
    }

    use larch_core::implement_epic::ci_absence::{Evidence, Expected, Unshown};

    type Answers = Vec<(&'static str, &'static str, u16, Value)>;

    /// The branch's pushes `h0` and `h1`, with nothing run at either.
    fn quiet_history() -> Answers {
        vec![
            (
                "GET",
                "/repos/o/r/activity",
                200,
                json!([
                    {"after": "h1", "timestamp": "2026-01-01T12:00:00Z", "activity_type": "push"},
                    {"after": "h0", "timestamp": "2026-01-01T11:00:00Z", "activity_type": "push"}
                ]),
            ),
            ("GET", "/repos/o/r/issues/5/events", 200, json!([])),
            (
                "GET",
                "/repos/o/r/actions/runs",
                200,
                listed("workflow_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                listed("check_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/status",
                200,
                listed("statuses", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/h0/check-runs",
                200,
                listed("check_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/actions/runs",
                200,
                listed("workflow_runs", &json!([])),
            ),
            (
                "GET",
                "/repos/o/r/commits/h0/status",
                200,
                listed("statuses", &json!([])),
            ),
        ]
    }

    /// What GitHub answers for PR 5 of `o/r` into `rel`, whose head `h1` has
    /// the workflow `text`: `first` before the usual answers.
    fn late_pr(first: Answers, text: &str) -> Answers {
        let own = json!({"full_name": "o/r", "default_branch": "main"});
        let pull = json!({"base": {"ref": "rel", "repo": own}, "head": {"ref": "fix", "sha": "h1", "repo": own},
            "created_at": "2026-01-01T10:00:00Z", "merge_commit_sha": "m1"});
        let tree = |path: &str, kind: &str, sha: &str| json!({"tree": [{"path": path, "type": kind, "mode": "1", "sha": sha}]});
        let mut answers = first;
        answers.extend([
            ("GET", "/repos/o/r/pulls/5", 200, pull.clone()),
            ("GET", "/repos/o/r/pulls/5", 200, pull),
            not_protected("/repos/o/r/branches/rel/protection/required_status_checks"),
            ("GET", "/repos/o/r/rules/branches/rel", 200, json!([])),
            (
                "GET",
                "/repos/o/r/pulls/5/files",
                200,
                json!([{"filename": "docs/a.md"}]),
            ),
            (
                "GET",
                "/repos/o/r/git/commits/m1",
                200,
                json!({"parents": [{"sha": "b1"}, {"sha": "h1"}]}),
            ),
            (
                "GET",
                "/repos/o/r/git/trees/m1",
                200,
                tree(".github", "tree", "t1"),
            ),
            (
                "GET",
                "/repos/o/r/git/trees/h1",
                200,
                tree(".github", "tree", "t1"),
            ),
            ("GET", "/repos/o/r/git/trees/main", 200, json!({"tree": []})),
            (
                "GET",
                "/repos/o/r/git/trees/t1",
                200,
                tree("workflows", "tree", "t2"),
            ),
            (
                "GET",
                "/repos/o/r/git/trees/t2",
                200,
                tree("ci.yml", "blob", "b9"),
            ),
            (
                "GET",
                "/repos/o/r/git/blobs/b9",
                200,
                json!({"encoding": "utf-8", "content": text}),
            ),
            (
                "GET",
                "/repos/o/r/git/trees/h0",
                200,
                tree(".github", "tree", "t1"),
            ),
        ]);
        answers.extend(quiet_history());
        answers
    }

    #[test]
    fn the_evidence_is_the_targets_and_the_workflows() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(late_evidence());
    }

    async fn late_evidence() {
        const RULES: &str = "/repos/o/r/rules/branches/rel";
        const CLASSIC: &str = "/repos/o/r/branches/rel/protection/required_status_checks";
        const PAID: &str =
            "Upgrade to GitHub Pro or make this repository public to enable this feature.";
        let cancellation = crate::runtime::Cancellation::new();
        let any = "on: pull_request\n";
        let checks = |what: &str| Expected::Checks(what.to_owned());
        let runs = checks("the workflow .github/workflows/ci.yml applies");
        let disabled = json!([{"path": ".github/workflows/ci.yml", "state": "disabled_manually"}]);
        let status = json!([{"id": 1, "context": "ext", "state": "success"}]);
        let quiet = Expected::Unsure {
            what: ".github/workflows/ci.yml".to_owned(),
            quiet: true,
        };
        let paid = || json!({"message": PAID});
        for (first, text, expected, (refused, unread)) in [
            (vec![], any, runs.clone(), (false, false)),
            (
                vec![],
                "on:\n  push:\n    branches: [main]\n",
                Expected::Nothing,
                (false, false),
            ),
            (
                vec![],
                "on:\n  pull_request:\n    paths: [src/**]\n",
                Expected::Nothing,
                (false, false),
            ),
            (
                vec![],
                "on:\n  pull_request:\n    branches: [main]\n",
                Expected::Nothing,
                (false, false),
            ),
            (vec![], "on: {pull_request: {}}\n", quiet, (false, false)),
            (
                vec![(
                    "GET",
                    "/repos/o/r/actions/permissions",
                    200,
                    json!({"enabled": false}),
                )],
                any,
                Expected::Nothing,
                (false, false),
            ),
            (
                vec![(
                    "GET",
                    "/repos/o/r/actions/workflows",
                    200,
                    listed("workflows", &disabled),
                )],
                any,
                Expected::Nothing,
                (false, false),
            ),
            (
                vec![(
                    "GET",
                    "/repos/o/r/commits/h0/status",
                    200,
                    listed("statuses", &status),
                )],
                "on: push\n",
                runs.clone(),
                (false, false),
            ),
            (
                vec![(
                    "GET",
                    "/repos/o/r/commits/h0/status",
                    200,
                    listed("statuses", &status),
                )],
                "on: schedule\n",
                checks("an earlier head had the check ext"),
                (false, false),
            ),
            // The summary and the rules stand in for a refused protection.
            (
                vec![
                    (
                        "GET",
                        CLASSIC,
                        403,
                        json!({"message": "Resource not accessible"}),
                    ),
                    (
                        "GET",
                        "/repos/o/r/branches/rel",
                        200,
                        json!({"protected": true, "protection": {"enabled": false}}),
                    ),
                ],
                any,
                runs.clone(),
                (true, false),
            ),
            (
                vec![(
                    "GET",
                    RULES,
                    403,
                    json!({"message": "Resource not accessible"}),
                )],
                any,
                Expected::Nothing,
                (true, true),
            ),
            // A plan with no protection requires nothing.
            (
                vec![("GET", CLASSIC, 403, paid()), ("GET", RULES, 403, paid())],
                any,
                runs.clone(),
                (false, false),
            ),
        ] {
            let (service, _) = scripted(late_pr(first, text));
            let forge = GitHubRunForge::new(&service, &cancellation);
            let evidence = forge.ci_evidence("o/r#5").await.expect("evidence");
            assert_eq!(evidence.expected, expected, "{text}");
            assert_eq!(evidence.target, "rel");
            let facts = (
                evidence.unshown.refused.is_some(),
                evidence.unshown.unread.is_some(),
            );
            assert_eq!(facts, (refused, unread), "{evidence:?}");
        }
        for (path, status) in [
            (CLASSIC, 502),
            (RULES, 500),
            (RULES, 200),
            ("/repos/o/r/activity", 502),
            ("/repos/o/r/commits/h1/status", 502),
        ] {
            let (service, _) = scripted(late_pr(vec![("GET", path, status, json!({}))], any));
            let forge = GitHubRunForge::new(&service, &cancellation);
            let read = forge.ci_evidence("o/r#5").await;
            assert!(read.is_err(), "{path} {status} is no evidence");
        }
    }

    /// The evidence of `o/r#5`, `first` answered before the usual reads.
    fn evidence_of(first: Answers, text: &str) -> Result<Evidence, Failure> {
        let read = async {
            let (service, _) = scripted(late_pr(first, text));
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            forge.ci_evidence("o/r#5").await
        };
        let runtime = crate::runtime::LarchRuntime::new().expect("runtime");
        runtime.block_on(read)
    }

    /// What [`evidence_of`] expects.
    fn expects(first: Answers, text: &str) -> Result<Expected, Failure> {
        evidence_of(first, text).map(|evidence| evidence.expected)
    }

    const UNSURE: &str = "on: {pull_request: {}}\n";
    const CI_FILE: &str = ".github/workflows/ci.yml";

    fn unsure_ci(quiet: bool) -> Expected {
        Expected::Unsure {
            what: CI_FILE.to_owned(),
            quiet,
        }
    }

    /// No run at `h1`, and at `h0` one of `path` for `event`.
    fn ran_before(event: &str, path: &str) -> Answers {
        const RUNS: &str = "/repos/o/r/actions/runs";
        let run = json!([{"id": 7, "status": "completed", "conclusion": "success", "event": event, "path": path}]);
        vec![
            ("GET", RUNS, 200, listed("workflow_runs", &json!([]))),
            ("GET", RUNS, 200, listed("workflow_runs", &run)),
        ]
    }

    #[test]
    fn a_requirement_the_evidence_finds_itself_is_expected() {
        const RULES: &str = "/repos/o/r/rules/branches/rel";
        let check = json!([{"type": "required_status_checks", "parameters": {"required_status_checks": [{"context": "build"}]}}]);
        let workflow =
            json!([{"type": "workflows", "parameters": {"workflows": [{"path": "w.yml"}]}}]);
        for (rules, what) in [
            (check, "rel requires build"),
            (workflow, "rel requires workflow w.yml"),
        ] {
            let read = expects(vec![("GET", RULES, 200, rules)], "on: schedule\n");
            assert_eq!(read.expect(what), Expected::Checks(what.to_owned()));
        }
    }

    #[test]
    fn a_malformed_rule_or_branch_summary_is_no_answer() {
        const CLASSIC: &str = "/repos/o/r/branches/rel/protection/required_status_checks";
        const RULES: &str = "/repos/o/r/rules/branches/rel";
        let no_path = json!([{"type": "workflows", "parameters": {"workflows": [{}]}}]);
        for rules in [json!([{}]), json!([{"type": ""}]), no_path] {
            let read = expects(vec![("GET", RULES, 200, rules)], "on: push\n");
            assert_eq!(read.expect_err("a rule").kind, FailureKind::Other);
        }
        for summary in [
            json!({}),
            json!({"protected": null}),
            json!({"protected": true}),
            json!({"protected": true, "protection": null}),
        ] {
            let refused = json!({"message": "Resource not accessible"});
            let first = vec![
                ("GET", CLASSIC, 403, refused),
                ("GET", "/repos/o/r/branches/rel", 200, summary),
            ];
            let read = expects(first, "on: push\n");
            assert_eq!(read.expect_err("a summary").kind, FailureKind::Other);
        }
        assert_eq!(
            producers::summary_checks(&json!({"protected": false})),
            Some(vec![])
        );
    }

    #[test]
    fn a_workflow_for_synchronize_applies_at_a_head_pushed_to_the_pr() {
        let text = "on:\n  pull_request:\n    types: [synchronize]\n";
        let applies = Expected::Checks(format!("the workflow {CI_FILE} applies"));
        assert_eq!(expects(vec![], text).expect("evidence"), applies);
        // The target changed after the push: no event of the new one brought
        // the head.
        let changed =
            json!([{"id": 1, "event": "base_ref_changed", "created_at": "2026-01-01T12:30:00Z"}]);
        let first = vec![("GET", "/repos/o/r/issues/5/events", 200, changed)];
        assert_eq!(expects(first, text).expect("evidence"), unsure_ci(false));
    }

    #[test]
    fn what_brought_the_head_is_told_by_its_push() {
        use larch_core::implement_epic::ci_absence::Activity;
        let pushes = [pushed("h1", "12:00:00"), pushed("h0", "09:00:00")];
        let brought = |head: &str, changed: Option<&str>| {
            let changed = changed.map(|at| format!("2026-01-01T{at}Z"));
            absence::brought(&pushes, head, "2026-01-01T10:00:00Z", changed.as_deref())
        };
        assert_eq!(brought("h1", None), Activity::Synchronize);
        assert_eq!(brought("h1", Some("11:00:00")), Activity::Synchronize);
        assert_eq!(brought("h1", Some("12:30:00")), Activity::Unknown);
        assert_eq!(brought("h0", None), Activity::Opened);
        assert_eq!(brought("gone", None), Activity::Unknown);
    }

    #[test]
    fn an_earlier_run_counts_for_its_event_and_file_only() {
        let ran = Expected::Checks(format!("the workflow {CI_FILE} ran at an earlier head"));
        let file = ".github/workflows/ci.yml@refs/pull/5/merge";
        for (event, want) in [
            ("pull_request", ran),
            ("workflow_dispatch", unsure_ci(true)),
        ] {
            let read = expects(ran_before(event, file), UNSURE);
            assert_eq!(read.expect("evidence"), want, "{event}");
        }
        // The file was another one, or not there, at the earlier head.
        for older in [
            json!({"tree": []}),
            json!({"tree": [{"path": ".github", "type": "tree", "mode": "1", "sha": "t8"}]}),
        ] {
            let mut first = ran_before("pull_request", file);
            let entry = |path: &str, kind: &str, sha: &str| json!({"tree": [{"path": path, "type": kind, "mode": "1", "sha": sha}]});
            first.extend([
                ("GET", "/repos/o/r/git/trees/h0", 200, older),
                (
                    "GET",
                    "/repos/o/r/git/trees/t8",
                    200,
                    entry("workflows", "tree", "t9"),
                ),
                (
                    "GET",
                    "/repos/o/r/git/trees/t9",
                    200,
                    entry("ci.yml", "blob", "b8"),
                ),
            ]);
            let read = expects(first, UNSURE);
            assert_eq!(read.expect("evidence"), unsure_ci(false));
        }
    }

    #[test]
    fn a_run_of_githubs_own_is_proof_from_a_head_pushed_to_the_pr() {
        let own = "dynamic/copilot/review";
        let read = expects(ran_before("dynamic", own), "on: schedule\n");
        let want = Expected::Checks(format!("an earlier head had the check {own}"));
        assert_eq!(read.expect("evidence"), want);
        // The PR was opened with `h0`.
        let repo = json!({"full_name": "o/r", "default_branch": "main"});
        let pull = json!({"base": {"ref": "rel", "repo": repo},
            "head": {"ref": "fix", "sha": "h1", "repo": repo},
            "created_at": "2026-01-01T11:00:01Z", "merge_commit_sha": "m1"});
        let mut first = ran_before("dynamic", own);
        first.push(("GET", "/repos/o/r/pulls/5", 200, pull));
        let read = expects(first, "on: schedule\n");
        let want = Expected::Unsure {
            what: own.to_owned(),
            quiet: false,
        };
        assert_eq!(read.expect("evidence"), want);
    }

    #[test]
    fn a_check_that_is_at_this_head_too_is_not_expected() {
        const HERE: &str = "/repos/o/r/commits/h1/status";
        const BEFORE: &str = "/repos/o/r/commits/h0/status";
        let status = |context: &str| {
            let row = json!([{"id": 1, "context": context, "state": "pending"}]);
            listed("statuses", &row)
        };
        let missing = Expected::Checks("an earlier head had the check ext".to_owned());
        for (here, want) in [("ext", Expected::Nothing), ("other", missing)] {
            let first = vec![
                ("GET", HERE, 200, status(here)),
                ("GET", BEFORE, 200, status("ext")),
            ];
            let read = expects(first, "on: schedule\n");
            assert_eq!(read.expect("evidence"), want, "{here}");
        }
    }

    /// Whatever its result, for the wait to see that its gate missed it.
    #[test]
    fn the_evidence_names_the_checks_at_its_head() {
        let failed = json!([{"id": 1, "context": "ext", "state": "failure"}]);
        let scan = json!([app_check(4, 7, "scan", "in_progress", None)]);
        let first = vec![
            (
                "GET",
                "/repos/o/r/commits/h1/status",
                200,
                listed("statuses", &failed),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                listed("check_runs", &scan),
            ),
        ];
        let read = evidence_of(first, "on: schedule\n").expect("evidence");
        assert_eq!(read.expected, Expected::Nothing);
        let present = [
            ("check-4".to_owned(), true),
            ("status-ext".to_owned(), false),
        ];
        assert_eq!(read.present, present.into());
        let read = evidence_of(vec![], "on: schedule\n").expect("evidence");
        assert!(read.present.is_empty(), "{read:?}");
    }

    #[test]
    fn a_pr_that_moves_while_its_evidence_is_read_gives_none() {
        for (head, target) in [("h2", "rel"), ("h1", "main")] {
            let repo = json!({"full_name": "o/r", "default_branch": "main"});
            let pull = |head: &str, target: &str| {
                json!({"base": {"ref": target, "repo": repo},
                "head": {"ref": "fix", "sha": head, "repo": repo},
                "created_at": "2026-01-01T10:00:00Z", "merge_commit_sha": "m1"})
            };
            let first = vec![
                ("GET", "/repos/o/r/pulls/5", 200, pull("h1", "rel")),
                ("GET", "/repos/o/r/pulls/5", 200, pull(head, target)),
            ];
            let read = evidence_of(first, "on: schedule\n");
            let why = read.expect_err("moved").to_string();
            assert!(why.contains("o/r#5 moved"), "{why}");
        }
    }

    #[test]
    fn an_earlier_run_whose_file_is_refused_is_unread() {
        let unread = format!("the file of {CI_FILE} at an earlier head can't be read");
        for (event, want) in [
            ("pull_request", Expected::Unread(unread)),
            ("workflow_dispatch", unsure_ci(false)),
        ] {
            let mut first = ran_before(event, CI_FILE);
            first.push(("GET", "/repos/o/r/git/trees/h0", 403, json!({})));
            let read = expects(first, UNSURE);
            assert_eq!(read.expect("evidence"), want, "{event}");
        }
    }

    #[test]
    fn a_refused_history_is_unread_unless_a_workflow_applies() {
        let unread = Expected::Unread("the earlier heads of o/r#5 can't be read".to_owned());
        let applies = Expected::Checks(format!("the workflow {CI_FILE} applies"));
        for route in ["/repos/o/r/activity", "/repos/o/r/issues/5/events"] {
            for (text, want) in [
                ("on: pull_request\n", &applies),
                (UNSURE, &unread),
                ("on: schedule\n", &unread),
            ] {
                let read = expects(vec![("GET", route, 403, json!({}))], text);
                assert_eq!(&read.expect("evidence"), want, "{route}: {text}");
            }
        }
    }

    #[test]
    fn a_failing_default_branch_keeps_no_pr_of_another_target() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(failing_default());
    }

    async fn failing_default() {
        const MAIN: &str = "/repos/o/r/branches/main/protection/required_status_checks";
        let cancellation = crate::runtime::Cancellation::new();
        let empty = |route, key: &str| ("GET", route, 200, listed(key, &json!([])));
        let repo = || {
            let repo = json!({"default_branch": "main", "allow_squash_merge": true});
            ("GET", "/repos/o/r", 200, repo)
        };
        let (service, _) = scripted(vec![
            repo(),
            repo(),
            ("GET", MAIN, 502, json!({})),
            (
                "GET",
                "/repos/o/r/pulls/5",
                200,
                json!({"base": {"ref": "rel"}}),
            ),
            not_protected("/repos/o/r/branches/rel/protection/required_status_checks"),
            ("GET", "/repos/o/r/rules/branches/rel", 200, json!([])),
            empty("/repos/o/r/commits/h1/check-runs", "check_runs"),
            empty("/repos/o/r/actions/runs", "workflow_runs"),
            empty("/repos/o/r/commits/h1/status", "statuses"),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let settings = forge.settings("o/r").await.expect("settings");
        assert_eq!(settings.default_branch, "main");
        let gate = forge.gating_ci("o/r#5", "h1").await.expect("gate");
        assert_eq!(gate, Gate::Absent(Unshown::default()));
        assert!(forge.requires_checks("o/r").await.is_err());
    }

    /// A required workflow stays missing beside a green or a pending check of
    /// another app, until it has a run itself.
    #[test]
    fn an_unrelated_check_does_not_hide_a_required_workflow() {
        let rules = |path: &str| {
            let rule =
                json!([{"type": "workflows", "parameters": {"workflows": [{"path": path}]}}]);
            let none = json!({"message": "Branch not protected"});
            vec![("GET", CLASSIC, 404, none), ("GET", RULES, 200, rule)]
        };
        let file = ".github/workflows/w.yml";
        for (status, conclusion) in [("completed", Some("success")), ("in_progress", None)] {
            let mut first = rules(file);
            let other = json!([app_check(1, 7, "scan", status, conclusion)]);
            first.push(("GET", CHECKS, 200, listed("check_runs", &other)));
            let (checks, _) = gate_of(first, &[], vec![]).expect("gate");
            let names: Vec<_> = checks.iter().map(|check| check.name.as_str()).collect();
            assert_eq!(names, ["scan", "workflow .github/workflows/w.yml"]);
            assert_eq!(checks[1].state, CheckState::Missing);
        }
        // Nor does a status that has the missing check's own name.
        let mut first = rules(file);
        let name = format!("workflow {file}");
        let named = json!([{"id": 1, "context": name, "state": "success"}]);
        let route = "/repos/o/r/commits/h1/status";
        first.push(("GET", route, 200, listed("statuses", &named)));
        let (checks, _) = gate_of(first, &[], vec![]).expect("gate");
        let states: Vec<_> = checks.iter().map(|check| check.state).collect();
        let passed = CheckState::Done(Conclusion::Success);
        assert_eq!(states, [passed, CheckState::Missing]);
        for (path, runs) in [
            (".github/workflows/w.yml@refs/heads/fix", true),
            ("o/rules/.github/workflows/w.yml@refs/heads/main", true),
            (".github/workflows/other.yml", false),
        ] {
            let required = producers::BranchRequired {
                workflows: vec![file.to_owned()],
                ..producers::BranchRequired::default()
            };
            let ran = [run_file(&json!({"path": path}))].into();
            assert_eq!(
                required.workflows_without(&ran).next().is_none(),
                runs,
                "{path}"
            );
        }
    }

    #[test]
    fn a_workflow_a_ruleset_requires_is_missing_until_something_runs() {
        crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(required_workflow());
    }

    async fn required_workflow() {
        let cancellation = crate::runtime::Cancellation::new();
        let rule = json!([{"type": "workflows", "parameters": {"workflows": [{"path": "w.yml"}]}}]);
        let empty = json!([]);
        let (service, _) = scripted(vec![
            (
                "GET",
                "/repos/o/r/pulls/5",
                200,
                json!({"base": {"ref": "rel"}}),
            ),
            not_protected("/repos/o/r/branches/rel/protection/required_status_checks"),
            ("GET", "/repos/o/r/rules/branches/rel", 200, rule),
            (
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                200,
                listed("check_runs", &empty),
            ),
            (
                "GET",
                "/repos/o/r/actions/runs",
                200,
                listed("workflow_runs", &empty),
            ),
            (
                "GET",
                "/repos/o/r/commits/h1/status",
                200,
                listed("statuses", &empty),
            ),
        ]);
        let forge = GitHubRunForge::new(&service, &cancellation);
        let gate = forge.gating_ci("o/r#5", "h1").await.expect("gate");
        let Gate::Ours { checks, .. } = gate else {
            panic!("a required workflow is no absence");
        };
        assert_eq!(checks[0].name, "workflow w.yml");
        assert!(ci::unobserved(&checks));
    }
}
