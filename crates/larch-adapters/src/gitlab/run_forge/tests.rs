#[cfg(test)]
pub(super) mod gitlab_run_forge_tests {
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
    fn default_branch_jobs_and_bridges_follow_the_stricter_rule() {
        let section = |kind: &str, name: &str| format!("section_{kind}:1700000000:{name}\r\x1b[0K");
        let stopped = format!(
            "{}Getting source from Git repository\nfatal: unable to access: Could not resolve host: h\n{}ERROR: Job failed: exit code 1\n",
            section("start", "get_sources"),
            section("end", "get_sources"),
        );
        let began = format!(
            "{}tests\n{}ERROR: Job failed: exit code 1\n",
            section("start", "step_script"),
            section("end", "step_script"),
        );
        let system = job("failed", Some("runner_system_failure"), false);
        assert_eq!(
            default_job_infra(&system, Some(&stopped)).as_deref(),
            Some("runner_system_failure")
        );
        assert_eq!(default_job_infra(&system, Some(&began)), None);
        assert_eq!(default_job_infra(&system, None), None);
        assert_eq!(default_job_infra(&system, Some("")), None);
        let unknown = format!(
            "{}{}ERROR: Job failed: exit code 1\n",
            section("start", "custom_setup"),
            section("end", "custom_setup"),
        );
        assert_eq!(default_job_infra(&system, Some(&unknown)), None);
        let timeout = job("failed", Some("stuck_or_timeout_failure"), false);
        assert_eq!(default_job_infra(&timeout, Some(&stopped)), None);
        assert_eq!(
            default_job_reason(&timeout, Some(&stopped)).as_deref(),
            Some("stuck_or_timeout_failure"),
            "a reason not retried is still shown"
        );
        assert_eq!(
            default_job_reason(&system, None).as_deref(),
            Some("runner_system_failure")
        );
        let script = job("failed", Some("script_failure"), false);
        assert_eq!(
            default_job_infra(&script, Some(&stopped)).as_deref(),
            Some("get_sources_failure")
        );
        assert_eq!(
            default_job_reason(&script, Some(&began)).as_deref(),
            Some("script_failure")
        );
        assert_eq!(default_job_reason(&job("failed", None, false), None), None);
        let bridge = |status: &str, allow_failure: bool| -> GitLabBridge {
            serde_json::from_value(serde_json::json!({
                "id": 8, "name": "deploy", "stage": "ship", "status": status,
                "allow_failure": allow_failure
            }))
            .expect("bridge")
        };
        let failed = bridge_check(&bridge("failed", false), "https://gl", "g/p");
        assert_eq!(failed.label(), "ship/deploy");
        assert_eq!(failed.state, CheckState::Done(Conclusion::Failure));
        assert!(failed.required);
        assert_eq!(failed.infra, None);
        assert_eq!(failed.url, "https://gl/g/p/-/jobs/8");
        let state = |status: &str, allow_failure: bool| {
            let check = bridge_check(&bridge(status, allow_failure), "", "");
            (check.state, check.required)
        };
        assert_eq!(
            state("failed", true),
            (CheckState::Done(Conclusion::Neutral), false)
        );
        assert_eq!(
            state("success", false),
            (CheckState::Done(Conclusion::Success), true)
        );
        assert_eq!(state("running", false), (CheckState::Running, true));
        assert_eq!(state("pending", false), (CheckState::Pending, true));
        assert_eq!(state("manual", false), (CheckState::WaitingApproval, true));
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
        assert_eq!(view.merge_base_head, None, "the diff refs name no head");
        assert_eq!((view.title.as_str(), view.description.as_str()), ("t", ""));
        assert!(!view.not_ready);
        let mut described = request.clone();
        described.description = Some("Why.".to_owned());
        described.diff_refs = Some(larch_core::gitlab::GitLabDiffRefs {
            base_sha: Some("base123".to_owned()),
            head_sha: Some("old5678".to_owned()),
            start_sha: None,
        });
        let view = change_view("g/p!4", &described);
        assert_eq!(view.description, "Why.");
        assert_eq!(
            view.merge_base_head.as_deref(),
            Some("old5678"),
            "the merge base is reported for the diff refs' head, which can lag"
        );
        // A merge GitLab is still carrying out (`locked`) reads as open.
        for (state, read) in [
            (GitLabState::Locked, ChangeState::Open),
            (GitLabState::Opened, ChangeState::Open),
            (GitLabState::Closed, ChangeState::Closed),
        ] {
            let mut other = request.clone();
            other.state = state.clone();
            let view = change_view("g/p!4", &other);
            assert_eq!(view.state, read, "{state:?}");
            assert_eq!(view.checking, state == GitLabState::Locked, "{state:?}");
        }
        // Just marked ready: the flag is off, the status not yet recomputed.
        let stale: GitLabMergeRequest = serde_json::from_value(serde_json::json!({
            "id": 1, "iid": 4, "project_id": 2, "title": "t", "state": "opened", "draft": false,
            "source_branch": "b", "target_branch": "main", "sha": "abc1234",
            "detailed_merge_status": "draft_status", "web_url": "https://gl/g/p/-/merge_requests/4"
        }))
        .expect("merge request");
        let view = change_view("g/p!4", &stale);
        assert!(!view.draft, "the flag is already off");
        assert!(view.not_ready, "the status still says draft");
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
    fn a_repository_file_s_content_decodes_or_is_refused() {
        use larch_core::gitlab::GitLabRepositoryFile;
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

    fn work_item(widget: bool, status: Option<&str>, labels: &[&str]) -> GitLabWorkItem {
        use larch_core::gitlab::{
            GitLabLabel, GitLabLabelId, GitLabStatus, GitLabStatusId, GitLabWorkItemId,
            GitLabWorkItemState, GitLabWorkItemType,
        };
        GitLabWorkItem {
            id: GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id"),
            iid: 1,
            title: "Item".to_owned(),
            state: GitLabWorkItemState::Closed,
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
            closed_at: None,
            confidential: false,
            work_item_type: GitLabWorkItemType::Issue,
            reference: None,
            description: Some(String::new()),
            has_status_widget: widget,
            status: status.map(|name| GitLabStatus {
                id: GitLabStatusId::parse("gid://gitlab/Status/1").expect("status id"),
                name: name.to_owned(),
            }),
            has_hierarchy_widget: false,
            parent: None,
            labels: Some(
                labels
                    .iter()
                    .map(|title| GitLabLabel {
                        id: GitLabLabelId::parse("gid://gitlab/ProjectLabel/1").expect("label id"),
                        title: (*title).to_owned(),
                    })
                    .collect(),
            ),
            evidence_gap: None,
        }
    }

    #[test]
    fn a_closure_names_only_what_the_status_widget_says() {
        for (widget, status, closed_as) in [
            (true, Some("Done"), Some(Resolution::Completed)),
            (true, Some("Won't do"), Some(Resolution::NotPlanned)),
            (true, Some("Duplicate"), Some(Resolution::Duplicate)),
            (true, Some("In progress"), None),
            (true, Some("Released"), None),
            (true, Some(" "), None),
            (true, None, None),
            (false, None, None),
        ] {
            let mut item = work_item(widget, status, &[]);
            item.closed_at = Some("2026-01-02T01:00:00+02:00".to_owned());
            let closure = work_item_closure(&item).expect("closed");
            assert!(!closure.open);
            assert_eq!(closure.closed_at, parse_utc("2026-01-01T23:00:00Z"));
            assert_eq!(closure.closed_as, closed_as, "{status:?}");
            item.state = GitLabWorkItemState::Open;
            let open = work_item_closure(&item).expect("open");
            assert_eq!(
                (open.open, open.closed_at, open.closed_as),
                (true, None, None)
            );
            item.state = GitLabWorkItemState::Other("LOCKED".to_owned());
            assert!(work_item_closure(&item).is_err());
        }
    }

    #[tokio::test]
    async fn a_closure_is_read_by_gitlabs_status_names_whatever_done_is_called_here() {
        use larch_test_support::IssueServiceStub;
        use serde_json::json;
        // The issue's number picks its status.
        let stub = IssueServiceStub::start_with_handler(|request| {
            let asked: Value = serde_json::from_slice(&request.body).expect("graphql body");
            let status = if asked["variables"]["iid"] == "8" {
                "Released"
            } else {
                "Done"
            };
            let body = json!({"data": {"namespace": {"workItem": {
                "id": "gid://gitlab/WorkItem/1", "iid": "7", "title": "T",
                "state": "CLOSED", "updatedAt": "2026-01-03T00:00:00Z",
                "closedAt": "2026-01-02T00:00:00Z", "workItemType": {"name": "Issue"},
                "widgets": [{"type": "STATUS", "status": {"id": "gid://gitlab/Status/1", "name": status}}]
            }}}});
            larch_test_support::HttpResponseBuilder::new(200)
                .header("content-type", "application/json")
                .expect("content type")
                .body(body.to_string())
                .build()
                .expect("response")
        })
        .expect("stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let lifecycle = GitLabLifecycleConfig::from_lookup(|name| {
            (name == "LARCH_GITLAB_STATUS_DONE").then(|| "Released".to_owned())
        })
        .expect("lifecycle");
        let forge = GitLabRunForge::new(&client, lifecycle, &cancellation);
        for (issue, closed_as) in [("g/p#7", Some(Resolution::Completed)), ("g/p#8", None)] {
            let closure = forge.issue_closure(issue).await.expect("closure");
            assert_eq!(closure.closed_as, closed_as, "{issue}");
            assert_eq!(closure.closed_at, parse_utc("2026-01-02T00:00:00Z"));
        }
    }

    /// #9793: a split's part is sought in the whole list or not at all, and
    /// a parent is compared by the epic's work item.
    #[tokio::test]
    async fn open_issues_are_read_whole_and_a_parent_by_its_work_item() {
        use larch_test_support::IssueServiceStub;
        use serde_json::json;
        let moved = std::sync::atomic::AtomicUsize::new(0);
        let stub = IssueServiceStub::start_with_handler(move |request| {
            let builder = larch_test_support::HttpResponseBuilder::new(200)
                .header("content-type", "application/json")
                .expect("content type");
            let (builder, body) = if request.method == "GET" {
                // Project `g/long` has a next page after each; `g/p` has two.
                // `g/moved` has two, and its #1 closes between them.
                let page = request
                    .path
                    .split(['?', '&'])
                    .find_map(|pair| pair.strip_prefix("page="))
                    .map_or(1, |page| page.parse::<u64>().expect("page"));
                let long = request.path.contains("long");
                let first = if long { page * 100 } else { page };
                let iids: Vec<u64> = if request.path.contains("moved") {
                    match moved.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                        0 => vec![1, 2],
                        2 => vec![2, 3],
                        _ => vec![4],
                    }
                } else {
                    (first..first + if long { 100 } else { 2 }).collect()
                };
                let rows: Vec<Value> = iids
                    .into_iter()
                    .map(|iid| {
                        json!({"id": iid, "iid": iid, "project_id": 4, "title": "The verb",
                            "state": "opened", "description": "B", "web_url": "u"})
                    })
                    .collect();
                let builder = if long || page == 1 {
                    builder
                        .header("x-next-page", &(page + 1).to_string())
                        .expect("next page")
                } else {
                    builder
                };
                (builder, json!(rows))
            } else {
                let asked: Value = serde_json::from_slice(&request.body).expect("graphql body");
                let variables = &asked["variables"];
                let iid = variables["iid"].as_str().expect("iid");
                let id = if variables["path"] == "g" { "90" } else { iid };
                let parent = match iid {
                    "5" => json!({"id": "gid://gitlab/WorkItem/90"}),
                    "6" => json!({"id": "gid://gitlab/WorkItem/91"}),
                    _ => Value::Null,
                };
                let widgets = if iid == "8" {
                    json!([])
                } else {
                    json!([{"type": "HIERARCHY", "parent": parent}])
                };
                (
                    builder,
                    json!({"data": {"namespace": {"workItem": {
                        "id": format!("gid://gitlab/WorkItem/{id}"), "iid": iid, "title": "T",
                        "state": "OPEN", "updatedAt": "2026-01-03T00:00:00Z",
                        "workItemType": {"name": "Issue"},
                        "widgets": widgets
                    }}}}),
                )
            };
            builder.body(body.to_string()).build().expect("response")
        })
        .expect("stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let lifecycle = GitLabLifecycleConfig::from_lookup(|_| None).expect("lifecycle");
        let forge = GitLabRunForge::new(&client, lifecycle, &cancellation);
        let issues = forge.open_issues("g/p").await.expect("whole");
        let references: Vec<&str> = issues
            .iter()
            .map(|issue| issue.reference.as_str())
            .collect();
        assert_eq!(references, ["g/p#1", "g/p#2", "g/p#3"]);
        assert!(issues[0].open && issues[0].body == "B");
        let cut = forge.open_issues("g/long").await.expect_err("cut");
        assert!(
            cut.detail.contains("more open issues than the 5000 read"),
            "{}",
            cut.detail
        );
        let skipped = forge.open_issues("g/moved").await.expect_err("skipped");
        assert!(
            skipped.detail.starts_with("g/moved#1 left the open issues"),
            "{}",
            skipped.detail
        );
        for (issue, parent) in [
            ("g/p#5", Parent::This),
            ("g/p#6", Parent::Other),
            ("g/p#7", Parent::None),
        ] {
            assert_eq!(forge.parent_of(issue, "g&1").await.expect("read"), parent);
        }
        // No hierarchy widget is no answer, not "no parent".
        assert!(forge.parent_of("g/p#8", "g&1").await.is_err());
    }

    /// A note holds the text GitHub's adapter would send (#9784): the stub
    /// takes only a body without the token.
    #[tokio::test]
    async fn a_note_is_posted_and_edited_redacted() {
        use larch_test_support::IssueServiceStub;
        use serde_json::json;
        let stub = IssueServiceStub::start_with_handler(|request| {
            let sent = String::from_utf8_lossy(request.body.as_ref()).into_owned();
            let (status, body) = if sent.contains("ghp_") || !sent.contains("see ") {
                (400, json!({"message": "private"}))
            } else {
                let author = json!({"id": 1, "username": "me"});
                (
                    200,
                    json!({"id": 9, "body": "see", "author": author,
                    "created_at": "2026-01-02T00:00:00Z", "system": false}),
                )
            };
            larch_test_support::HttpResponseBuilder::new(status)
                .header("content-type", "application/json")
                .expect("content type")
                .body(body.to_string())
                .build()
                .expect("response")
        })
        .expect("stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let text = format!("see ghp_{}", "a".repeat(24));
        for target in ["g/p#7", "g/p!8"] {
            assert_eq!(forge.post_comment(target, &text).await.as_deref(), Ok("9"));
        }
        assert_eq!(forge.edit_comment("g/p#7", "9", &text).await, Ok(()));
        let inline = "see -----BEGIN RSA PRIVATE KEY-----";
        let refused = forge
            .post_comment("g/p#7", inline)
            .await
            .expect_err("refused");
        assert_eq!(refused.kind, FailureKind::Rejected);
        assert!(!refused.to_string().contains("BEGIN"), "{refused}");
    }

    /// #9525: a refused note is told from one whose outcome is unknown.
    #[tokio::test]
    async fn a_failed_note_says_whether_it_was_refused() {
        use larch_test_support::IssueServiceStub;
        for (status, unknown) in [
            (400, false),
            (403, false),
            (404, false),
            (408, true),
            (422, false),
            (429, false),
            (500, true),
            (502, true),
            // It landed, and its answer can't be read.
            (201, true),
        ] {
            let stub = IssueServiceStub::start_with_handler(move |_| {
                larch_test_support::HttpResponseBuilder::new(status)
                    .header("content-type", "application/json")
                    .expect("content type")
                    .body("{\"message\": \"no\"}".to_owned())
                    .build()
                    .expect("response")
            })
            .expect("stub");
            let client = stub_client(stub.base_url()).await;
            let cancellation = crate::runtime::Cancellation::new();
            let forge =
                GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
            for target in ["g/p#7", "g/p!8"] {
                let failed = forge.post_comment(target, "text").await;
                let kind = failed.expect_err("failed").kind;
                let said = matches!(kind, FailureKind::Timeout | FailureKind::Other);
                assert_eq!(said, unknown, "{status}: {kind:?}");
            }
        }
    }

    #[tokio::test]
    async fn the_first_parent_listing_is_filtered_by_gitlab() {
        use larch_test_support::IssueServiceStub;
        use serde_json::json;
        let stub = IssueServiceStub::start_with_handler(|request| {
            let target = request.path.clone();
            let asked = ["first_parent=true", "ref_name=main", "since=2026-01-02T00%3A00%3A00Z", "until=2026-01-03T00%3A00%3A00Z"]
                .iter()
                .all(|pair| target.contains(pair));
            let (status, body) = if target.contains("/repository/commits") && asked {
                (200, json!([
                    {"id": "b2", "parent_ids": ["a1", "x"], "committed_date": "2026-01-02T10:00:00.000+00:00", "message": "two"},
                    {"id": "a1", "parent_ids": [], "committed_date": "2026-01-02T09:00:00.000+00:00"}
                ]))
            } else if target.contains("/repository/commits") {
                (400, json!({"message": target}))
            } else {
                (200, json!({"archived": true}))
            };
            larch_test_support::HttpResponseBuilder::new(status)
                .header("content-type", "application/json")
                .expect("content type")
                .body(body.to_string())
                .build()
                .expect("response")
        })
        .expect("stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let day = parse_utc("2026-01-02T00:00:00Z").expect("day");
        let commits = forge
            .first_parent_commits("g/p", "main", day, day + 86_400, 1)
            .await
            .expect("commits");
        assert_eq!(
            commits
                .iter()
                .map(|commit| commit.sha.as_str())
                .collect::<Vec<_>>(),
            ["a1", "b2"],
            "oldest first"
        );
        assert!(commits[0].parents.is_empty(), "a root");
        assert_eq!(commits[1].parents, ["a1", "x"]);
        assert_eq!(forge.repo_archived("g/p").await, Ok(Some(true)));
    }

    #[test]
    fn a_commit_without_its_parents_is_no_root() {
        use serde_json::{Value, json};
        let read = |parents: Option<Value>| {
            let mut row = json!({"id": "c1", "committed_date": "2026-01-02T00:00:00Z"});
            if let Some(parents) = parents {
                row["parent_ids"] = parents;
            }
            let commit = serde_json::from_value(row).expect("a commit");
            super::super::branch_commit(commit).map(|commit| commit.parents)
        };
        assert_eq!(read(Some(json!([]))), Ok(Vec::new()), "a root");
        for parents in [None, Some(Value::Null)] {
            let refused = read(parents.clone()).expect_err("no list of parents");
            assert_eq!(refused.kind, FailureKind::Other, "{parents:?}");
            assert!(
                refused.to_string().contains("no list of parents"),
                "{refused}"
            );
        }
    }

    #[tokio::test]
    async fn a_commit_is_read_with_every_path_it_changed() {
        use larch_test_support::IssueServiceStub;
        use serde_json::json;
        let stub = IssueServiceStub::start_with_handler(|request| {
            let target = request.path.clone();
            let changed = |old: &str, new: &str| {
                json!({"old_path": old, "new_path": new, "diff": "", "new_file": false,
                    "renamed_file": old != new, "deleted_file": false})
            };
            let mut next = "";
            let (status, body) = if target.contains("/commits/b2/diff") {
                let second = target.split(['?', '&']).any(|pair| pair == "page=2");
                if second {
                    (200, json!([changed("old", "new")]))
                } else {
                    next = "2";
                    (200, json!(vec![changed("same", "same"); 100]))
                }
            } else if target.contains("/commits/main") {
                (
                    200,
                    json!({"id": "b2", "parent_ids": ["a1"], "message": "two",
                    "committed_date": "2026-01-02T10:00:00.000+00:00"}),
                )
            } else {
                (404, json!({"message": "404 Commit Not Found"}))
            };
            larch_test_support::HttpResponseBuilder::new(status)
                .header("content-type", "application/json")
                .expect("content type")
                .header("x-next-page", next)
                .expect("next page")
                .body(body.to_string())
                .build()
                .expect("response")
        })
        .expect("stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let read = forge.read_commit("g/p", "main").await.expect("commit");
        assert_eq!(
            (read.commit.sha.as_str(), read.commit.parents.as_slice()),
            ("b2", &["a1".to_owned()][..])
        );
        assert_eq!(read.files.len(), 102);
        assert_eq!(read.files[99..], ["same", "old", "new"]);
        assert!(read.whole);
        let missing = forge.read_commit("g/p", "c3").await.expect_err("missing");
        assert_eq!(missing.kind, FailureKind::NotFound);
    }

    #[test]
    fn a_closed_issue_reads_how_it_was_closed_from_its_status_or_labels() {
        let lifecycle = GitLabLifecycleConfig::default();
        let read = |item: &GitLabWorkItem, open: bool| work_item_resolution(item, &lifecycle, open);
        for (status, closed, open) in [
            (
                Some("Done"),
                Some(Resolution::Completed),
                Some(Resolution::Completed),
            ),
            (Some("Won't do"), Some(Resolution::NotPlanned), None),
            (Some("Won\u{2019}t do"), Some(Resolution::NotPlanned), None),
            (Some("Duplicate"), Some(Resolution::Duplicate), None),
            (Some("To do"), Some(Resolution::Other), None),
            (None, Some(Resolution::Completed), None),
        ] {
            let item = work_item(true, status, &["larch::implementing"]);
            assert_eq!(read(&item, false), closed, "{status:?}");
            assert_eq!(read(&item, true), open, "{status:?}");
        }
        for (labels, closed, open) in [
            (
                &["larch::done"][..],
                Some(Resolution::Completed),
                Some(Resolution::Completed),
            ),
            (&["larch::implementing"][..], Some(Resolution::Other), None),
            (&["bug"][..], Some(Resolution::Completed), None),
        ] {
            let item = work_item(false, None, labels);
            assert_eq!(read(&item, false), closed, "{labels:?}");
            assert_eq!(read(&item, true), open, "{labels:?}");
        }
    }

    #[test]
    fn a_person_close_names_the_last_closer() {
        let events: Vec<GitLabStateEvent> = serde_json::from_value(serde_json::json!([
            {"id": 1, "state": "closed", "user": {"id": 2, "username": "bob"}},
            {"id": 2, "state": "reopened", "user": {"id": 3, "username": "ann"}},
            {"id": 3, "state": "closed", "user": {"id": 4, "username": "alice"}}
        ]))
        .expect("events");
        assert_eq!(closer_username(&events).as_deref(), Some("alice"));
        let anonymous: Vec<GitLabStateEvent> =
            serde_json::from_value(serde_json::json!([{"id": 1, "state": "closed"}]))
                .expect("events");
        assert_eq!(closer_username(&anonymous), None);
    }

    #[tokio::test]
    async fn an_approval_is_owed_while_approvals_are_left() {
        use crate::gitlab::GlabCredentialSource;
        use larch_core::{
            ExternalProcessRunner,
            gitlab::{GitLabHost, GitLabTransportPolicy},
        };
        use larch_test_support::{
            FakeProcessRunner, HttpResponseBuilder, IssueServiceStub, ProcessOutputBuilder,
        };
        use std::sync::Arc;
        let stub = IssueServiceStub::start_with_handler(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            let (status, body) = match path {
                "/api/v4/projects/g%2Fp/merge_requests/12/approvals" => {
                    (200, r#"{"approvals_left":1,"approved":false}"#)
                }
                "/api/v4/projects/g%2Fp/merge_requests/13/approvals" => {
                    (200, r#"{"approvals_left":0,"approved":true}"#)
                }
                "/api/v4/projects/g%2Fp/merge_requests/15/approvals" => {
                    (500, r#"{"message":"500 Internal Server Error"}"#)
                }
                _ => (404, r#"{"message":"404 Not found"}"#),
            };
            HttpResponseBuilder::new(status)
                .header("content-type", "application/json")
                .expect("content type")
                .body(body.to_owned())
                .build()
                .expect("response")
        })
        .expect("GitLab stub");
        let host = GitLabHost::parse("gitlab.example.com").expect("host");
        let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
            ProcessOutputBuilder::success()
                .stdout(b"glpat-approvals\n".to_vec())
                .build(),
        )]));
        let cwd = std::env::current_dir().expect("cwd");
        let client = GitLabClient::for_test(
            stub.base_url(),
            Box::new(GlabCredentialSource::new(runner, &cwd, host.clone())),
            GitLabTransportPolicy::for_host(host),
        )
        .await
        .expect("client");
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        assert!(forge.approval_owed("g/p!12").await.expect("owed"));
        assert!(!forge.approval_owed("g/p!13").await.expect("not owed"));
        assert!(
            !forge.approval_owed("g/p!14").await.expect("no endpoint"),
            "a missing approvals endpoint owes nothing"
        );
        assert!(
            forge.approval_owed("g/p!15").await.is_err(),
            "any other failed read is never \"not owed\""
        );
        stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn a_person_close_whose_name_read_fails_has_no_closer_name() {
        use crate::gitlab::GlabCredentialSource;
        use larch_core::{
            ExternalProcessRunner,
            gitlab::{GitLabHost, GitLabTransportPolicy},
        };
        use larch_test_support::{
            FakeProcessRunner, HttpResponse, HttpResponseBuilder, IssueServiceStub,
            ProcessOutputBuilder,
        };
        use serde_json::json;
        use std::sync::Arc;
        fn answer(status: u16, body: &Value) -> HttpResponse {
            HttpResponseBuilder::new(status)
                .header("content-type", "application/json")
                .expect("content type")
                .body(body.to_string())
                .build()
                .expect("response")
        }
        // The issue is closed by a person. The epic forge's own state-events
        // read sees that; the second read, for the closer's name, fails.
        let mut event_reads = 0;
        let stub = IssueServiceStub::start_with_handler(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            match path.strip_prefix("/api/v4/projects/g%2Fp").unwrap_or(path) {
                "" => answer(
                    200,
                    &json!({"id": 42, "path_with_namespace": "g/p", "merge_method": "merge",
                        "namespace": {"id": 3, "full_path": "g", "kind": "group"}}),
                ),
                "/issues/7" => answer(
                    200,
                    &json!({"id": 1007, "iid": 7, "project_id": 42, "title": "Fix",
                        "description": null, "state": "closed", "labels": [],
                        "web_url": "https://gitlab.example.com/g/p/-/issues/7"}),
                ),
                "/issues/7/resource_state_events" => {
                    event_reads += 1;
                    if event_reads == 1 {
                        answer(
                            200,
                            &json!([{"id": 1, "state": "closed",
                                "user": {"id": 4, "username": "alice"}}]),
                        )
                    } else {
                        answer(403, &json!({"message": "403 Forbidden"}))
                    }
                }
                _ => answer(404, &json!({"message": "404 Not found"})),
            }
        })
        .expect("GitLab stub");
        let host = GitLabHost::parse("gitlab.example.com").expect("host");
        let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
            ProcessOutputBuilder::success()
                .stdout(b"glpat-closer\n".to_vec())
                .build(),
        )]));
        let cwd = std::env::current_dir().expect("cwd");
        let client = GitLabClient::for_test(
            stub.base_url(),
            Box::new(GlabCredentialSource::new(runner, &cwd, host.clone())),
            GitLabTransportPolicy::for_host(host),
        )
        .await
        .expect("client");
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        assert_eq!(
            forge.closed_by("g/p#7").await.expect("best-effort name"),
            Some(Closer::Other(None))
        );
        let requests = stub.finish().expect("stub");
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.path.contains("/resource_state_events"))
                .count(),
            2,
            "the name read was tried"
        );
    }

    const SHA: &str = "feedfacefeedfacefeedfacefeedfacefeedface";

    pub(in super::super) fn json_answer(
        status: u16,
        body: &Value,
    ) -> larch_test_support::HttpResponse {
        larch_test_support::HttpResponseBuilder::new(status)
            .header("content-type", "application/json")
            .expect("content type")
            .body(body.to_string())
            .build()
            .expect("response")
    }

    /// The GitLab answers of the default-branch reads: a tag's pipeline and
    /// the branch's on one commit, the merge requests that hold it, diffs,
    /// and a job trace.
    fn default_branch_answer(
        request: &larch_test_support::StubRequest,
    ) -> larch_test_support::HttpResponse {
        use serde_json::json;
        let answer = json_answer;
        let trace = "section_start:1:get_sources\r\x1b[0Kfatal: unable to access: \
            Could not resolve host: h\nsection_end:1:get_sources\r\x1b[0K\nERROR: Job failed\n";
        let path = request.path.split('?').next().unwrap_or_default();
        let rest = path.strip_prefix("/api/v4/projects/g%2Fp").unwrap_or(path);
        match rest {
            // A tag named like the branch has a pipeline of its own on the
            // commit, newer than the branch's.
            "/pipelines" => answer(
                200,
                &json!([
                    {"id": 9, "sha": SHA, "ref": "main", "status": "failed", "source": "push"},
                    {"id": 7, "sha": SHA, "ref": "main", "status": "success", "source": "push"}
                ]),
            ),
            "/pipelines/9" => answer(
                200,
                &json!({"id": 9, "sha": SHA, "ref": "main", "status": "failed", "tag": true}),
            ),
            "/pipelines/7" => answer(
                200,
                &json!({"id": 7, "sha": SHA, "ref": "main", "status": "success", "tag": false}),
            ),
            "/repository/commits/feedfacefeedfacefeedfacefeedfacefeedface/merge_requests" => {
                answer(
                    200,
                    &json!([
                        {"iid": 3, "state": "merged", "target_branch": "other", "merge_commit_sha": SHA},
                        {"iid": 4, "state": "merged", "target_branch": "main", "sha": "0"},
                        {"iid": 5, "state": "merged", "target_branch": "main", "squash_commit_sha": SHA}
                    ]),
                )
            }
            "/merge_requests/5/diffs" => answer(
                200,
                &json!([{"old_path": ".gitmodules", "new_path": ".gitmodules",
                    "a_mode": "100644", "b_mode": "100644", "diff": "@@ -1 +1 @@\n-a\n+b\n"}]),
            ),
            "/repository/commits/0123/merge_requests" => answer(200, &json!([])),
            "/repository/commits/0123/diff" => answer(
                200,
                &json!([{"old_path": "big.yml", "new_path": "big.yml", "too_large": true}]),
            ),
            "/jobs/11/trace" => larch_test_support::HttpResponseBuilder::new(200)
                .header("content-type", "text/plain")
                .expect("content type")
                .body(trace.to_owned())
                .build()
                .expect("response"),
            _ => answer(404, &json!({"message": "404 Not found"})),
        }
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "one stub answers every read of the audit items"
    )]
    async fn a_groups_epics_their_editors_and_members_are_read() {
        use larch_test_support::IssueServiceStub;
        use serde_json::json;
        let user = |id: u64, name: &str| json!({"id": format!("gid://gitlab/User/{id}"), "username": name});
        let epic = move |iid: &str, reference: &str| {
            json!({"iid": iid, "title": "/audit: x", "state": "OPEN", "webUrl": "u",
                "reference": reference, "author": user(1, "ann"),
                "widgets": [{}, {"description": "B"}]})
        };
        let mut last_edits = 0;
        let stub = IssueServiceStub::start_with_handler(move |request| {
            let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
            let query = body["query"].as_str().unwrap_or_default();
            let data = if request.path.ends_with("/groups/g/members/all/2") {
                json!({"id": 2, "username": "bob", "access_level": 30})
            } else if query.contains("CREATED_DESC") {
                assert_eq!(body["variables"]["first"], 2);
                json!({"data": {"group": {"workItems": {
                    "pageInfo": {"hasNextPage": true, "endCursor": "c2"},
                    "nodes": [epic("9", "g&9"), epic("4", "g/sub&4")]}}}})
            } else if query.contains("descriptionVersion") {
                let note = |text: &str, version: serde_json::Value| {
                    json!({"id": "gid://gitlab/Note/1", "createdAt": "2026-01-01T00:00:00Z",
                        "body": text, "system": true, "author": user(2, "bob"),
                        "systemNoteMetadata": {"descriptionVersion": version}})
                };
                json!({"data": {"workItem": {"widgets": [{"discussions": {
                    "pageInfo": {"hasNextPage": false}, "nodes": [{"notes": {
                        "pageInfo": {"hasNextPage": false}, "nodes": [
                        note("marked the checklist item **x** as completed", json!({"id": "v"})),
                        note("added a label", json!(null))]}}]}}]}}})
            } else if query.contains("lastEditedBy { id username }") {
                last_edits += 1;
                let editor = if last_edits == 1 {
                    user(2, "bob")
                } else {
                    user(3, "eve")
                };
                json!({"data": {"workItem": {"widgets": [{},
                    {"lastEditedAt": "2026-01-02T00:00:00Z", "lastEditedBy": editor}]}}})
            } else if query.contains("NoteID") {
                let edited = body["variables"]["id"] == "gid://gitlab/Note/2";
                let at = edited.then_some("2026-01-02T00:00:00Z");
                json!({"data": {"note": {"author": user(1, "ann"), "lastEditedAt": at}}})
            } else if query.contains("workItem(iid") {
                json!({"data": {"namespace": {"workItem": {"id": "gid://gitlab/WorkItem/1",
                    "iid": "9", "title": "x", "state": "OPEN", "updatedAt": "2026-01-02T00:00:00Z",
                    "confidential": false, "reference": "g&9",
                    "workItemType": {"name": "Epic"}, "widgets": []}}}})
            } else {
                json!({"message": "404 Not found"})
            };
            let status = if data.get("message").is_some() {
                404
            } else {
                200
            };
            larch_test_support::HttpResponseBuilder::new(status)
                .header("content-type", "application/json")
                .expect("content type")
                .body(data.to_string())
                .build()
                .expect("response")
        })
        .expect("stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let page = forge
            .list_audit_items("g", "/audit: ", None, 2)
            .await
            .expect("page");
        assert_eq!(page.next.as_deref(), Some("c2"));
        assert_eq!(page.items.len(), 1, "a subgroup's epic is not the group's");
        assert_eq!(
            (
                page.items[0].reference.as_str(),
                page.items[0].body.as_str()
            ),
            ("g&9", "B")
        );
        let editors = forge.issue_editors("g&9").await.expect("editors");
        assert_eq!(editors.len(), 1, "a ticked task edits the description");
        assert!(
            forge.issue_editors("g&9").await.is_err(),
            "a last edit the history misses"
        );
        let tier = forge
            .destination_access("g", &editors[0])
            .await
            .expect("tier");
        assert_eq!(tier, AccessTier::Write);
        let stranger = page.items[0].author.clone().expect("author");
        let tier = forge
            .destination_access("g", &stranger)
            .await
            .expect("no member");
        assert_eq!(tier, AccessTier::None);
        let (author, none) = forge
            .comment_writers("g&9", "gid://gitlab/Note/1")
            .await
            .expect("note");
        assert_eq!((author.login.as_str(), none.len()), ("ann", 0));
        assert!(
            forge
                .comment_writers("g&9", "gid://gitlab/Note/2")
                .await
                .is_err()
        );
        drop(stub.finish());
    }

    /// A client of the GitLab stub at `base`.
    pub(in super::super) async fn stub_client(base: &str) -> GitLabClient {
        use crate::gitlab::GlabCredentialSource;
        use larch_core::{
            ExternalProcessRunner,
            gitlab::{GitLabHost, GitLabTransportPolicy},
        };
        use larch_test_support::{FakeProcessRunner, ProcessOutputBuilder};
        use std::sync::Arc;
        let host = GitLabHost::parse("gitlab.example.com").expect("host");
        let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
            ProcessOutputBuilder::success()
                .stdout(b"glpat-default\n".to_vec())
                .build(),
        )]));
        let cwd = std::env::current_dir().expect("cwd");
        GitLabClient::for_test(
            base,
            Box::new(GlabCredentialSource::new(runner, &cwd, host.clone())),
            GitLabTransportPolicy::for_host(host),
        )
        .await
        .expect("client")
    }

    #[tokio::test]
    async fn the_default_branch_reads_skip_a_tag_and_find_the_landed_change() {
        use larch_test_support::IssueServiceStub;
        let stub =
            IssueServiceStub::start_with_handler(default_branch_answer).expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let project = GitLabProjectPath::parse("g/p").expect("project");
        let pipeline = forge
            .default_branch_pipeline(&project, SHA, "main")
            .await
            .expect("read")
            .expect("the branch's pipeline");
        assert_eq!(
            pipeline.id, 7,
            "the tag's pipeline is never read for the verdict"
        );
        let files = forge.landed_files("g/p", SHA, "main").await.expect("files");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, ".gitmodules");
        assert_eq!(files[0].patch.as_deref(), Some("@@ -1 +1 @@\n-a\n+b\n"));
        let own = forge
            .landed_files("g/p", "0123", "main")
            .await
            .expect("files");
        assert_eq!(own.len(), 1);
        assert_eq!(
            (own[0].path.as_str(), own[0].patch.as_deref()),
            ("big.yml", None)
        );
        assert_eq!(
            forge
                .checkout_error("g/p", "11")
                .await
                .expect("trace")
                .as_deref(),
            Some("fatal: unable to access: Could not resolve host: h")
        );
        let requests = stub.finish().expect("stub");
        assert!(
            !requests
                .iter()
                .any(|request| request.path.contains("/merge_requests/3/")
                    || request.path.contains("/merge_requests/4/")),
            "only the change that landed the commit is read"
        );
    }
    fn text_answer(status: u16, body: &str) -> larch_test_support::HttpResponse {
        larch_test_support::HttpResponseBuilder::new(status)
            .header("content-type", "text/plain")
            .expect("content type")
            .body(body.to_owned())
            .build()
            .expect("response")
    }

    /// The GitLab answers of the default branch's jobs: pipeline 7, the
    /// branch's, with a job retried once, a failed job whose trace is
    /// gone, and two bridges; and pipeline 12, newer on the same commit and
    /// branch, whose failed job's trace read fails.
    fn default_jobs_answer(
        request: &larch_test_support::StubRequest,
    ) -> larch_test_support::HttpResponse {
        use serde_json::json;
        let answer = json_answer;
        let job = |id: u64, name: &str, status: &str, reason: Option<&str>| {
            json!({"id": id, "name": name, "stage": "ci", "status": status,
                "failure_reason": reason, "allow_failure": false})
        };
        let stopped = "section_start:1:get_sources\r\x1b[0Kfatal: unable to access: \
            Could not resolve host: h\nsection_end:1:get_sources\r\x1b[0K\nERROR: Job failed\n";
        let (path, query) = request
            .path
            .split_once('?')
            .unwrap_or((request.path.as_str(), ""));
        let rest = path.strip_prefix("/api/v4/projects/g%2Fp").unwrap_or(path);
        let retried = query.contains("include_retried=true");
        match rest {
            "/pipelines" => answer(
                200,
                &json!([
                    {"id": 12, "sha": SHA, "ref": "main", "status": "failed", "source": "schedule"},
                    {"id": 7, "sha": SHA, "ref": "main", "status": "running", "source": "push"}
                ]),
            ),
            "/pipelines/12" => answer(
                200,
                &json!({"id": 12, "sha": SHA, "ref": "main", "status": "failed", "tag": false}),
            ),
            "/pipelines/7" => answer(
                200,
                &json!({"id": 7, "sha": SHA, "ref": "main", "status": "running", "tag": false}),
            ),
            "/pipelines/12/jobs" => answer(
                200,
                &json!([job(21, "build", "failed", Some("runner_system_failure"))]),
            ),
            "/pipelines/7/jobs" if retried => answer(
                200,
                &json!([
                    job(31, "build", "failed", Some("runner_system_failure")),
                    job(30, "build", "failed", Some("runner_system_failure")),
                    job(32, "test", "success", None),
                    job(33, "lint", "failed", Some("script_failure"))
                ]),
            ),
            "/pipelines/7/jobs" => answer(
                200,
                &json!([
                    job(31, "build", "failed", Some("runner_system_failure")),
                    job(32, "test", "success", None),
                    job(33, "lint", "failed", Some("script_failure"))
                ]),
            ),
            "/pipelines/7/bridges" | "/pipelines/12/bridges" => answer(
                200,
                &json!([
                    {"id": 40, "name": "deploy", "stage": "ship", "status": "running"},
                    {"id": 41, "name": "notify", "stage": "ship", "status": "failed",
                        "failure_reason": "downstream_pipeline_creation_failed"}
                ]),
            ),
            "/jobs/31/trace" => text_answer(200, stopped),
            "/jobs/21/trace" => answer(502, &json!({"message": "502 Bad Gateway"})),
            _ => answer(404, &json!({"message": "404 Not found"})),
        }
    }

    #[tokio::test]
    async fn the_default_branch_jobs_bridges_and_retries_are_read_from_gitlab() {
        let stub = larch_test_support::IssueServiceStub::start_with_handler(default_jobs_answer)
            .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        let error = forge
            .default_ci("g/p", SHA, "main", None)
            .await
            .expect_err("a trace read that fails is no missing trace");
        assert_eq!(error.kind, FailureKind::Other);
        let ci = forge
            .default_ci("g/p", SHA, "main", Some("7"))
            .await
            .expect("read")
            .expect("the followed pipeline");
        assert_eq!(
            (ci.pipeline.as_str(), ci.status.as_str()),
            ("7", "running"),
            "the newer pipeline on the same commit and branch is not read"
        );
        assert_eq!(ci.retries.get("ci/build"), Some(&1));
        assert_eq!(ci.retries.get("ci/lint"), Some(&0));
        let by_job = |id: &str| {
            ci.checks
                .iter()
                .find(|check| check.job == id)
                .unwrap_or_else(|| panic!("check {id}"))
        };
        assert_eq!(ci.checks.len(), 5, "the latest jobs and both bridges");
        assert_eq!(
            by_job("31").infra.as_deref(),
            Some("runner_system_failure"),
            "a job its trace shows stopped before its script may be retried"
        );
        let lint = by_job("33");
        assert_eq!(lint.infra, None);
        assert_eq!(
            lint.cause.as_deref(),
            Some("script_failure"),
            "a trace GitLab no longer gives is no retry, and keeps its reason"
        );
        assert_eq!(by_job("40").state, CheckState::Running);
        let notify = by_job("41");
        assert_eq!(notify.state, CheckState::Done(Conclusion::Failure));
        assert_eq!(
            notify.cause.as_deref(),
            Some("downstream_pipeline_creation_failed")
        );
        assert_eq!(
            forge.checkout_error("g/p", "33").await.expect("gone"),
            None,
            "a trace GitLab no longer gives has no error line"
        );
        assert!(forge.checkout_error("g/p", "21").await.is_err());
        let requests = stub.finish().expect("stub");
        let lists = requests
            .iter()
            .filter(|request| {
                request
                    .path
                    .split('?')
                    .next()
                    .is_some_and(|path| path.ends_with("/pipelines"))
            })
            .count();
        assert_eq!(lists, 1, "a followed pipeline is read by its id alone");
    }

    const APPROVAL_HEAD: &str = "2222222222222222222222222222222222222222";

    /// One GitLab project's approval settings and MR `g/p!12` at
    /// [`APPROVAL_HEAD`], as the stub answers them.
    #[derive(Clone)]
    struct ApprovalCase {
        base: &'static str,
        rules: Value,
        trains: bool,
        approvals_left: u64,
        /// The MR's status before a recheck, and after it.
        status: (&'static str, &'static str),
        /// `approval_rules` answers 403 to every read.
        rules_fail: bool,
        /// The MR's GraphQL mergeability checks; `Null` fails the read.
        checks: Value,
        /// The head pipeline a project that requires one has; `None` when it
        /// requires none.
        pipeline: Option<Value>,
        /// The parents of the merged-results commit `merge1`; `Null` for none.
        parents: Value,
    }

    fn approval_case(base: &'static str, rules: Value) -> ApprovalCase {
        ApprovalCase {
            base,
            rules,
            trains: false,
            approvals_left: 1,
            status: ("not_approved", "not_approved"),
            rules_fail: false,
            checks: checks_with("SUCCESS", "INACTIVE"),
            pipeline: None,
            parents: Value::Null,
        }
    }

    /// GitLab's mergeability checks of an MR owing an approval, with the
    /// conflict check's status `conflict` and the rebase check's `rebase`.
    fn checks_with(conflict: &str, rebase: &str) -> Value {
        serde_json::json!([
            {"identifier": "NOT_APPROVED", "status": "FAILED"},
            {"identifier": "SECURITY_POLICY_VIOLATIONS", "status": "INACTIVE"},
            {"identifier": "NEED_REBASE", "status": rebase},
            {"identifier": "CONFLICT", "status": conflict}
        ])
    }

    fn approval_answer(
        case: &ApprovalCase,
        request: &larch_test_support::StubRequest,
    ) -> larch_test_support::HttpResponse {
        use serde_json::json;
        let answer = json_answer;
        let (path, query) = request
            .path
            .split_once('?')
            .unwrap_or((request.path.as_str(), ""));
        if path == "/api/v4/user" {
            return answer(200, &json!({"id": 5, "username": "run-bot"}));
        }
        if path == "/api/graphql" {
            if case.checks.is_null() {
                return answer(502, &json!({"message": "502 Bad Gateway"}));
            }
            return answer(
                200,
                &json!({"data": {"project": {"mergeRequest": {"mergeabilityChecks": case.checks}}}}),
            );
        }
        let rest = path.strip_prefix("/api/v4/projects/g%2Fp").unwrap_or(path);
        let status = if query.contains("with_merge_status_recheck=true") {
            case.status.1
        } else {
            case.status.0
        };
        match rest {
            "" => answer(
                200,
                &json!({"id": 42, "path_with_namespace": "g/p",
                "merge_method": "merge", "merge_trains_enabled": case.trains,
                "approvals_before_merge": 0,
                "only_allow_merge_if_pipeline_succeeds": case.pipeline.is_some()}),
            ),
            "/merge_requests/12" => answer(
                200,
                &json!({"id": 1012, "iid": 12,
                "project_id": 42, "title": "T", "state": "opened", "draft": false,
                "source_branch": "b", "target_branch": case.base, "sha": APPROVAL_HEAD,
                "detailed_merge_status": status, "web_url": "u",
                "blocking_discussions_resolved": true, "head_pipeline": case.pipeline}),
            ),
            "/repository/commits/merge1" => {
                answer(200, &json!({"id": "merge1", "parent_ids": case.parents}))
            }
            "/merge_requests/12/approvals" => answer(
                200,
                &json!({
                "approvals_left": case.approvals_left, "approved": case.approvals_left == 0}),
            ),
            "/merge_requests/12/approval_state" => answer(
                200,
                &json!({"approval_rules_overwritten": false, "rules": []}),
            ),
            "/merge_requests/12/reviewers" => answer(200, &json!([])),
            "/members/all/5" => answer(
                200,
                &json!({"id": 5, "username": "run-bot", "access_level": 40}),
            ),
            "/protected_branches" => answer(200, &json!([{"name": "main"}])),
            "/approval_rules" if case.rules_fail => {
                answer(403, &json!({"message": "403 Forbidden"}))
            }
            "/approval_rules" => answer(200, &case.rules),
            _ => answer(404, &json!({"message": "404 Not found"})),
        }
    }

    async fn gitlab_requirement(case: ApprovalCase) -> (String, Vec<String>) {
        watched_requirement(case, None).await
    }

    /// [`gitlab_requirement`], with a lift watch over `watch`'s state
    /// directory.
    async fn watched_requirement(
        case: ApprovalCase,
        watch: Option<LiftWatch>,
    ) -> (String, Vec<String>) {
        let stub = larch_test_support::IssueServiceStub::start_with_handler(move |request| {
            approval_answer(&case, request)
        })
        .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let mut forge =
            GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        if let Some(watch) = watch {
            forge = forge.with_lift_watch(watch);
        }
        forge.read_poll = Duration::ZERO;
        let target = ApprovalTarget::Change {
            change: "g/p!12",
            head: APPROVAL_HEAD,
            methods: &[],
        };
        let line = forge
            .approval_requirement(target)
            .await
            .expect("read")
            .to_string();
        let requests = stub.finish().expect("stub");
        (
            line,
            requests.into_iter().map(|request| request.path).collect(),
        )
    }

    #[tokio::test]
    async fn a_read_during_a_live_lift_puts_back_the_recorded_settings() {
        use larch_core::implement_epic::lift::{
            LiftPlace, LiftState, RecordedSetting, disk, lock_line, state_path,
        };
        use serde_json::json;
        // GitLab answers rule r lifted to 0, and no approval left.
        let lifted = json!([{"name": "r", "rule_type": "regular", "approvals_required": 0}]);
        let mut case = approval_case("main", lifted);
        case.approvals_left = 0;
        case.status = ("mergeable", "mergeable");
        let (line, _) = gitlab_requirement(case.clone()).await;
        assert_eq!(line, "none", "the live, lifted values owe nothing");
        let dir = tempfile::tempdir().expect("dir");
        let pid = std::process::id();
        let path = state_path(dir.path(), "127.0.0.1", 42, "20270115T080000Z", pid);
        let mut state = LiftState::new("127.0.0.1".into(), 42, 9, APPROVAL_HEAD.into(), pid);
        state.settings.push(RecordedSetting {
            name: "rule r".into(),
            original: "2".into(),
            lifted: "0".into(),
            rest: String::new(),
            mr_rule: false,
            outcome: None,
        });
        disk::write_state(&path, &state).expect("state");
        let lock = LiftPlace {
            host: "127.0.0.1".to_owned(),
            project_id: 42,
        }
        .lock(dir.path());
        std::fs::write(&lock, lock_line(pid, &path.display().to_string(), None)).expect("lock");
        let watch = |holds: fn(&str) -> bool| LiftWatch {
            dir: dir.path().to_path_buf(),
            holds,
        };
        let (line, _) = watched_requirement(
            case.clone(),
            Some(watch(|line| {
                line.starts_with(&std::process::id().to_string())
            })),
        )
        .await;
        assert_eq!(line, "lift rule r (2)");
        let (line, _) = watched_requirement(case, Some(watch(|_| false))).await;
        assert_eq!(
            line,
            format!("kept left lifted by an earlier run: {}", path.display())
        );
    }

    /// Only an MR that isn't there reads as not found: a target branch that
    /// is gone tells nothing of the open MR (#9788).
    #[tokio::test]
    async fn a_missing_target_is_no_missing_mr() {
        let case = approval_case("gone", serde_json::json!([]));
        let stub = larch_test_support::IssueServiceStub::start_with_handler(move |request| {
            approval_answer(&case, request)
        })
        .expect("GitLab stub");
        let client = stub_client(stub.base_url()).await;
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitLabRunForge::new(&client, GitLabLifecycleConfig::default(), &cancellation);
        for (change, kind) in [
            ("g/p!12", FailureKind::RelatedNotFound),
            ("g/p!99", FailureKind::NotFound),
        ] {
            let error = forge.read_change(change).await.expect_err(change);
            assert_eq!(error.kind, kind, "{error}");
        }
    }

    #[tokio::test]
    async fn a_stacked_mr_reads_its_own_target_branch() {
        use serde_json::json;
        let main_only = json!([{"name": "r", "rule_type": "regular", "approvals_required": 1,
            "protected_branches": [{"name": "main"}]}]);
        let mut case = approval_case("feat", main_only);
        case.approvals_left = 0;
        case.status = ("mergeable", "mergeable");
        let (line, paths) = gitlab_requirement(case).await;
        assert_eq!(line, "none");
        assert!(
            paths
                .iter()
                .filter(|path| path.contains("/repository/files/"))
                .all(|path| path.ends_with("ref=feat")),
            "only the MR's own target branch is read: {paths:?}"
        );
        let every_branch = json!([{"name": "r", "rule_type": "regular", "approvals_required": 1,
            "protected_branches": []}]);
        let (line, _) = gitlab_requirement(approval_case("feat", every_branch)).await;
        assert_eq!(line, "lift rule r (1)");
    }

    #[tokio::test]
    async fn a_required_pipeline_is_the_heads_by_the_gates_rule() {
        use serde_json::json;
        let merged = |iid: u64, status: &str| {
            json!({"id": 50, "sha": "merge1", "status": status, "project_id": 42,
                "ref": format!("refs/merge-requests/{iid}/merge")})
        };
        let own = json!([APPROVAL_HEAD, "tip"]);
        let ours = json!(["tip", APPROVAL_HEAD]);
        let at_head = json!({"id": 51, "sha": APPROVAL_HEAD, "ref": "b", "status": "running"});
        for (pipeline, parents, expected) in [
            (merged(12, "success"), &ours, "lift rule r (1)"),
            (merged(12, "failed"), &ours, "kept required pipeline failed"),
            (
                merged(12, "success"),
                &own,
                "kept required pipeline unresolved",
            ),
            (
                merged(12, "success"),
                &Value::Null,
                "kept required pipeline unresolved",
            ),
            (
                merged(13, "success"),
                &ours,
                "kept required pipeline unresolved",
            ),
            (at_head, &Value::Null, "kept required pipeline running"),
            (Value::Null, &Value::Null, "kept required pipeline missing"),
        ] {
            let rule = json!([{"name": "r", "rule_type": "regular", "approvals_required": 1}]);
            let mut case = approval_case("main", rule);
            case.pipeline = Some(pipeline.clone());
            case.parents = parents.clone();
            let (line, _) = gitlab_requirement(case).await;
            assert_eq!(line, expected, "{pipeline} {parents}");
        }
    }

    #[tokio::test]
    async fn a_required_merge_train_keeps_the_mr() {
        use serde_json::json;
        let rule = json!([{"name": "r", "rule_type": "regular", "approvals_required": 1}]);
        let mut case = approval_case("main", rule);
        case.trains = true;
        let (line, _) = gitlab_requirement(case).await;
        assert_eq!(line, "kept merge trains");
    }

    #[tokio::test]
    async fn a_failed_policy_read_keeps_the_mr_unreadable() {
        let mut case = approval_case("main", Value::Null);
        case.rules_fail = true;
        let (line, paths) = gitlab_requirement(case).await;
        assert_eq!(line, "kept unreadable: approval rules");
        assert_eq!(
            paths
                .iter()
                .filter(|path| path.contains("/approval_rules"))
                .count(),
            5,
            "tried 5 times"
        );
    }

    #[tokio::test]
    async fn a_merge_status_is_read_until_it_settles_and_names_its_gate() {
        use GitLabDetailedMergeStatus as S;
        let mut case = approval_case("main", serde_json::json!([]));
        case.status = ("checking", "checking");
        let (line, paths) = gitlab_requirement(case).await;
        assert_eq!(line, "kept unreadable: merge status");
        assert!(
            paths
                .iter()
                .filter(
                    |path| path.starts_with("/api/v4/projects/g%2Fp/merge_requests/12")
                        && !path.contains("/merge_requests/12/")
                )
                .count()
                >= 5,
            "tried 5 times: {paths:?}"
        );
        for left in [1, 0] {
            let mut case = approval_case("main", serde_json::json!([]));
            case.approvals_left = left;
            case.status = ("merge_request_blocked", "merge_request_blocked");
            let (line, _) = gitlab_requirement(case).await;
            assert_eq!(
                line, "kept merge status merge_request_blocked",
                "{left} left"
            );
        }
        assert_eq!(approval_merge_status(&S::Checking), None);
        assert_eq!(
            approval_merge_status(&S::NotApproved),
            Some(MergeStatus::Clear)
        );
        assert_eq!(
            approval_merge_status(&S::NeedRebase),
            Some(MergeStatus::Behind)
        );
        assert_eq!(
            approval_merge_status(&S::Other("new_gate".to_owned())),
            Some(MergeStatus::Other("new_gate".to_owned()))
        );
    }

    #[tokio::test]
    async fn not_approved_reads_the_checks_it_hides() {
        let rule =
            serde_json::json!([{"name": "r", "rule_type": "regular", "approvals_required": 1}]);
        for (checks, expected) in [
            (checks_with("SUCCESS", "INACTIVE"), "lift rule r (1)"),
            (checks_with("FAILED", "INACTIVE"), "kept conflict"),
            (checks_with("SUCCESS", "FAILED"), "kept behind its base"),
            (
                checks_with("CHECKING", "INACTIVE"),
                "kept unreadable: merge status",
            ),
            (Value::Null, "kept unreadable: merge status"),
        ] {
            let mut case = approval_case("main", rule.clone());
            case.checks = checks.clone();
            let (line, paths) = gitlab_requirement(case).await;
            assert_eq!(line, expected, "{checks}");
            if expected.contains("unreadable") {
                assert_eq!(
                    paths.iter().filter(|path| *path == "/api/graphql").count(),
                    5,
                    "tried 5 times"
                );
            }
        }
        let checks = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(identifier, status)| ((*identifier).to_owned(), (*status).to_owned()))
                .collect()
        };
        assert_eq!(
            checked_merge_status(&checks(&[
                ("NOT_APPROVED", "FAILED"),
                ("SECURITY_POLICY_PIPELINE_CHECK", "FAILED"),
                ("CONFLICT", "FAILED")
            ])),
            Ok(MergeStatus::Other(
                "security_policy_pipeline_check".to_owned()
            )),
            "the first failed check names it"
        );
        assert_eq!(
            checked_merge_status(&checks(&[
                ("DRAFT_STATUS", "FAILED"),
                ("CI_MUST_PASS", "FAILED"),
                ("LOCKED_PATHS", "WARNING")
            ])),
            Ok(MergeStatus::Clear),
            "gates read on their own"
        );
        assert_eq!(
            checked_merge_status(&checks(&[
                ("CI_MUST_PASS", "CHECKING"),
                ("CONFLICT", "FAILED")
            ])),
            Ok(MergeStatus::Conflict),
            "a check read on its own is skipped while still checking"
        );
        assert_eq!(
            checked_merge_status(&checks(&[("CONFLICT", "A_STATUS_NOT_YET_KNOWN")])),
            Ok(MergeStatus::Conflict),
            "a status not known is no success"
        );
    }

    #[tokio::test]
    async fn every_status_read_on_its_own_reads_the_checks_it_hides() {
        let rule =
            serde_json::json!([{"name": "r", "rule_type": "regular", "approvals_required": 1}]);
        let ci = |ci: &str, conflict: &str| {
            serde_json::json!([
                {"identifier": "NOT_APPROVED", "status": "FAILED"},
                {"identifier": "CI_MUST_PASS", "status": ci},
                {"identifier": "NEED_REBASE", "status": "INACTIVE"},
                {"identifier": "CONFLICT", "status": conflict}
            ])
        };
        // larch's own pipeline read finds none required, so only the checks
        // tell the conflict GitLab's `ci_must_pass` hides.
        for (status, checks, expected) in [
            ("ci_must_pass", ci("FAILED", "FAILED"), "kept conflict"),
            ("ci_must_pass", ci("FAILED", "SUCCESS"), "lift rule r (1)"),
            (
                "ci_still_running",
                ci("CHECKING", "SUCCESS"),
                "lift rule r (1)",
            ),
            (
                "discussions_not_resolved",
                ci("SUCCESS", "FAILED"),
                "kept conflict",
            ),
        ] {
            let mut case = approval_case("main", rule.clone());
            case.status = (status, status);
            case.checks = checks.clone();
            let (line, _) = gitlab_requirement(case).await;
            assert_eq!(line, expected, "{status} {checks}");
        }
        // `mergeable` hides nothing: no check is read.
        let mut case = approval_case("main", rule);
        case.status = ("mergeable", "mergeable");
        case.checks = Value::Null;
        let (line, paths) = gitlab_requirement(case).await;
        assert_eq!(line, "lift rule r (1)");
        assert!(
            !paths.iter().any(|path| path == "/api/graphql"),
            "{paths:?}"
        );
    }

    #[tokio::test]
    async fn a_stale_not_approved_is_rechecked_once_and_read_again() {
        let mut case = approval_case("main", serde_json::json!([]));
        case.approvals_left = 0;
        case.status = ("not_approved", "mergeable");
        let (line, paths) = gitlab_requirement(case).await;
        assert_eq!(line, "none");
        assert_eq!(
            paths
                .iter()
                .filter(|path| path.contains("with_merge_status_recheck=true"))
                .count(),
            1,
            "one recheck: {paths:?}"
        );
    }

    #[test]
    fn approval_answers_map() {
        use serde_json::json;
        let (protected, covering) = branch_protections(
            &[
                json!({"name": "main", "code_owner_approval_required": true}),
                json!({"name": "ma*", "inherited": true}),
                json!({"name": "other"}),
            ],
            "main",
        );
        assert!(protected);
        assert_eq!(covering.len(), 2);
        assert!(covering[0].code_owners && !covering[0].wildcard);
        assert!(covering[1].wildcard && covering[1].inherited);
        let rules = project_rules(&[json!({"name": "r", "rule_type": "any_approver",
            "approvals_required": 2, "applies_to_all_protected_branches": true,
            "contains_hidden_groups": true})])
        .expect("rules");
        assert_eq!(rules[0].kind, RuleKind::AnyApprover);
        assert!(rules[0].all_protected && rules[0].hidden_groups);
        assert_eq!(project_rules(&[json!({"name": "r"})]), None, "no count");
        let state = approval_state_rules(&json!({"rules": [
            {"name": "sec", "rule_type": "report_approver", "report_type": "scan_finding",
                "approvals_required": 1, "approved": false}
        ]}))
        .expect("state");
        assert_eq!(state[0].policy.as_deref(), Some("scan_finding"));
        assert_eq!(
            approval_state_rules(&json!({"rules": [{"name": "r", "approvals_required": 1}]})),
            None,
            "no Boolean approved"
        );
        assert_eq!(approval_state_rules(&json!({})), None, "no rules array");
    }
}
