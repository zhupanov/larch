//! Fake-server tests for the GitLab adapter. Every answer is written from
//! GitLab's REST v4 and GraphQL documentation.

#[cfg(test)]
mod gitlab_tests {
    use super::super::fake::{Exchange, FakeGitLab, Recorded};
    use super::super::*;
    use crate::runtime::{Cancellation, LarchRuntime};
    use larch_core::gitlab::{
        GitLabCiStatus, GitLabCloser, GitLabDetailedMergeStatus, GitLabHeadPipeline,
        GitLabIssueLinkType, GitLabMergeRequest, GitLabMergeStatusClass, GitLabNamespacePath,
        GitLabProjectPath, GitLabStateEventInput, GitLabStatusId, GitLabTransportPolicy,
        GitLabWorkItemId, GitLabWorkItemState, GitLabWorkItemType, GitLabWorkItemUpdate,
        fence_untrusted,
    };
    use larch_test_support::{FakeProcessRunner, NeverCancelled, ProcessOutputBuilder};
    use serde_json::json;

    const P: &str = "/api/v4/projects/group%2Fsub%2Fproject";
    const GQL: &str = "/api/graphql";

    fn host() -> GitLabHost {
        GitLabHost::parse("gitlab.example.com").expect("host")
    }

    fn policy() -> GitLabTransportPolicy {
        GitLabTransportPolicy::for_host(host())
    }

    fn project() -> GitLabProjectPath {
        GitLabProjectPath::parse("group/sub/project").expect("project")
    }

    fn tokens(values: &[&str]) -> Box<dyn GitLabCredentialSource> {
        let outputs: Vec<_> = values
            .iter()
            .map(|value| {
                Ok(ProcessOutputBuilder::success()
                    .stdout(format!("{value}\n").into_bytes())
                    .build())
            })
            .collect();
        let cwd = std::env::current_dir().expect("cwd");
        Box::new(GlabCredentialSource::new(
            Arc::new(FakeProcessRunner::new(outputs)),
            &cwd,
            host(),
        ))
    }

    struct Harness {
        runtime: LarchRuntime,
        fake: FakeGitLab,
        client: GitLabClient,
    }

    impl Harness {
        fn new(exchanges: Vec<Exchange>, token_values: &[&str]) -> Self {
            let runtime = LarchRuntime::new().expect("runtime");
            let fake = FakeGitLab::start(exchanges);
            let client = runtime
                .block_on(GitLabClient::for_test(
                    fake.base(),
                    tokens(token_values),
                    policy(),
                ))
                .expect("client");
            Self {
                runtime,
                fake,
                client,
            }
        }

        fn run<T>(&self, future: impl Future<Output = T>) -> T {
            self.runtime.block_on(future)
        }

        fn finish(self) -> Vec<Recorded> {
            self.fake.finish()
        }
    }

    fn merge_request_json(sha: &str, status: &str, merge_error: Option<&str>) -> String {
        let merge_error =
            merge_error.map_or_else(|| "null".to_owned(), |error| format!("\"{error}\""));
        format!(
            r#"{{"id":901,"iid":7,"project_id":42,"title":"Change","description":"Body","state":"opened",
            "draft":false,"source_branch":"feature","target_branch":"main","sha":"{sha}",
            "diff_refs":{{"base_sha":"base","head_sha":"{sha}","start_sha":"base"}},
            "detailed_merge_status":"{status}","head_pipeline":null,"merge_commit_sha":null,
            "squash_commit_sha":null,"merge_error":{merge_error},
            "web_url":"https://gitlab.example.com/group/sub/project/-/merge_requests/7"}}"#
        )
    }

    fn issue_json(iid: u64, state: &str) -> String {
        format!(
            r#"{{"id":{},"iid":{iid},"project_id":42,"title":"Issue {iid}","description":null,
            "state":"{state}","labels":["a","b"],
            "web_url":"https://gitlab.example.com/group/sub/project/-/issues/{iid}"}}"#,
            1000 + iid
        )
    }

    fn note_json(id: u64, body: &str) -> String {
        format!(
            r#"{{"id":{id},"body":"{body}","author":{{"id":1,"username":"ann"}},"system":false}}"#
        )
    }

    fn error_kind<T: std::fmt::Debug>(result: Result<T, GitLabError>) -> GitLabErrorKind {
        result.expect_err("operation must fail").kind()
    }

    #[test]
    fn connect_with_glab_fails_before_network_without_a_login() {
        let runtime = LarchRuntime::new().expect("runtime");
        let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
            ProcessOutputBuilder::success()
                .stdout(b"\n".to_vec())
                .build(),
        )]));
        let cwd = std::env::current_dir().expect("cwd");
        let error = runtime
            .block_on(GitLabClient::connect_with_glab(
                runner,
                &cwd,
                policy(),
                &NeverCancelled,
            ))
            .err()
            .expect("an empty glab token must fail");
        assert_eq!(error.kind(), GitLabErrorKind::Credential);
        assert!(error.is_credential());
        assert!(
            error
                .to_string()
                .contains("glab auth login --hostname gitlab.example.com")
        );
    }

    #[test]
    fn version_check_rejects_instances_older_than_18_1() {
        let harness = Harness::new(
            vec![
                Exchange::new("GET", "/api/v4/version", 200, r#"{"version":"18.0.2-ee"}"#),
                Exchange::new("GET", "/api/v4/version", 200, r#"{"version":"18.4.1-ee"}"#),
                Exchange::new("GET", "/api/v4/version", 200, r#"{"version":"nonsense"}"#),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let old = harness.run(client.require_supported_version(&NeverCancelled));
        let error = old.expect_err("18.0 is unsupported");
        assert_eq!(error.kind(), GitLabErrorKind::UnsupportedVersion);
        assert!(error.to_string().contains("18.1"));
        let version = harness
            .run(client.require_supported_version(&NeverCancelled))
            .expect("18.4 is supported");
        assert_eq!((version.major, version.minor), (18, 4));
        assert_eq!(
            error_kind(harness.run(client.require_supported_version(&NeverCancelled))),
            GitLabErrorKind::MalformedResponse
        );
        assert_eq!(client.policy().host().name(), "gitlab.example.com");
        harness.finish();
    }

    #[test]
    fn requests_carry_a_bearer_token_and_errors_redact_it() {
        let issue_path = format!("{P}/issues/3");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    &issue_path,
                    404,
                    r#"{"message":"404 Project Not Found"}"#,
                ),
                Exchange::new(
                    "GET",
                    &issue_path,
                    500,
                    r#"{"message":"echo glpat-secret"}"#,
                ),
                Exchange::new("GET", &issue_path, 200, "not json"),
            ],
            &["glpat-secret"],
        );
        let client = &harness.client;
        let error = harness
            .run(client.issue(&project(), 3, &NeverCancelled))
            .expect_err("404");
        assert_eq!(error.kind(), GitLabErrorKind::NotFoundOrNoAccess);
        assert!(error.to_string().contains("not found or no access"));
        let error = harness
            .run(client.issue(&project(), 3, &NeverCancelled))
            .expect_err("500");
        assert_eq!(error.kind(), GitLabErrorKind::Transport);
        assert!(!error.to_string().contains("glpat-secret"));
        assert!(!client.redact("token glpat-secret").contains("glpat-secret"));
        assert_eq!(
            error_kind(harness.run(client.issue(&project(), 3, &NeverCancelled))),
            GitLabErrorKind::MalformedResponse
        );
        let recorded = harness.finish();
        assert!(
            recorded
                .iter()
                .all(|request| request.authorization.as_deref() == Some("Bearer glpat-secret"))
        );
    }

    #[test]
    fn unauthorized_rereads_the_token_and_retries_only_when_it_changed() {
        let issue_path = format!("{P}/issues/3");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &issue_path, 401, r#"{"message":"401 Unauthorized"}"#),
                Exchange::new("GET", &issue_path, 200, &issue_json(3, "opened")),
            ],
            &["glpat-old", "glpat-new"],
        );
        let issue = harness
            .run(harness.client.issue(&project(), 3, &NeverCancelled))
            .expect("retry with the refreshed token");
        assert_eq!(issue.iid, 3);
        assert!(!harness.client.redact("glpat-new").contains("glpat-new"));
        let recorded = harness.finish();
        assert_eq!(
            recorded[0].authorization.as_deref(),
            Some("Bearer glpat-old")
        );
        assert_eq!(
            recorded[1].authorization.as_deref(),
            Some("Bearer glpat-new")
        );
    }

    #[test]
    fn unauthorized_with_an_unchanged_token_checks_the_user_first() {
        let issue_path = format!("{P}/issues/3");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &issue_path, 401, "{}"),
                Exchange::new("GET", "/api/v4/user", 401, "{}"),
                Exchange::new("GET", &issue_path, 401, "{}"),
                Exchange::new("GET", "/api/v4/user", 200, r#"{"id":1,"username":"ann"}"#),
                Exchange::new("GET", &issue_path, 401, "{}"),
                Exchange::new("GET", "/api/v4/user", 503, "{}"),
            ],
            &["glpat-one", "glpat-one", "glpat-one", "glpat-one"],
        );
        let client = &harness.client;
        let error = harness
            .run(client.issue(&project(), 3, &NeverCancelled))
            .expect_err("a rejected token");
        assert_eq!(error.kind(), GitLabErrorKind::Credential);
        assert!(
            error
                .to_string()
                .contains("glab auth login --hostname gitlab.example.com")
        );
        assert_eq!(
            error_kind(harness.run(client.issue(&project(), 3, &NeverCancelled))),
            GitLabErrorKind::NoPermission
        );
        assert_eq!(
            error_kind(harness.run(client.issue(&project(), 3, &NeverCancelled))),
            GitLabErrorKind::Transport
        );
        harness.finish();
    }

    #[test]
    fn merge_answers_map_to_typed_errors() {
        let merge = format!("{P}/merge_requests/7/merge");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "PUT",
                    &merge,
                    200,
                    &merge_request_json("head", "not_open", None),
                ),
                Exchange::new("PUT", &merge, 401, r#"{"message":"401 Unauthorized"}"#),
                Exchange::new("GET", "/api/v4/user", 200, r#"{"id":1,"username":"ann"}"#),
                Exchange::new(
                    "PUT",
                    &merge,
                    405,
                    r#"{"message":"405 Method Not Allowed"}"#,
                ),
                Exchange::new(
                    "PUT",
                    &merge,
                    409,
                    r#"{"message":"SHA does not match HEAD"}"#,
                ),
                Exchange::new(
                    "PUT",
                    &merge,
                    422,
                    r#"{"message":"Branch cannot be merged"}"#,
                ),
                Exchange::new("PUT", &merge, 400, r#"{"message":"sha is missing"}"#),
                Exchange::new("PUT", &merge, 404, "{}"),
            ],
            &["glpat-one", "glpat-one"],
        );
        let client = &harness.client;
        let options = GitLabMergeOptions {
            sha: "head".to_owned(),
            squash: Some(true),
            should_remove_source_branch: Some(true),
            auto_merge: true,
        };
        let merged = harness
            .run(client.merge_merge_request(&project(), 7, &options, &NeverCancelled))
            .expect("merged");
        assert_eq!(merged.iid, 7);
        for expected in [
            GitLabErrorKind::NoPermission,
            GitLabErrorKind::NotMergeable,
            GitLabErrorKind::HeadMismatch,
            GitLabErrorKind::MergeFailed,
            GitLabErrorKind::InvalidInput,
            GitLabErrorKind::NotFoundOrNoAccess,
        ] {
            assert_eq!(
                error_kind(harness.run(client.merge_merge_request(
                    &project(),
                    7,
                    &options,
                    &NeverCancelled
                ))),
                expected
            );
        }
        let missing_sha = GitLabMergeOptions::default();
        assert_eq!(
            error_kind(harness.run(client.merge_merge_request(
                &project(),
                7,
                &missing_sha,
                &NeverCancelled
            ))),
            GitLabErrorKind::InvalidInput
        );
        let recorded = harness.finish();
        let body: Value = serde_json::from_str(&recorded[0].body).expect("merge body");
        assert_eq!(
            body,
            json!({"sha":"head","squash":true,"should_remove_source_branch":true,"auto_merge":true})
        );
    }

    #[test]
    fn insufficient_scope_is_a_credential_error_naming_the_scope() {
        let issues = format!("{P}/issues");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    &issues,
                    403,
                    r#"{"error":"insufficient_scope","error_description":"The request requires higher privileges than provided by the access token.","scope":"api"}"#,
                ),
                Exchange::new("POST", &issues, 403, "{}").header(
                    "WWW-Authenticate",
                    r#"Bearer realm="", error="insufficient_scope", scope="write_repository""#,
                ),
                Exchange::new("POST", &issues, 403, r#"{"message":"403 Forbidden"}"#),
            ],
            &["glpat-one"],
        );
        let create = GitLabIssueCreate {
            title: "Title".to_owned(),
            ..GitLabIssueCreate::default()
        };
        let client = &harness.client;
        let error = harness
            .run(client.create_issue(&project(), &create, &NeverCancelled))
            .expect_err("scope");
        assert_eq!(error.kind(), GitLabErrorKind::InsufficientScope);
        assert!(error.is_credential());
        assert!(error.to_string().contains("`api` scope"));
        assert!(error.to_string().contains("glab auth login --hostname"));
        let error = harness
            .run(client.create_issue(&project(), &create, &NeverCancelled))
            .expect_err("scope from header");
        assert!(error.to_string().contains("`write_repository` scope"));
        assert_eq!(
            error_kind(harness.run(client.create_issue(&project(), &create, &NeverCancelled))),
            GitLabErrorKind::NoPermission
        );
        harness.finish();
    }

    #[test]
    fn rate_limited_reads_back_off_and_writes_report_retry_after() {
        let issue_path = format!("{P}/issues/3");
        let notes = format!("{P}/issues/3/notes");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &issue_path, 429, "{}").header("Retry-After", "0"),
                Exchange::new("GET", &issue_path, 200, &issue_json(3, "opened")),
                Exchange::new("POST", &notes, 429, r#"{"message":"Retry later"}"#)
                    .header("Retry-After", "7"),
                Exchange::new("GET", &issue_path, 429, "{}").header("Retry-After", "3600"),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        harness
            .run(client.issue(&project(), 3, &NeverCancelled))
            .expect("the read is retried");
        let error = harness
            .run(client.create_issue_note(&project(), 3, "hello", &NeverCancelled))
            .expect_err("a write is not retried");
        assert_eq!(error.kind(), GitLabErrorKind::RateLimited);
        assert_eq!(error.retry_after(), Some(Duration::from_secs(7)));
        let error = harness
            .run(client.issue(&project(), 3, &NeverCancelled))
            .expect_err("a wait beyond the cap fails");
        assert_eq!(error.kind(), GitLabErrorKind::RateLimited);
        assert_eq!(error.retry_after(), Some(Duration::from_secs(3600)));
        harness.finish();
    }

    #[test]
    fn unjudged_comments_read_no_membership() {
        use larch_core::implement_epic::forge::RunForge;
        let notes = format!("{P}/issues/3/notes?sort=asc&per_page=100");
        let two = format!("[{},{}]", note_json(1, "one"), note_json(2, "two"));
        let member = || {
            Exchange::new(
                "GET",
                &format!("{P}/members/all/1"),
                200,
                r#"{"id":1,"username":"ann","access_level":30}"#,
            )
        };
        // The harness takes these requests and no other: the unjudged read
        // makes one, and the judged one a membership read for each note.
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &notes, 200, &two),
                Exchange::new("GET", &notes, 200, &two),
                member(),
                member(),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let forge: &dyn RunForge = &forge;
        let unjudged = harness.run(forge.unjudged_comments("group/sub/project#3"));
        let mut unjudged = unjudged.expect("unjudged");
        assert!(unjudged.iter().all(|comment| !comment.trusted));
        let judged = harness.run(forge.comments("group/sub/project#3"));
        for comment in &mut unjudged {
            comment.trusted = true;
        }
        assert_eq!(judged.expect("judged"), unjudged);
        harness.finish();
    }

    #[test]
    fn paged_reads_follow_link_and_next_page_headers_on_one_origin() {
        let notes = format!("{P}/issues/3/notes");
        let first = format!("{notes}?sort=asc&per_page=100");
        let second = format!("{notes}?sort=asc&per_page=100&page=2");
        let third = format!("{notes}?sort=asc&per_page=100&page=3");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &first, 200, &format!("[{}]", note_json(1, "one"))).header(
                    "Link",
                    &format!(r#"<@BASE@{second}>; rel="next", <@BASE@{first}>; rel="first""#),
                ),
                Exchange::new("GET", &second, 200, &format!("[{}]", note_json(2, "two")))
                    .header("X-Next-Page", "3"),
                Exchange::new("GET", &third, 200, &format!("[{}]", note_json(3, "three")))
                    .header("X-Next-Page", ""),
                Exchange::new("GET", &first, 200, "[]").header(
                    "Link",
                    r#"<https://elsewhere.example/api/v4/x>; rel="next""#,
                ),
                Exchange::new("GET", &first, 200, "[]").header("X-Next-Page", "abc"),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let notes = harness
            .run(client.issue_notes(&project(), 3, &NeverCancelled))
            .expect("three pages");
        assert_eq!(
            notes
                .iter()
                .map(|note| note.body.as_str())
                .collect::<Vec<_>>(),
            ["one", "two", "three"]
        );
        assert_eq!(
            error_kind(harness.run(client.issue_notes(&project(), 3, &NeverCancelled))),
            GitLabErrorKind::OffOrigin
        );
        assert_eq!(
            error_kind(harness.run(client.issue_notes(&project(), 3, &NeverCancelled))),
            GitLabErrorKind::MalformedResponse
        );
        harness.finish();
    }

    /// Notes whose bodies hold `bytes` bytes each, ids from `first`, as one
    /// REST page.
    fn sized_notes(first: u64, count: u64, bytes: usize) -> String {
        let rows: Vec<String> = (first..first + count)
            .map(|id| note_json(id, &format!("n{id}{}", "x".repeat(bytes))))
            .collect();
        format!("[{}]", rows.join(","))
    }

    /// Bytes in one note body: 100 such notes pass the 8 MiB response cap,
    /// 50 fit.
    const LARGE_NOTE: usize = 90_000;

    #[test]
    fn a_notes_page_past_the_cap_is_read_in_smaller_pages_and_the_write_lands() {
        let notes = format!("{P}/issues/3/notes");
        let first = format!("{notes}?sort=asc&per_page=100");
        let page = |number: u32| format!("{notes}?sort=asc&per_page=50&page={number}");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &first, 200, &sized_notes(1, 100, LARGE_NOTE)),
                Exchange::new("GET", &page(1), 200, &sized_notes(1, 50, LARGE_NOTE))
                    .header("X-Next-Page", "2"),
                Exchange::new("GET", &page(2), 200, &sized_notes(51, 50, LARGE_NOTE))
                    .header("X-Next-Page", "3"),
                Exchange::new("GET", &page(3), 200, &sized_notes(101, 29, LARGE_NOTE))
                    .header("X-Next-Page", ""),
                Exchange::new("POST", &notes, 201, &note_json(130, "session")),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let read = harness
            .run(client.issue_notes(&project(), 3, &NeverCancelled))
            .expect("every note");
        assert_eq!(read.len(), 129);
        assert!(
            read.iter().zip(1..).all(|(note, id)| note.id == id),
            "in the forge's order"
        );
        let posted = harness
            .run(client.create_issue_note(&project(), 3, "session", &NeverCancelled))
            .expect("the write lands");
        assert_eq!(posted.id, 130);
        harness.finish();
    }

    #[test]
    fn a_note_past_the_cap_on_its_own_is_refused_by_route() {
        let notes = format!("{P}/issues/3/notes");
        let huge = sized_notes(1, 1, 8 * 1024 * 1024);
        let mut exchanges = vec![Exchange::new(
            "GET",
            &format!("{notes}?sort=asc&per_page=100"),
            200,
            &huge,
        )];
        for size in [50, 25, 5, 1] {
            exchanges.push(Exchange::new(
                "GET",
                &format!("{notes}?sort=asc&per_page={size}&page=1"),
                200,
                &huge,
            ));
        }
        let harness = Harness::new(exchanges, &["glpat-one"]);
        let error = harness
            .run(harness.client.issue_notes(&project(), 3, &NeverCancelled))
            .expect_err("one note past the cap");
        assert_eq!(error.kind(), GitLabErrorKind::LimitExceeded);
        assert!(
            error.to_string().contains(&format!(
                "{notes}: row 1 alone passes the 8388608-byte response limit"
            )),
            "{error}"
        );
        harness.finish();
    }

    #[test]
    fn a_work_item_notes_page_past_the_cap_is_read_in_smaller_pages() {
        let page = |first: u64, count: u64, next: Option<&str>| {
            let nodes: Vec<serde_json::Value> = (first..first + count)
                .map(|id| {
                    json!({"notes": {"pageInfo": {"hasNextPage": false}, "nodes": [{
                        "id": format!("gid://gitlab/Note/{id}"),
                        "createdAt": "2026-01-01T00:00:00Z",
                        "body": format!("n{id}{}", "x".repeat(LARGE_NOTE)),
                        "system": false,
                        "author": {"id": "gid://gitlab/User/3", "username": "ann"},
                    }]}})
                })
                .collect();
            json!({"data": {"workItem": {"widgets": [{"discussions": {
                "pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
                "nodes": nodes,
            }}]}}})
            .to_string()
        };
        let harness = Harness::new(
            vec![
                Exchange::new("POST", GQL, 200, &page(1, 100, Some("c100"))),
                Exchange::new("POST", GQL, 200, &page(1, 50, Some("c50"))),
                Exchange::new("POST", GQL, 200, &page(51, 50, Some("c100"))),
                Exchange::new("POST", GQL, 200, &page(101, 29, None)),
            ],
            &["glpat-one"],
        );
        let epic = GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id");
        let read = harness
            .run(harness.client.work_item_notes(epic, &NeverCancelled))
            .expect("every note");
        assert_eq!(read.len(), 129);
        assert!(
            read.iter()
                .zip(1..)
                .all(|(note, id)| note.id == format!("gid://gitlab/Note/{id}")),
            "in the forge's order"
        );
        let firsts: Vec<serde_json::Value> = harness
            .finish()
            .iter()
            .map(|request| {
                serde_json::from_str::<serde_json::Value>(&request.body).expect("body")["variables"]
                    ["first"]
                    .clone()
            })
            .collect();
        assert_eq!(firsts, [json!(100), json!(50), json!(50), json!(50)]);
    }

    /// A note of `ann`, created `at` seconds past midnight.
    fn thread_note(id: u64, at: u64, body: &str) -> serde_json::Value {
        json!({"id": format!("gid://gitlab/Note/{id}"), "body": body, "system": false,
            "createdAt": format!("2026-01-01T00:00:{at:02}Z"),
            "author": {"id": "gid://gitlab/User/1", "username": "ann"}})
    }

    fn connection(nodes: &[serde_json::Value], next: Option<&str>) -> serde_json::Value {
        json!({"pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}, "nodes": nodes})
    }

    fn threads(discussions: &[(&str, serde_json::Value)], next: Option<&str>) -> serde_json::Value {
        let nodes: Vec<_> = discussions
            .iter()
            .map(|(id, notes)| json!({"id": id, "notes": notes}))
            .collect();
        json!({"data": {"workItem": {"widgets": [{}, {"discussions": connection(&nodes, next)}]}}})
    }

    #[test]
    fn every_reply_of_a_discussion_is_read_in_time_order() {
        let pages = [
            threads(
                &[
                    (
                        "d1",
                        connection(
                            &[thread_note(1, 1, "a"), thread_note(4, 7, "d")],
                            Some("n1"),
                        ),
                    ),
                    ("d2", connection(&[thread_note(3, 3, "c")], None)),
                ],
                Some("c1"),
            ),
            threads(
                &[
                    ("d2", connection(&[], None)),
                    ("d1", connection(&[thread_note(12, 9, "g")], Some("n2"))),
                ],
                Some("c1"),
            ),
            threads(
                &[("d1", connection(&[thread_note(10, 9, "f")], None))],
                Some("c1"),
            ),
            threads(
                &[(
                    "d3",
                    connection(&[thread_note(2, 2, "b"), thread_note(9, 9, "e")], None),
                )],
                None,
            ),
        ];
        let harness = Harness::new(
            pages
                .iter()
                .map(|page| Exchange::new("POST", GQL, 200, &page.to_string()))
                .collect(),
            &["glpat-one"],
        );
        let epic = GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id");
        let read = harness
            .run(harness.client.work_item_notes(epic, &NeverCancelled))
            .expect("every note");
        let bodies: Vec<_> = read.iter().map(|note| note.body.as_str()).collect();
        assert_eq!(bodies, ["a", "b", "c", "d", "e", "f", "g"]);
        let asked: Vec<_> = harness
            .finish()
            .iter()
            .map(|request| {
                let body: serde_json::Value = serde_json::from_str(&request.body).expect("body");
                (
                    body["variables"]["after"].clone(),
                    body["variables"]["notes"].clone(),
                )
            })
            .collect();
        let null = serde_json::Value::Null;
        assert_eq!(
            asked,
            [
                (null.clone(), null.clone()),
                (null.clone(), json!("n1")),
                (null.clone(), json!("n2")),
                (json!("c1"), null),
            ]
        );
    }

    #[test]
    fn an_incomplete_page_of_notes_is_an_error() {
        let whole = threads(&[("d1", connection(&[thread_note(1, 1, "a")], None))], None);
        let discussions = "/data/workItem/widgets/1/discussions";
        let notes = format!("{discussions}/nodes/0/notes");
        for (at, key) in [
            ("/data/workItem/widgets/1", "discussions"),
            (discussions, "nodes"),
            (discussions, "pageInfo"),
            (&format!("{discussions}/pageInfo"), "hasNextPage"),
            (&format!("{discussions}/nodes/0"), "notes"),
            (&notes, "nodes"),
            (&notes, "pageInfo"),
            (&format!("{notes}/pageInfo"), "hasNextPage"),
            (&format!("{notes}/nodes/0"), "createdAt"),
        ] {
            let mut page = whole.clone();
            let part = page.pointer_mut(at).expect("part");
            part.as_object_mut().expect("object").remove(key);
            let answer = page.to_string();
            let harness = Harness::new(
                vec![
                    Exchange::new("POST", GQL, 200, &answer),
                    Exchange::new("POST", GQL, 200, &answer),
                ],
                &["glpat-one"],
            );
            let epic = GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id");
            let client = &harness.client;
            assert_eq!(
                error_kind(harness.run(client.work_item_notes(epic, &NeverCancelled))),
                GitLabErrorKind::MalformedResponse,
                "{at} {key}"
            );
            assert_eq!(
                error_kind(harness.run(client.work_item_history(epic, &NeverCancelled))),
                GitLabErrorKind::MalformedResponse,
                "{at} {key}"
            );
            harness.finish();
        }
    }

    #[test]
    fn a_decision_on_the_second_page_of_a_discussion_counts() {
        use larch_core::audit_epic_run::decisions::collect;
        const ID: &str = "20261101T000000Z-00aa";
        let body = format!(
            "<!-- larch:audit-epic-run-decisions:start {ID} -->\n## The operator's decisions (2026-11-01)\n\n1. taken: x\n   words: -\n<!-- larch:audit-epic-run-decisions:end {ID} -->\n"
        );
        let ann = json!({"id": "gid://gitlab/User/1", "username": "ann"});
        let item = work_item_node(1, 1, "Epic", "OPEN", "null");
        let epic = format!(r#"{{"data":{{"namespace":{{"workItem":{item}}}}}}}"#);
        let row = json!({"iid": "1", "title": "/audit-epic-run: x", "state": "OPEN", "webUrl": "u",
            "reference": "group&1", "author": ann, "widgets": [{"description": body}]});
        let listed = json!({"data": {"group": {"workItems": connection(&[row], None)}}});
        let first = threads(
            &[("d1", connection(&[thread_note(1, 1, "talk")], Some("n1")))],
            None,
        );
        let second = threads(
            &[("d1", connection(&[thread_note(101, 2, &body)], None))],
            None,
        );
        // The body's own history has no page info, so its section can't count.
        let mut history = threads(&[("d1", connection(&[], None))], None);
        history["data"]["workItem"]["widgets"][1]["discussions"]["nodes"][0]["notes"]["pageInfo"] =
            json!(null);
        let note = json!({"data": {"note": {"author": ann, "lastEditedAt": null}}});
        let harness = Harness::new(
            vec![
                Exchange::new("POST", GQL, 200, &listed.to_string()),
                Exchange::new("GET", "/api/v4/user", 200, r#"{"id":7,"username":"me"}"#),
                Exchange::new("POST", GQL, 200, &epic),
                Exchange::new("POST", GQL, 200, &first.to_string()),
                Exchange::new("POST", GQL, 200, &second.to_string()),
                Exchange::new("POST", GQL, 200, &epic),
                Exchange::new("POST", GQL, 200, &history.to_string()),
                Exchange::new("POST", GQL, 200, &note.to_string()),
                Exchange::new(
                    "GET",
                    "/api/v4/groups/group/members/all/1",
                    200,
                    r#"{"id":1,"username":"ann","access_level":30}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let read = harness
            .run(collect(&forge, "group", 1, 1))
            .expect("decisions");
        assert_eq!(read.items.len(), 1, "{:?}", read.not_counted);
        assert_eq!(read.items[0].1.len(), 1);
        assert_eq!(read.items[0].1[0].carrier, "comment gid://gitlab/Note/101");
        let why = "its editors can't be read".to_owned();
        assert_eq!(read.not_counted, [("group&1, body".to_owned(), why)]);
        harness.finish();
    }

    #[test]
    fn redirects_stay_on_the_approved_origin() {
        let issue_path = format!("{P}/issues/3");
        let moved = format!("{P}/issues/4");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &issue_path, 302, "")
                    .header("Location", &format!("@BASE@{moved}")),
                Exchange::new("GET", &moved, 200, &issue_json(4, "opened")),
                Exchange::new("GET", &issue_path, 302, "")
                    .header("Location", "http://127.0.0.1:1/api/v4/elsewhere"),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let issue = harness
            .run(client.issue(&project(), 3, &NeverCancelled))
            .expect("same-origin redirect");
        assert_eq!(issue.iid, 4);
        assert_eq!(
            error_kind(harness.run(client.issue(&project(), 3, &NeverCancelled))),
            GitLabErrorKind::OffOrigin
        );
        harness.finish();
    }

    #[test]
    fn graphql_errors_with_http_200_are_failures() {
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"errors":[{"message":"Field 'x' doesn't exist"}],"data":null}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"errors":[{"message":"The resource that you are attempting to access does not exist or you don't have permission to perform this action"}]}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"namespace":{"workItem":null}}}"#,
                ),
                Exchange::new("POST", GQL, 200, r#"{"data":null}"#),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"workItemUpdate":{"workItem":null,"errors":["Parent is not allowed"]}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"mergeRequestSetDraft":{"mergeRequest":{"draft":true},"errors":["nope"]}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"mergeRequestSetDraft":null}}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let group = GitLabNamespacePath::parse("group").expect("group");
        let error = harness
            .run(client.work_item(&group, 5, &NeverCancelled))
            .expect_err("top-level errors");
        assert_eq!(error.kind(), GitLabErrorKind::Rejected);
        assert!(error.to_string().contains("doesn't exist"));
        for expected in [
            GitLabErrorKind::NotFoundOrNoAccess,
            GitLabErrorKind::NotFoundOrNoAccess,
            GitLabErrorKind::MalformedResponse,
        ] {
            assert_eq!(
                error_kind(harness.run(client.work_item(&group, 5, &NeverCancelled))),
                expected
            );
        }
        let mut update = GitLabWorkItemUpdate::new(
            GitLabWorkItemId::parse("gid://gitlab/WorkItem/9").expect("id"),
        );
        update.parent = Some(Some(
            GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id"),
        ));
        let error = harness
            .run(client.update_work_item(&update, &NeverCancelled))
            .expect_err("payload errors");
        assert_eq!(error.kind(), GitLabErrorKind::Rejected);
        assert!(error.to_string().contains("Parent is not allowed"));
        assert_eq!(
            error_kind(harness.run(client.set_merge_request_draft(
                &project(),
                7,
                true,
                &NeverCancelled
            ))),
            GitLabErrorKind::Rejected
        );
        assert_eq!(
            error_kind(harness.run(client.set_merge_request_draft(
                &project(),
                7,
                true,
                &NeverCancelled
            ))),
            GitLabErrorKind::MalformedResponse
        );
        let recorded = harness.finish();
        let update_body: Value = serde_json::from_str(&recorded[4].body).expect("update body");
        assert_eq!(
            update_body["variables"]["input"],
            json!({"id":"gid://gitlab/WorkItem/9","hierarchyWidget":{"parentId":"gid://gitlab/WorkItem/1"}})
        );
    }

    fn work_item_node(id: u64, iid: u64, kind: &str, state: &str, status: &str) -> String {
        format!(
            r#"{{"id":"gid://gitlab/WorkItem/{id}","iid":"{iid}","title":"Item {iid}","state":"{state}",
            "reference":"group&{iid}","workItemType":{{"name":"{kind}"}},"widgets":[
            {{"type":"DESCRIPTION","description":"Plan"}},
            {{"type":"STATUS","status":{status}}},
            {{"type":"HIERARCHY","parent":{{"id":"gid://gitlab/WorkItem/1"}}}},
            {{"type":"SOMETHING_NEW"}}]}}"#
        )
    }

    #[test]
    fn labels_resolve_by_exact_title_and_work_items_carry_labels_and_update_times() {
        let labelled = r#"{"id":"gid://gitlab/WorkItem/9","iid":"3","title":"Issue 3","state":"OPEN",
            "updatedAt":"2026-12-01T10:00:00Z","confidential":true,"reference":"group/project#3",
            "workItemType":{"name":"Issue"},"widgets":[
            {"type":"DESCRIPTION","description":"Body"},
            {"type":"LABELS","labels":{"nodes":[{"id":"gid://gitlab/ProjectLabel/1","title":"bug"}]}}]}"#;
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(r#"{{"data":{{"namespace":{{"workItem":{labelled}}}}}}}"#),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"group":null,"project":{"labels":{"pageInfo":{"hasNextPage":false},
                    "nodes":[{"id":"gid://gitlab/GroupLabel/7","title":"larch::done-later"},
                    {"id":"gid://gitlab/GroupLabel/8","title":"larch::done"}]}}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"group":{"labels":{"pageInfo":{"hasNextPage":false},"nodes":[]}},"project":null}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"group":null,"project":null}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItemUpdate":{{"workItem":{labelled},"errors":[]}}}}}}"#
                    ),
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let project = GitLabNamespacePath::parse("group/project").expect("project");
        let item = harness
            .run(client.work_item(&project, 3, &NeverCancelled))
            .expect("item");
        assert_eq!(item.updated_at, "2026-12-01T10:00:00Z");
        assert!(item.confidential);
        let labels = item.labels.expect("labels widget");
        assert_eq!(labels[0].title, "bug");
        assert_eq!(labels[0].id.as_str(), "gid://gitlab/ProjectLabel/1");

        let done = harness
            .run(client.namespace_label(&project, "larch::done", &NeverCancelled))
            .expect("label search")
            .expect("exact title");
        assert_eq!(done.id.as_str(), "gid://gitlab/GroupLabel/8");
        let group = GitLabNamespacePath::parse("group").expect("group");
        assert_eq!(
            harness.run(client.namespace_label(&group, "missing", &NeverCancelled)),
            Ok(None)
        );
        assert_eq!(
            error_kind(harness.run(client.namespace_label(&group, "x", &NeverCancelled))),
            GitLabErrorKind::NotFoundOrNoAccess
        );

        let mut update = GitLabWorkItemUpdate::new(item.id);
        update.add_labels = vec![done.id];
        update.remove_labels = vec![labels[0].id.clone()];
        harness
            .run(client.update_work_item(&update, &NeverCancelled))
            .expect("labels update");
        let requests = harness.finish();
        let search: serde_json::Value =
            serde_json::from_str(&requests[1].body).expect("search request");
        assert_eq!(search["variables"]["search"], "larch::done");
        assert!(
            search["query"]
                .as_str()
                .is_some_and(|query| query.contains("includeAncestorGroups: true"))
        );
        let written: serde_json::Value =
            serde_json::from_str(&requests[4].body).expect("update request");
        assert_eq!(
            written["variables"]["input"]["labelsWidget"],
            json!({
                "addLabelIds": ["gid://gitlab/GroupLabel/8"],
                "removeLabelIds": ["gid://gitlab/ProjectLabel/1"],
            })
        );
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn work_items_detect_widgets_and_page_connections() {
        let in_progress = r#"{"id":"gid://gitlab/WorkItems::Statuses::SystemDefined::Status/2","name":"In progress"}"#;
        let done =
            r#"{"id":"gid://gitlab/WorkItems::Statuses::SystemDefined::Status/3","name":"Done"}"#;
        let child = |id: u64, iid: u64, kind: &str| {
            format!(
                r#"{{"id":"gid://gitlab/WorkItem/{id}","iid":"{iid}","state":"OPEN","reference":"group/project#{iid}",
                "workItemType":{{"name":"{kind}"}},"widgets":[{{"type":"STATUS","status":null}}]}}"#
            )
        };
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"namespace":{{"workItem":{}}}}}}}"#,
                        work_item_node(10, 5, "Epic", "OPEN", in_progress)
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"group":{{"workItems":{{"pageInfo":{{"hasNextPage":true,"endCursor":"c1"}},"nodes":[{}]}}}}}}}}"#,
                        work_item_node(10, 5, "Epic", "OPEN", "null")
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"group":{{"workItems":{{"pageInfo":{{"hasNextPage":false,"endCursor":null}},"nodes":[{}]}}}}}}}}"#,
                        work_item_node(11, 6, "Objective", "CLOSED", "null")
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItem":{{"widgets":[{{}},{{"children":{{"pageInfo":{{"hasNextPage":true,"endCursor":"k1"}},"nodes":[{}]}}}}]}}}}}}"#,
                        child(20, 34, "Issue")
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItem":{{"widgets":[{{"children":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{}]}}}}]}}}}}}"#,
                        child(21, 6, "Epic")
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"workItem":{"widgets":[{}]}}}"#,
                ),
                Exchange::new("POST", GQL, 200, r#"{"data":{"workItem":null}}"#),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"project":{"workItems":{"nodes":[{"id":"gid://gitlab/WorkItem/77"}]}}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"namespace":{{"statuses":{{"nodes":[{in_progress},{done}]}}}}}}}}"#
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItemUpdate":{{"workItem":{},"errors":[]}}}}}}"#,
                        work_item_node(10, 5, "Epic", "CLOSED", done)
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"mergeRequestSetDraft":{"mergeRequest":{"draft":false},"errors":[]}}}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let group = GitLabNamespacePath::parse("group/sub").expect("group");
        let epic = harness
            .run(client.work_item(&group, 5, &NeverCancelled))
            .expect("epic");
        assert_eq!(epic.work_item_type, GitLabWorkItemType::Epic);
        assert_eq!(epic.description.as_deref(), Some("Plan"));
        assert!(epic.has_status_widget && epic.has_hierarchy_widget);
        assert_eq!(
            epic.status.as_ref().map(|status| status.name.as_str()),
            Some("In progress")
        );
        assert_eq!(epic.parent.map(GitLabWorkItemId::number), Some(1));

        let epics = harness
            .run(client.group_epics(&group, &NeverCancelled))
            .expect("two pages of epics");
        assert_eq!(epics.len(), 2);
        assert_eq!(
            epics[1].work_item_type,
            GitLabWorkItemType::Other("Objective".to_owned())
        );
        assert_eq!(epics[1].state, GitLabWorkItemState::Closed);

        let children = harness
            .run(client.work_item_children(epic.id, &NeverCancelled))
            .expect("two pages of children");
        assert_eq!(
            children
                .iter()
                .map(|child| child.reference.as_str())
                .collect::<Vec<_>>(),
            ["group/project#34", "group/project#6"]
        );
        assert!(children[0].has_status_widget && children[0].status.is_none());
        assert_eq!(
            harness
                .run(client.work_item_children(epic.id, &NeverCancelled))
                .expect("no hierarchy widget"),
            []
        );
        assert_eq!(
            error_kind(harness.run(client.work_item_children(epic.id, &NeverCancelled))),
            GitLabErrorKind::NotFoundOrNoAccess
        );
        let issue_id = harness
            .run(client.issue_work_item_id(&project(), 34, &NeverCancelled))
            .expect("issue work item id");
        assert_eq!(issue_id.to_string(), "gid://gitlab/WorkItem/77");

        let statuses = harness
            .run(client.work_item_statuses(&group, &NeverCancelled))
            .expect("statuses");
        let done_status =
            larch_core::gitlab::select_status(&statuses, "done").expect("configured status");
        let mut update = GitLabWorkItemUpdate::new(epic.id);
        update.status = Some(done_status.id.clone());
        let updated = harness
            .run(client.update_work_item(&update, &NeverCancelled))
            .expect("status write");
        assert_eq!(updated.state, GitLabWorkItemState::Closed);
        assert!(
            !harness
                .run(client.set_merge_request_draft(&project(), 7, false, &NeverCancelled))
                .expect("ready")
        );

        let recorded = harness.finish();
        let bodies: Vec<Value> = recorded
            .iter()
            .map(|request| serde_json::from_str(&request.body).expect("graphql body"))
            .collect();
        assert_eq!(
            bodies[0]["variables"],
            json!({"path":"group/sub","iid":"5"})
        );
        assert!(
            bodies[0]["query"]
                .as_str()
                .expect("query")
                .contains("fragment WorkItemFields")
        );
        assert_eq!(bodies[2]["variables"]["after"], "c1");
        assert_eq!(bodies[4]["variables"]["after"], "k1");
        assert_eq!(bodies[8]["variables"], json!({"path":"group"}));
        assert_eq!(
            bodies[9]["variables"]["input"],
            json!({"id":"gid://gitlab/WorkItem/10","statusWidget":{"status":"gid://gitlab/WorkItems::Statuses::SystemDefined::Status/3"}})
        );
        assert_eq!(
            bodies[10]["variables"],
            json!({"path":"group/sub/project","iid":"7","draft":false})
        );
    }

    #[test]
    fn merge_status_wait_polls_through_transient_states() {
        let path = format!("{P}/merge_requests/7");
        let poll = GitLabPoll {
            interval: Duration::ZERO,
            attempts: 5,
        };
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("head", "preparing", None),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("head", "checking", None),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("head", "mergeable", None),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("head", "unchecked", None),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("head", "fancy_new_state", None),
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let settled = harness
            .run(client.wait_for_merge_status(&project(), 7, poll, &NeverCancelled))
            .expect("settles");
        let GitLabMergeStatusWait::Settled(merge_request) = settled else {
            panic!("expected a settled status");
        };
        assert_eq!(
            merge_request.detailed_merge_status,
            GitLabDetailedMergeStatus::Mergeable
        );
        let one_poll = GitLabPoll {
            interval: Duration::ZERO,
            attempts: 1,
        };
        assert!(matches!(
            harness
                .run(client.wait_for_merge_status(&project(), 7, one_poll, &NeverCancelled))
                .expect("transient"),
            GitLabMergeStatusWait::StillTransient(_)
        ));
        let unknown = harness
            .run(client.merge_request(&project(), 7, &NeverCancelled))
            .expect("unknown status parses");
        assert_eq!(
            unknown.detailed_merge_status.class(),
            GitLabMergeStatusClass::Unknown
        );
        harness.finish();
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn rebase_waits_for_a_new_head_or_a_new_merge_error() {
        let rebase = format!("{P}/merge_requests/7/rebase");
        let path = format!("{P}/merge_requests/7");
        let poll = GitLabPoll {
            interval: Duration::ZERO,
            attempts: 3,
        };
        let failed = "Rebase failed. Please rebase locally";
        let harness = Harness::new(
            vec![
                Exchange::new("PUT", &rebase, 202, r#"{"rebase_in_progress":true}"#),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("old", "checking", None).replacen(
                        "\"draft\":false",
                        "\"draft\":false,\"rebase_in_progress\":false",
                        1,
                    ),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("new", "checking", None),
                ),
                Exchange::new("PUT", &rebase, 202, r#"{"rebase_in_progress":true}"#),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("old", "need_rebase", Some("Old error")),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("old", "need_rebase", Some(failed)),
                ),
                Exchange::new(
                    "GET",
                    &path,
                    200,
                    &merge_request_json("old", "checking", None),
                ),
                Exchange::new("PUT", &rebase, 403, r#"{"message":"403 Forbidden"}"#),
                Exchange::new(
                    "PUT",
                    &rebase,
                    409,
                    r#"{"message":"Failed to enqueue the rebase operation"}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        harness
            .run(client.rebase_merge_request(&project(), 7, true, &NeverCancelled))
            .expect("enqueued");
        assert_eq!(
            harness
                .run(client.wait_for_rebase(&project(), 7, "old", None, poll, &NeverCancelled))
                .expect("rebased"),
            GitLabRebaseOutcome::Rebased {
                head: "new".to_owned()
            }
        );
        harness
            .run(client.rebase_merge_request(&project(), 7, false, &NeverCancelled))
            .expect("enqueued");
        assert_eq!(
            harness
                .run(client.wait_for_rebase(
                    &project(),
                    7,
                    "old",
                    Some("Old error"),
                    poll,
                    &NeverCancelled
                ))
                .expect("failed"),
            GitLabRebaseOutcome::Failed {
                merge_error: failed.to_owned()
            }
        );
        let one_poll = GitLabPoll {
            interval: Duration::ZERO,
            attempts: 1,
        };
        assert_eq!(
            harness
                .run(client.wait_for_rebase(&project(), 7, "old", None, one_poll, &NeverCancelled))
                .expect("still running"),
            GitLabRebaseOutcome::StillRunning
        );
        assert_eq!(
            error_kind(harness.run(client.rebase_merge_request(
                &project(),
                7,
                false,
                &NeverCancelled
            ))),
            GitLabErrorKind::NoPermission
        );
        assert_eq!(
            error_kind(harness.run(client.rebase_merge_request(
                &project(),
                7,
                false,
                &NeverCancelled
            ))),
            GitLabErrorKind::Conflict
        );
        let recorded = harness.finish();
        assert_eq!(recorded[0].body, r#"{"skip_ci":true}"#);
        assert_eq!(recorded[3].body, "");
    }

    fn merge_request_with_pipeline(sha: &str, pipeline: &str) -> GitLabMergeRequest {
        let mut merge_request: GitLabMergeRequest =
            serde_json::from_str(&merge_request_json(sha, "ci_still_running", None)).expect("mr");
        merge_request.head_pipeline = serde_json::from_str(pipeline).expect("pipeline");
        merge_request
    }

    #[test]
    fn head_pipeline_matching_covers_branch_merged_results_and_missing() {
        let versions = format!("{P}/merge_requests/7/versions?per_page=100");
        let ci_file = format!("{P}/repository/files/%2Egitlab-ci%2Eyml?ref=head");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    &versions,
                    200,
                    r#"[{"id":2,"head_commit_sha":"head","base_commit_sha":"base","created_at":"2026-01-02T00:00:00.000Z"},
                    {"id":1,"head_commit_sha":"old","base_commit_sha":"base","created_at":"2026-01-01T00:00:00.000Z"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &versions,
                    200,
                    r#"[{"id":2,"head_commit_sha":"head","created_at":"2026-01-02T00:00:00Z"}]"#,
                ),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","default_branch":"main","merge_method":"merge","ci_config_path":"","auto_devops_enabled":false}"#,
                ),
                Exchange::new("HEAD", &ci_file, 404, ""),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","merge_method":"ff","ci_config_path":".gitlab-ci.yml@group/ci"}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let branch = merge_request_with_pipeline(
            "head",
            r#"{"id":5,"sha":"head","ref":"feature","status":"running"}"#,
        );
        let state = harness
            .run(client.head_pipeline(&project(), &branch, &NeverCancelled))
            .expect("branch pipeline");
        assert!(matches!(state.pipeline, GitLabHeadPipeline::Current(_)));
        assert_eq!(state.ci_expected, None);

        let merged_results = merge_request_with_pipeline(
            "head",
            r#"{"id":6,"sha":"merge-commit","ref":"refs/merge-requests/7/merge","status":"brand_new","created_at":"2026-01-02T00:01:00Z"}"#,
        );
        let state = harness
            .run(client.head_pipeline(&project(), &merged_results, &NeverCancelled))
            .expect("merged-results pipeline");
        let GitLabHeadPipeline::Current(pipeline) = state.pipeline else {
            panic!("merged-results pipeline after the head's version is current");
        };
        assert_eq!(
            pipeline.status,
            GitLabCiStatus::Other("brand_new".to_owned())
        );
        assert!(!pipeline.status.is_terminal());

        let train = merge_request_with_pipeline(
            "head",
            r#"{"id":7,"sha":"train-commit","ref":"refs/merge-requests/7/train","status":"running","created_at":"2026-01-02T00:02:00Z"}"#,
        );
        let state = harness
            .run(client.head_pipeline(&project(), &train, &NeverCancelled))
            .expect("merge-train pipeline");
        assert!(matches!(state.pipeline, GitLabHeadPipeline::Current(_)));

        let missing = merge_request_with_pipeline("head", "null");
        let state = harness
            .run(client.head_pipeline(&project(), &missing, &NeverCancelled))
            .expect("missing pipeline");
        assert_eq!(state.pipeline, GitLabHeadPipeline::Missing);
        assert_eq!(state.ci_expected, Some(false));
        let state = harness
            .run(client.head_pipeline(&project(), &missing, &NeverCancelled))
            .expect("missing pipeline with remote config");
        assert_eq!(state.ci_expected, Some(true));
        harness.finish();
    }

    #[test]
    fn posted_bodies_never_start_a_quick_action_outside_a_fence() {
        let notes = format!("{P}/issues/3/notes");
        let fenced = fence_untrusted("/merge\nplease\n```\n/approve\n```");
        let harness = Harness::new(
            vec![Exchange::new("POST", &notes, 201, &note_json(9, "ok"))],
            &["glpat-one"],
        );
        let client = &harness.client;
        let body = format!("Reviewer said:\n\n{fenced}\n");
        harness
            .run(client.create_issue_note(&project(), 3, &body, &NeverCancelled))
            .expect("a fenced body is posted");
        for hostile in [
            "/merge",
            "text\n /close",
            "```\nok\n```\n/approve",
            "```a`b\n/merge\n```",
            "\t```\n/merge\n```",
            "\u{a0}```\n/merge\n```",
            "ok\r/approve",
            "- x\n  ```\n/merge\n  ```",
            "<div>\n```\n\n/merge",
            "<pre>\n\n```\n</pre>\n/merge\n```",
            ">>>\n```\n>>>\n/merge\n```",
            "```\n```\u{a0}\n```\n/merge\n```",
            "```\n```\u{3000}\n```\n/merge\n```",
        ] {
            assert_eq!(
                error_kind(harness.run(client.create_issue_note(
                    &project(),
                    3,
                    hostile,
                    &NeverCancelled
                ))),
                GitLabErrorKind::InvalidInput
            );
            assert_eq!(
                error_kind(harness.run(client.create_merge_request_note(
                    &project(),
                    7,
                    hostile,
                    &NeverCancelled
                ))),
                GitLabErrorKind::InvalidInput
            );
            let create = GitLabIssueCreate {
                title: "t".to_owned(),
                description: Some(hostile.to_owned()),
                ..GitLabIssueCreate::default()
            };
            assert_eq!(
                error_kind(harness.run(client.create_issue(&project(), &create, &NeverCancelled))),
                GitLabErrorKind::InvalidInput
            );
            let update = GitLabIssueUpdate {
                description: Some(hostile.to_owned()),
                ..GitLabIssueUpdate::default()
            };
            assert_eq!(
                error_kind(harness.run(client.update_issue(
                    &project(),
                    3,
                    &update,
                    &NeverCancelled
                ))),
                GitLabErrorKind::InvalidInput
            );
            let merge_request = GitLabMergeRequestCreate {
                source_branch: "a".to_owned(),
                target_branch: "b".to_owned(),
                title: "t".to_owned(),
                description: Some(hostile.to_owned()),
                ..GitLabMergeRequestCreate::default()
            };
            assert_eq!(
                error_kind(harness.run(client.create_merge_request(
                    &project(),
                    &merge_request,
                    &NeverCancelled
                ))),
                GitLabErrorKind::InvalidInput
            );
            let mut work_item = GitLabWorkItemUpdate::new(
                GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id"),
            );
            work_item.description = Some(hostile.to_owned());
            assert_eq!(
                error_kind(harness.run(client.update_work_item(&work_item, &NeverCancelled))),
                GitLabErrorKind::InvalidInput
            );
        }
        let recorded = harness.finish();
        assert_eq!(recorded.len(), 1, "refused bodies never reach GitLab");
        let sent: Value = serde_json::from_str(&recorded[0].body).expect("note body");
        let sent = sent["body"].as_str().expect("body text");
        assert_eq!(sent, body);
        assert_eq!(larch_core::gitlab::unfenced_quick_action_line(sent), None);
    }

    #[test]
    fn invalid_requests_are_refused_before_sending() {
        let harness = Harness::new(Vec::new(), &["glpat-one"]);
        let client = &harness.client;
        let mut contradictory = GitLabWorkItemUpdate::new(
            GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id"),
        );
        contradictory.state_event = Some(GitLabStateEventInput::Close);
        contradictory.status =
            Some(GitLabStatusId::parse("gid://gitlab/Status/1").expect("status"));
        assert_eq!(
            error_kind(harness.run(client.update_work_item(&contradictory, &NeverCancelled))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.issue(&project(), 0, &NeverCancelled))),
            GitLabErrorKind::InvalidInput
        );
        let blank = GitLabIssueCreate::default();
        assert_eq!(
            error_kind(harness.run(client.create_issue(&project(), &blank, &NeverCancelled))),
            GitLabErrorKind::InvalidInput
        );
        let comma = GitLabIssueCreate {
            title: "t".to_owned(),
            description: None,
            labels: vec!["a,b".to_owned()],
            assignee_ids: Vec::new(),
        };
        assert_eq!(
            error_kind(harness.run(client.create_issue(&project(), &comma, &NeverCancelled))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.update_issue(
                &project(),
                3,
                &GitLabIssueUpdate::default(),
                &NeverCancelled
            ))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.create_issue_note(&project(), 3, "  ", &NeverCancelled))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.create_merge_request(
                &project(),
                &GitLabMergeRequestCreate::default(),
                &NeverCancelled
            ))),
            GitLabErrorKind::InvalidInput
        );
        let cancelled = Cancellation::new();
        cancelled.cancel();
        assert_eq!(
            error_kind(harness.run(client.issue(&project(), 3, &cancelled))),
            GitLabErrorKind::Cancelled
        );
        assert!(harness.finish().is_empty());
    }

    #[test]
    fn an_epic_note_is_read_by_its_number_and_deleted_by_its_global_id() {
        use larch_core::implement_epic::forge::RunForge;
        let item = work_item_node(1, 1, "Epic", "OPEN", "null");
        let epic = format!(r#"{{"data":{{"namespace":{{"workItem":{item}}}}}}}"#);
        let notes = r#"{"data":{"workItem":{"widgets":[{"discussions":{"pageInfo":{"hasNextPage":false},"nodes":[{"notes":{"pageInfo":{"hasNextPage":false},"nodes":[
            {"id":"gid://gitlab/Note/5","createdAt":"2026-01-01T00:00:00Z","body":"part","system":false,"author":{"id":"gid://gitlab/User/1","username":"ann"}}
        ]}}]}}]}}}"#;
        let user = r#"{"id":1,"username":"ann"}"#;
        let harness = Harness::new(
            vec![
                Exchange::new("GET", "/api/v4/user", 200, user),
                Exchange::new("POST", GQL, 200, &epic),
                Exchange::new("POST", GQL, 200, notes),
                Exchange::new("GET", "/api/v4/user", 200, user),
                Exchange::new("POST", GQL, 200, &epic),
                Exchange::new("POST", GQL, 200, notes),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"destroyNote":{"errors":[]}}}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let read = harness
            .run(RunForge::read_comment(&forge, "group&1", "5"))
            .expect("read")
            .expect("the epic's note");
        assert_eq!(
            (read.id.as_str(), read.trusted, read.body.as_str()),
            ("gid://gitlab/Note/5", true, "part")
        );
        assert_eq!(
            harness.run(RunForge::read_comment(&forge, "group&1", "6")),
            Ok(None)
        );
        harness
            .run(RunForge::delete_comment(&forge, "group&1", "5"))
            .expect("deleted");
        assert!(
            harness
                .run(RunForge::delete_comment(&forge, "group/project#3", "5"))
                .is_err()
        );
        let recorded = harness.finish();
        let destroy: Value = serde_json::from_str(&recorded[6].body).expect("destroy body");
        assert_eq!(
            destroy["variables"]["input"],
            json!({"id": "gid://gitlab/Note/5"})
        );
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn implement_epic_note_and_merge_request_operations_use_the_documented_paths() {
        let note = r#"{"id":12,"body":"edited","author":{"id":1,"username":"ann"},"system":false}"#;
        let notes = r#"{"data":{"workItem":{"widgets":[{},{"discussions":{"pageInfo":{"hasNextPage":false},"nodes":[{"notes":{"pageInfo":{"hasNextPage":false},"nodes":[
            {"id":"gid://gitlab/Note/5","createdAt":"2026-01-01T00:00:00Z","body":"hi","system":false,"author":{"id":"gid://gitlab/User/3","username":"bot"}},
            {"id":"gid://gitlab/Note/6","createdAt":"2026-01-01T00:00:00Z","body":"moved","system":true,"author":{"id":"gid://gitlab/User/3","username":"bot"}}
        ]}}]}}]}}}"#;
        let harness = Harness::new(
            vec![
                Exchange::new("PUT", &format!("{P}/issues/3/notes/12"), 200, note),
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests?state=opened&source_branch=feature&per_page=100"),
                    200,
                    &format!("[{}]", merge_request_json("abc", "mergeable", None)),
                ),
                Exchange::new(
                    "PUT",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("abc", "not_open", None),
                ),
                Exchange::new("POST", GQL, 200, notes),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"createNote":{"note":{"id":"gid://gitlab/Note/7"},"errors":[]}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"updateNote":{"note":{"id":"gid://gitlab/Note/7"},"errors":[]}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"destroyNote":{"errors":[]}}}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let edited = harness
            .run(client.update_issue_note(&project(), 3, 12, "edited", &NeverCancelled))
            .expect("edited");
        assert_eq!(edited.body, "edited");
        let open = harness
            .run(client.open_merge_requests_from(&project(), "feature", &NeverCancelled))
            .expect("open");
        assert_eq!(open[0].iid, 7);
        harness
            .run(client.close_merge_request(&project(), 7, &NeverCancelled))
            .expect("closed");
        let epic = GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("id");
        let read = harness
            .run(client.work_item_notes(epic, &NeverCancelled))
            .expect("notes");
        assert_eq!(read.len(), 1, "system notes are skipped");
        assert_eq!((read[0].author_id, read[0].body.as_str()), (3, "hi"));
        let id = harness
            .run(client.create_work_item_note(epic, "costs", &NeverCancelled))
            .expect("created");
        assert_eq!(id, "gid://gitlab/Note/7");
        harness
            .run(client.update_work_item_note(&id, "costs 2", &NeverCancelled))
            .expect("updated");
        assert!(
            harness
                .run(client.update_work_item_note("7", "x", &NeverCancelled))
                .is_err()
        );
        harness
            .run(client.destroy_work_item_note(&id, &NeverCancelled))
            .expect("destroyed");
        assert!(
            harness
                .run(client.destroy_work_item_note("7", &NeverCancelled))
                .is_err()
        );
        assert!(
            harness
                .run(client.update_issue_note(&project(), 3, 12, " ", &NeverCancelled))
                .is_err()
        );
        harness.finish();
    }

    /// Only an MR shown merged at the head asked for is a merge, at the
    /// revision GitLab names or, in a fast-forward project, its own head once
    /// the target holds it.
    #[test]
    fn a_merge_is_what_the_returned_mr_shows() {
        use crate::gitlab::GitLabRunForge;
        use larch_core::implement_epic::forge::{MergeResult, RunForge};
        let head = "a".repeat(40);
        let revision = "3e".repeat(20);
        let put = "/api/v4/projects/group%2Fsub%2Fproject/merge_requests/7/merge";
        let branch = "/api/v4/projects/group%2Fsub%2Fproject/repository/branches/main";
        let base = format!(
            "/api/v4/projects/group%2Fsub%2Fproject/repository/merge_base?refs%5B%5D=tip&refs%5B%5D={head}"
        );
        let open = merge_request_json(&head, "mergeable", None);
        let no_commit = open.replacen("\"opened\"", "\"merged\"", 1);
        let with_commit = |commit: &str| {
            no_commit.replacen(
                "\"merge_commit_sha\":null",
                &format!("\"merge_commit_sha\":\"{commit}\""),
                1,
            )
        };
        // A malformed merge commit gives way to nothing else.
        let malformed = with_commit("3e6").replacen(
            "\"squash_commit_sha\":null",
            &format!("\"squash_commit_sha\":\"{revision}\""),
            1,
        );
        let tip = r#"{"name":"main","commit":{"id":"tip"}}"#;
        let project = |method: &str| {
            format!(
                r#"{{"id":42,"path_with_namespace":"group/sub/project","merge_method":"{method}"}}"#
            )
        };
        let harness = Harness::new(
            vec![
                Exchange::new("PUT", put, 200, &open),
                Exchange::new("PUT", put, 200, &open),
                Exchange::new("PUT", put, 200, "{}"),
                Exchange::new("PUT", put, 200, &with_commit(&revision)),
                Exchange::new("PUT", put, 200, &malformed),
                Exchange::new("PUT", put, 200, &no_commit),
                Exchange::new("GET", P, 200, &project("ff")),
                Exchange::new("GET", branch, 200, tip),
                Exchange::new("GET", &base, 200, &format!(r#"{{"id":"{head}"}}"#)),
                Exchange::new("PUT", put, 200, &no_commit),
                Exchange::new("GET", P, 200, &project("ff")),
                Exchange::new("GET", branch, 200, tip),
                Exchange::new("GET", &base, 200, r#"{"id":"other"}"#),
                // A merge commit's target holds the head too.
                Exchange::new("PUT", put, 200, &no_commit),
                Exchange::new("GET", P, 200, &project("merge")),
                Exchange::new("PUT", put, 405, r#"{"message":"405 Method Not Allowed"}"#),
                Exchange::new("PUT", put, 408, r#"{"message":"408 Request Timeout"}"#),
            ],
            &["fake-token"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let mr = "group/sub/project!7";
        let merge = || {
            harness.run(RunForge::merge(
                &forge,
                mr,
                &head,
                larch_core::implement_epic::settings::MergeMethod::Merge,
                None,
            ))
        };
        let at_commit = |commit: &str| {
            Ok(MergeResult::Merged {
                commit: commit.to_owned(),
                squash_commit: None,
            })
        };
        assert!(matches!(merge(), Ok(MergeResult::Unknown(_))));
        assert!(matches!(
            harness.run(RunForge::enqueue(&forge, mr, &head)),
            Ok(MergeResult::Unknown(_))
        ));
        assert_eq!(
            merge().expect_err("no MR in the answer").kind,
            larch_core::implement_epic::forge::FailureKind::Other
        );
        assert_eq!(merge(), at_commit(&revision));
        assert!(matches!(merge(), Ok(MergeResult::Unknown(_))), "malformed");
        assert_eq!(merge(), at_commit(&head));
        assert!(matches!(merge(), Ok(MergeResult::Unknown(_))), "not held");
        assert!(matches!(merge(), Ok(MergeResult::Unknown(_))), "no ff");
        assert!(matches!(merge(), Ok(MergeResult::Refused(_))));
        assert!(matches!(merge(), Ok(MergeResult::Unknown(_))), "a 408");
        harness.finish();
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn the_run_forge_rebases_typed_and_merges_with_the_squash_it_was_given() {
        use larch_core::implement_epic::forge::{
            Approvals, MergeResult, RebaseResult, RebaseWait, RunForge, SourceClone,
        };
        let with = format!("{P}/merge_requests/7?include_rebase_in_progress=true");
        let base = |left: &str, right: &str| {
            format!("{P}/repository/merge_base?refs%5B%5D={left}&refs%5B%5D={right}")
        };
        let branch = format!("{P}/repository/branches/main");
        let rebase = format!("{P}/merge_requests/7/rebase");
        let running = merge_request_json("old", "checking", None).replacen(
            "\"draft\":false",
            "\"draft\":false,\"rebase_in_progress\":true",
            1,
        );
        let merged = merge_request_json("old", "mergeable", None)
            .replacen("\"state\":\"opened\"", "\"state\":\"merged\"", 1)
            .replacen(
                "\"squash_commit_sha\":null",
                "\"squash_commit_sha\":\"5ab05ab05ab05ab05ab05ab05ab05ab05ab05ab0\"",
                1,
            );
        let tip = r#"{"name":"main","commit":{"id":"tip"}}"#;
        let harness = Harness::new(
            vec![
                // Current: the head already contains the tip; no PUT.
                Exchange::new(
                    "GET",
                    &with,
                    200,
                    &merge_request_json("old", "mergeable", None),
                ),
                Exchange::new("GET", &branch, 200, tip),
                Exchange::new("GET", &base("tip", "old"), 200, r#"{"id":"tip"}"#),
                // A PUT refused while a rebase runs waits for it.
                Exchange::new(
                    "GET",
                    &with,
                    200,
                    &merge_request_json("old", "need_rebase", None),
                ),
                Exchange::new("GET", &branch, 200, tip),
                Exchange::new("GET", &base("tip", "old"), 200, r#"{"id":"base"}"#),
                Exchange::new("PUT", &rebase, 409, r#"{"message":"Rebase in progress"}"#),
                Exchange::new("GET", &with, 200, &running),
                Exchange::new("GET", &with, 200, &running),
                Exchange::new(
                    "GET",
                    &with,
                    200,
                    &merge_request_json("new", "checking", None),
                ),
                // Any other refusal is an error.
                Exchange::new(
                    "GET",
                    &with,
                    200,
                    &merge_request_json("old", "need_rebase", None),
                ),
                Exchange::new("GET", &branch, 200, tip),
                Exchange::new("GET", &base("tip", "old"), 200, r#"{"id":"base"}"#),
                Exchange::new("PUT", &rebase, 403, r#"{"message":"403 Forbidden"}"#),
                Exchange::new(
                    "GET",
                    &with,
                    200,
                    &merge_request_json("old", "need_rebase", None),
                ),
                // A head that moved before the ask is an error; nothing is sent.
                Exchange::new(
                    "GET",
                    &with,
                    200,
                    &merge_request_json("pushed", "need_rebase", None),
                ),
                // Kept commits: squash off, then a merge sent with squash=false.
                Exchange::new(
                    "PUT",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("old", "mergeable", None),
                ),
                Exchange::new("PUT", &format!("{P}/merge_requests/7/merge"), 200, &merged),
                Exchange::new("PUT", &format!("{P}/merge_requests/7/merge"), 200, &merged),
                // A recheck's failure is ignored.
                Exchange::new(
                    "GET",
                    &format!("{with}&with_merge_status_recheck=true"),
                    500,
                    r#"{"message":"boom"}"#,
                ),
                Exchange::new("GET", &format!("{P}/merge_requests/7/approvals"), 404, "{}"),
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests/7/approvals"),
                    200,
                    r#"{"approvals_left":0,"approved":true}"#,
                ),
                // A fork MR clones from its source project.
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("old", "mergeable", None).replacen(
                        "\"draft\":false",
                        "\"draft\":false,\"source_project_id\":99",
                        1,
                    ),
                ),
                Exchange::new(
                    "GET",
                    "/api/v4/projects/99",
                    200,
                    r#"{"id":99,"path_with_namespace":"fork/project","default_branch":"trunk",
                    "merge_method":"merge","http_url_to_repo":"https://gitlab.example.com/fork/project.git"}"#,
                ),
                // A source project that names no default branch is refused.
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("old", "mergeable", None),
                ),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","merge_method":"merge"}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let mr = "group/sub/project!7";
        let wait = RebaseWait {
            poll_seconds: 0,
            limit_seconds: 3,
        };
        assert_eq!(
            harness
                .run(RunForge::rebase(&forge, mr, "old", wait))
                .expect("current"),
            RebaseResult::Current("old".to_owned())
        );
        assert_eq!(
            harness
                .run(RunForge::rebase(&forge, mr, "old", wait))
                .expect("rebased"),
            RebaseResult::Rebased("new".to_owned())
        );
        assert!(
            harness
                .run(RunForge::rebase(&forge, mr, "old", wait))
                .is_err()
        );
        let moved = harness
            .run(RunForge::rebase(&forge, mr, "old", wait))
            .expect_err("moved");
        assert_eq!(
            moved.kind,
            larch_core::implement_epic::forge::FailureKind::Conflict
        );
        harness
            .run(RunForge::set_squash(&forge, mr, false))
            .expect("squash off");
        for squash in [Some(false), None] {
            assert_eq!(
                harness
                    .run(RunForge::merge(
                        &forge,
                        mr,
                        "old",
                        larch_core::implement_epic::settings::MergeMethod::Merge,
                        squash,
                    ))
                    .expect("merged"),
                MergeResult::Merged {
                    commit: "5ab05ab05ab05ab05ab05ab05ab05ab05ab05ab0".to_owned(),
                    squash_commit: Some("5ab05ab05ab05ab05ab05ab05ab05ab05ab05ab0".to_owned())
                }
            );
        }
        harness
            .run(RunForge::recheck_mergeability(&forge, mr))
            .expect("ignored");
        assert_eq!(
            harness
                .run(RunForge::approvals_state(&forge, mr))
                .expect("free tier"),
            Approvals::default()
        );
        assert_eq!(
            harness
                .run(RunForge::approvals_state(&forge, mr))
                .expect("paid"),
            Approvals {
                left: Some(0),
                approved: Some(true)
            }
        );
        assert_eq!(
            harness
                .run(RunForge::source_clone(&forge, mr))
                .expect("source"),
            SourceClone {
                clone_url: "https://gitlab.example.com/fork/project.git".to_owned(),
                default_branch: "trunk".to_owned()
            }
        );
        assert!(
            harness.run(RunForge::source_clone(&forge, mr)).is_err(),
            "no default branch is no guess"
        );
        let recorded = harness.finish();
        let bodies: Vec<&str> = recorded
            .iter()
            .filter(|request| request.method == "PUT")
            .map(|request| request.body.as_str())
            .collect();
        assert_eq!(
            bodies,
            [
                "",
                "",
                r#"{"squash":false}"#,
                r#"{"sha":"old","squash":false}"#,
                r#"{"sha":"old"}"#,
            ]
        );
    }

    #[test]
    fn the_run_forge_fails_closed_on_editor_lookups() {
        use larch_core::implement_epic::forge::{Account, LastEditor, RunForge};
        let text = |edit: &str| {
            format!(
                r#"{{"data":{{"namespace":{{"workItem":{{"author":{{"id":"gid://gitlab/User/1","username":"ann"}},"widgets":[{{"type":"DESCRIPTION","description":"b",{edit}}}]}}}}}}}}"#
            )
        };
        let harness = Harness::new(
            vec![
                Exchange::new("POST", GQL, 200, r#"{"errors":[{"message":"no access"}]}"#),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &text(r#""lastEditedAt":null,"lastEditedBy":null"#),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &text(
                        r#""lastEditedAt":"2026-12-01T10:00:00Z","lastEditedBy":{"id":"gid://gitlab/User/2","username":"bob"}"#,
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &text(r#""lastEditedAt":"2026-12-01T10:00:00Z","lastEditedBy":null"#),
                ),
                Exchange::new("POST", GQL, 200, &text(r#""lastEditedBy":null"#)),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let text = || harness.run(forge.issue_text("group/sub/project#3"));
        assert!(text().is_err(), "a failed editor lookup names no editor");
        let unedited = text().expect("unedited");
        assert_eq!(unedited.body, "b");
        assert_eq!(unedited.author.expect("author").login, "ann");
        assert_eq!(unedited.editor, LastEditor::Never);
        let bob = Account {
            id: "2".to_owned(),
            login: "bob".to_owned(),
        };
        assert_eq!(text().expect("edited").editor, LastEditor::Account(bob));
        assert_eq!(text().expect("no name").editor, LastEditor::Unnamed);
        assert!(text().is_err(), "an answer that says nothing of an edit");
        harness.finish();
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn the_run_forge_reads_no_resolution_on_a_failed_lookup_and_flags_a_stale_base() {
        use larch_core::implement_epic::forge::{Mergeability, ReviewKind, RunForge};
        let approvals = format!("{P}/merge_requests/7/approvals");
        let issue = r#"{"id":1003,"iid":3,"project_id":42,"title":"Issue 3","description":"b",
            "state":"closed","labels":[],"author":{"id":1,"username":"ann"},
            "web_url":"https://gitlab.example.com/group/sub/project/-/issues/3"}"#;
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &format!("{P}/issues/3"), 200, issue),
                // A closed issue's work item read for how it ended fails: no
                // resolution.
                Exchange::new("POST", GQL, 200, r#"{"errors":[{"message":"no access"}]}"#),
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("abc", "mergeable", None),
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/branches/main"),
                    200,
                    r#"{"name":"main","commit":{"id":"tip"}}"#,
                ),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","default_branch":"main","merge_method":"merge"}"#,
                ),
                // An approval owed is filled from the approvals answer.
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("abc", "not_approved", None)
                        .replace(r#""head_sha":"abc""#, r#""head_sha":"old""#),
                ),
                Exchange::new(
                    "GET",
                    &approvals,
                    200,
                    r#"{"approvals_left":1,"approved":false}"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/branches/main"),
                    200,
                    r#"{"name":"main","commit":{"id":"tip"}}"#,
                ),
                // Diff refs of another head don't answer: the merge base does.
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/merge_base?refs%5B%5D=tip&refs%5B%5D=abc"),
                    200,
                    r#"{"id":"older"}"#,
                ),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","default_branch":"main","merge_method":"rebase_merge"}"#,
                ),
                // A failed approvals read other than a 404 fails the read.
                Exchange::new(
                    "GET",
                    &format!("{P}/merge_requests/7"),
                    200,
                    &merge_request_json("abc", "not_approved", None),
                ),
                Exchange::new("GET", &approvals, 403, r#"{"message":"403 Forbidden"}"#),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let read = harness
            .run(forge.read_issue("group/sub/project#3"))
            .expect("issue");
        assert_eq!(read.resolution, None);
        let change = harness
            .run(forge.read_change("group/sub/project!7"))
            .expect("change");
        assert_eq!(
            change.mergeable,
            Mergeability::Behind,
            "the base moved past the head"
        );
        assert!(change.stale_base, "behind for a stale base alone");
        let owed = harness
            .run(forge.read_change("group/sub/project!7"))
            .expect("owed");
        let Mergeability::ReviewRequired(review) = owed.mergeable else {
            panic!("an approval is owed: {:?}", owed.mergeable);
        };
        assert_eq!(review.kind, ReviewKind::Approval);
        assert_eq!(review.approvals_left, Some(1));
        assert!(owed.behind, "an owed approval hides no stale base");
        assert!(!owed.stale_base, "the project's method insists on it");
        assert!(
            harness
                .run(forge.read_change("group/sub/project!7"))
                .is_err()
        );
        harness.finish();
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn the_run_forge_reads_accounts_tiers_editors_sources_and_sizes() {
        use larch_core::implement_epic::forge::{AccessTier, Account, ChangeSize, RunForge};
        let notes = format!("{P}/issues/3/notes");
        let first = format!("{notes}?sort=asc&per_page=100");
        let second = format!("{notes}?sort=asc&per_page=100&page=2");
        let third = format!("{notes}?sort=asc&per_page=100&page=3");
        let note = |id: u64, system: bool, body: &str, user: u64, name: &str| {
            format!(
                r#"{{"id":{id},"body":"{body}","system":{system},"author":{{"id":{user},"username":"{name}"}}}}"#
            )
        };
        let merged = |iid: u64, source: u64| {
            format!(
                r#"{{"id":90{iid},"iid":{iid},"project_id":42,"source_project_id":{source},"target_project_id":42,
                "title":"Change","state":"merged","draft":false,"source_branch":"feature","target_branch":"main",
                "sha":"abc","detailed_merge_status":"not_open","merge_commit_sha":"m1",
                "web_url":"https://gitlab.example.com/group/sub/project/-/merge_requests/{iid}"}}"#
            )
        };
        let harness = Harness::new(
            vec![
                Exchange::new("GET", "/api/v4/user", 200, r#"{"id":1,"username":"ann"}"#),
                Exchange::new(
                    "GET",
                    &format!("{P}/members/all/2"),
                    200,
                    r#"{"id":2,"username":"bob","access_level":40}"#,
                ),
                Exchange::new("GET", &format!("{P}/members/all/2"), 404, "{}"),
                Exchange::new("GET", &format!("{P}/members/all/2"), 502, "{}"),
                Exchange::new(
                    "GET",
                    &first,
                    200,
                    &format!(
                        "[{},{}]",
                        note(1, true, "changed the description", 1, "ann"),
                        note(2, false, "changed the description", 3, "eve")
                    ),
                )
                .header("X-Next-Page", "2"),
                Exchange::new(
                    "GET",
                    &second,
                    200,
                    &format!(
                        "[{},{}]",
                        note(3, true, "added ~bug label", 4, "lin"),
                        note(4, true, "changed the description", 2, "bob")
                    ),
                )
                .header("X-Next-Page", "3"),
                Exchange::new(
                    "GET",
                    &third,
                    200,
                    &format!("[{}]", note(5, true, "changed the description", 1, "ann")),
                ),
                Exchange::new("GET", &first, 200, "[]").header("X-Next-Page", "2"),
                Exchange::new("GET", &second, 200, r#"{"message":"not a page"}"#),
                Exchange::new("GET", &format!("{P}/merge_requests/7"), 200, &merged(7, 42)),
                Exchange::new("GET", &format!("{P}/merge_requests/8"), 200, &merged(8, 99)),
                Exchange::new(
                    "GET",
                    "/api/v4/projects/99",
                    200,
                    r#"{"id":99,"path_with_namespace":"fork/project","merge_method":"merge"}"#,
                ),
                Exchange::new("GET", &format!("{P}/merge_requests/9"), 200, &merged(9, 98)),
                Exchange::new("GET", "/api/v4/projects/98", 404, "{}"),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"project":{"mergeRequest":{"diffStatsSummary":{"additions":12,"deletions":3}}}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"project":{"mergeRequest":{"diffStatsSummary":null}}}}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let me = harness.run(forge.current_user()).expect("user");
        assert_eq!(
            me,
            Account {
                id: "1".to_owned(),
                login: "ann".to_owned()
            }
        );
        assert_eq!(harness.run(forge.current_user()).expect("kept"), me);
        let bob = Account {
            id: "2".to_owned(),
            login: "bob".to_owned(),
        };
        // `members/all` counts inherited membership, so bob at Maintain
        // through the parent group `group` reads Maintain.
        assert_eq!(
            harness
                .run(forge.access_level("group/sub/project", &bob))
                .expect("member"),
            AccessTier::Maintain
        );
        assert_eq!(
            harness
                .run(forge.access_level("group/sub/project", &bob))
                .expect("not a member"),
            AccessTier::None
        );
        assert!(
            harness
                .run(forge.access_level("group/sub/project", &bob))
                .is_err(),
            "a 502 is no tier"
        );
        let editors = harness
            .run(forge.issue_editors("group/sub/project#3"))
            .expect("three pages");
        assert_eq!(
            editors
                .iter()
                .map(|editor| editor.login.as_str())
                .collect::<Vec<_>>(),
            ["ann", "bob"]
        );
        assert!(
            harness
                .run(forge.issue_editors("group/sub/project#3"))
                .is_err(),
            "a page that is no array is an error"
        );
        let source = |reference: &str| {
            harness
                .run(forge.read_change(reference))
                .expect("change")
                .source_project
        };
        assert_eq!(
            source("group/sub/project!7").as_deref(),
            Some("group/sub/project")
        );
        assert_eq!(
            source("group/sub/project!8").as_deref(),
            Some("fork/project")
        );
        assert_eq!(source("group/sub/project!9"), None);
        assert_eq!(
            harness
                .run(forge.change_size("group/sub/project!7"))
                .expect("size"),
            Some(ChangeSize {
                additions: 12,
                deletions: 3
            })
        );
        assert_eq!(
            harness
                .run(forge.change_size("group/sub/project!7"))
                .expect("no figure"),
            None
        );
        let recorded = harness.finish();
        assert!(
            recorded
                .iter()
                .filter(|request| request.target == GQL)
                .all(|request| request.body.contains("diffStatsSummary"))
        );
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn issue_operations_use_the_documented_rest_paths() {
        let issue_path = format!("{P}/issues/3");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    &format!("{P}/issues"),
                    201,
                    &issue_json(3, "opened"),
                ),
                Exchange::new("PUT", &issue_path, 200, &issue_json(3, "closed")),
                Exchange::new(
                    "GET",
                    &format!("{issue_path}/resource_state_events?per_page=100"),
                    200,
                    r#"[{"id":1,"state":"closed","source_merge_request":{"id":901},"user":{"id":1,"username":"ann"}},
                    {"id":2,"state":"reopened"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{issue_path}/links"),
                    200,
                    r#"[{"id":5000,"iid":4,"project_id":42,"issue_link_id":88,"link_type":"blocks"}]"#,
                ),
                Exchange::new(
                    "POST",
                    &format!("{issue_path}/links"),
                    201,
                    r#"{"link_type":"is_blocked_by"}"#,
                ),
                Exchange::new(
                    "DELETE",
                    &format!("{issue_path}/links/88"),
                    200,
                    r#"{"link_type":"blocks"}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let create = GitLabIssueCreate {
            title: "New".to_owned(),
            description: Some("Body".to_owned()),
            labels: vec!["a".to_owned(), "b".to_owned()],
            assignee_ids: vec![9],
        };
        let created = harness
            .run(client.create_issue(&project(), &create, &NeverCancelled))
            .expect("created");
        assert_eq!(created.labels, ["a", "b"]);
        let update = GitLabIssueUpdate {
            title: Some("Renamed".to_owned()),
            add_labels: vec!["c".to_owned()],
            remove_labels: vec!["a".to_owned()],
            state_event: Some(GitLabStateEventInput::Close),
            ..GitLabIssueUpdate::default()
        };
        harness
            .run(client.update_issue(&project(), 3, &update, &NeverCancelled))
            .expect("updated");
        let events = harness
            .run(client.issue_state_events(&project(), 3, &NeverCancelled))
            .expect("events");
        assert_eq!(
            events[0].closer(),
            Some(GitLabCloser::MergeRequest {
                global_id: "gid://gitlab/MergeRequest/901".to_owned()
            })
        );
        let links = harness
            .run(client.issue_links(&project(), 3, &NeverCancelled))
            .expect("links");
        assert_eq!(links[0].link_type, GitLabIssueLinkType::Blocks);
        harness
            .run(client.create_issue_link(
                &project(),
                3,
                42,
                4,
                &GitLabIssueLinkType::IsBlockedBy,
                &NeverCancelled,
            ))
            .expect("linked");
        harness
            .run(client.delete_issue_link(&project(), 3, 88, &NeverCancelled))
            .expect("unlinked");
        let recorded = harness.finish();
        let body = |index: usize| -> Value {
            serde_json::from_str(&recorded[index].body).expect("json body")
        };
        assert_eq!(
            body(0),
            json!({"title":"New","description":"Body","labels":"a,b","assignee_ids":[9]})
        );
        assert_eq!(
            body(1),
            json!({"title":"Renamed","add_labels":"c","remove_labels":"a","state_event":"close"})
        );
        assert_eq!(
            body(4),
            json!({"target_project_id":"42","target_issue_iid":"4","link_type":"is_blocked_by"})
        );
    }

    #[test]
    fn newest_open_issues_asks_for_open_issues_only() {
        let target = format!(
            "{P}/issues?state=opened&issue_type=issue&order_by=created_at&sort=desc&per_page=2"
        );
        let harness = Harness::new(
            vec![Exchange::new(
                "GET",
                &target,
                200,
                &format!("[{}]", issue_json(5, "opened")),
            )],
            &["glpat-one"],
        );
        let page = harness
            .run(
                harness
                    .client
                    .newest_open_issues(&project(), 2, &NeverCancelled),
            )
            .expect("open page");
        assert!(!page.truncated);
        assert_eq!(page.issues.len(), 1);
    }

    #[test]
    fn newest_issues_reads_one_newest_first_page_and_reports_older_ones() {
        let first = format!(
            "{P}/issues?state=all&issue_type=issue&order_by=created_at&sort=desc&per_page=2"
        );
        let assigned = r#"{"id":1004,"iid":4,"project_id":42,"title":"Issue 4","state":"closed",
            "web_url":"https://gitlab.example.com/group/sub/project/-/issues/4",
            "closed_at":"2026-11-30T10:00:00Z","assignees":[{"id":9,"username":"ann"}]}"#;
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    &first,
                    200,
                    &format!("[{},{}]", issue_json(5, "opened"), assigned),
                )
                .header("X-Next-Page", "2"),
                Exchange::new(
                    "GET",
                    &first,
                    200,
                    &format!("[{}]", issue_json(5, "opened")),
                )
                .header("X-Next-Page", ""),
                Exchange::new(
                    "GET",
                    &first,
                    200,
                    &format!(
                        "[{},{},{}]",
                        issue_json(5, "opened"),
                        issue_json(4, "opened"),
                        issue_json(3, "opened")
                    ),
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let page = harness
            .run(client.newest_issues(&project(), 2, &NeverCancelled))
            .expect("first page");
        assert!(page.truncated);
        assert_eq!(
            page.issues[1].closed_at.as_deref(),
            Some("2026-11-30T10:00:00Z")
        );
        assert_eq!(page.issues[1].assignees[0].username, "ann");
        let page = harness
            .run(client.newest_issues(&project(), 2, &NeverCancelled))
            .expect("only page");
        assert!(!page.truncated);
        assert_eq!(page.issues[0].iid, 5);
        assert_eq!(
            error_kind(harness.run(client.newest_issues(&project(), 2, &NeverCancelled))),
            GitLabErrorKind::LimitExceeded
        );
        for limit in [0, 101] {
            assert_eq!(
                error_kind(harness.run(client.newest_issues(&project(), limit, &NeverCancelled))),
                GitLabErrorKind::InvalidInput
            );
        }
        harness.finish();
    }

    #[test]
    fn recent_issues_follows_the_project_continuation_for_epic_recovery() {
        let first = format!(
            "{P}/issues?state=all&issue_type=issue&order_by=created_at&sort=desc&per_page=100"
        );
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    &first,
                    200,
                    &format!("[{}]", issue_json(5, "opened")),
                )
                .header("X-Next-Page", "2"),
                Exchange::new(
                    "GET",
                    &format!("{first}&page=2"),
                    200,
                    &format!("[{}]", issue_json(4, "closed")),
                )
                .header("X-Next-Page", ""),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let page = harness
            .run(client.recent_issues(&project(), 500, &NeverCancelled))
            .expect("both pages");
        assert!(!page.truncated);
        assert_eq!(
            page.issues
                .iter()
                .map(|issue| issue.iid)
                .collect::<Vec<_>>(),
            [5, 4]
        );
        assert_eq!(
            error_kind(harness.run(client.recent_issues(&project(), 0, &NeverCancelled))),
            GitLabErrorKind::InvalidInput
        );
        harness.finish();
    }

    #[test]
    fn merge_request_operations_use_the_documented_rest_paths() {
        let mr = format!("{P}/merge_requests/7");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    &format!("{P}/merge_requests"),
                    201,
                    &merge_request_json("head", "checking", None),
                ),
                Exchange::new(
                    "GET",
                    &format!("{mr}/approvals"),
                    200,
                    r#"{"approvals_left":1,"approved_by":[{"user":{"id":2,"username":"bob"}}]}"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{mr}/closes_issues?per_page=100"),
                    200,
                    &format!("[{}]", issue_json(3, "opened")),
                ),
                Exchange::new(
                    "GET",
                    &format!("{mr}/diffs?per_page=100"),
                    200,
                    r#"[{"old_path":"a","new_path":"a","diff":"@@ -1 +1 @@"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/compare?from=base&to=head"),
                    200,
                    r#"{"commits":[],"diffs":[{"old_path":"b","new_path":"c","renamed_file":true}]}"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{mr}/notes?sort=asc&per_page=100"),
                    200,
                    &format!("[{}]", note_json(1, "hi")),
                ),
                Exchange::new("POST", &format!("{mr}/notes"), 201, &note_json(2, "reply")),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let create = GitLabMergeRequestCreate {
            source_branch: "feature".to_owned(),
            target_branch: "main".to_owned(),
            title: "Change".to_owned(),
            description: Some("Closes #3".to_owned()),
            labels: vec!["x".to_owned()],
            squash: Some(true),
            remove_source_branch: Some(false),
        };
        let created = harness
            .run(client.create_merge_request(&project(), &create, &NeverCancelled))
            .expect("created");
        assert_eq!(created.base_sha(), Some("base"));
        let approvals = harness
            .run(client.merge_request_approvals(&project(), 7, &NeverCancelled))
            .expect("approvals");
        assert_eq!(approvals.approvals_left, 1);
        assert_eq!(approvals.approved_by[0].user.username, "bob");
        assert_eq!(
            harness
                .run(client.merge_request_closes_issues(&project(), 7, &NeverCancelled))
                .expect("closes")[0]
                .iid,
            3
        );
        assert_eq!(
            harness
                .run(client.merge_request_diffs(&project(), 7, &NeverCancelled))
                .expect("diffs")[0]
                .diff,
            "@@ -1 +1 @@"
        );
        assert!(
            harness
                .run(client.compare(&project(), "base", "head", &NeverCancelled))
                .expect("compare")
                .diffs
                .is_some_and(|diffs| diffs[0].renamed_file)
        );
        assert_eq!(
            harness
                .run(client.merge_request_notes(&project(), 7, &NeverCancelled))
                .expect("notes")
                .len(),
            1
        );
        harness
            .run(client.create_merge_request_note(&project(), 7, "reply", &NeverCancelled))
            .expect("note");
        let recorded = harness.finish();
        let body: Value = serde_json::from_str(&recorded[0].body).expect("create body");
        assert_eq!(
            body,
            json!({"source_branch":"feature","target_branch":"main","title":"Change",
               "description":"Closes #3","labels":"x","squash":true,"remove_source_branch":false})
        );
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn ci_branch_and_membership_operations_use_the_documented_rest_paths() {
        let harness = Harness::new(
            vec![
                Exchange::new("GET", "/api/v4/user", 200, r#"{"id":1,"username":"ann"}"#),
                Exchange::new(
                    "GET",
                    &format!("{P}/members/all/1"),
                    200,
                    r#"{"id":1,"username":"ann","access_level":30}"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/members/all/2"),
                    404,
                    r#"{"message":"404 Not found"}"#,
                ),
                Exchange::new("GET", &format!("{P}/members/all/3"), 403, "{}"),
                Exchange::new(
                    "GET",
                    &format!("{P}/pipelines?sha=head&per_page=100"),
                    200,
                    r#"[{"id":5,"sha":"head","ref":"feature","status":"success"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/pipelines/5/jobs?include_retried=true&per_page=100"),
                    200,
                    r#"[{"id":9,"name":"test","stage":"test","status":"failed","failure_reason":"runner_system_failure"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/pipelines/5/bridges?per_page=100"),
                    200,
                    r#"[{"id":10,"name":"child","status":"success","downstream_pipeline":{"id":6,"project_id":42,"sha":"head","status":"success"}}]"#,
                ),
                Exchange::new(
                    "POST",
                    &format!("{P}/jobs/9/retry"),
                    201,
                    r#"{"id":11,"name":"test","status":"pending"}"#,
                ),
                Exchange::new("GET", &format!("{P}/jobs/9/trace"), 200, "log line\n"),
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/commits/head/refs?type=tag&per_page=100"),
                    200,
                    r#"[{"type":"tag","name":"v1.0.0"},{"type":"branch","name":"main"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/branches?per_page=100"),
                    200,
                    r#"[{"name":"main","protected":true,"commit":{"id":"abc"}}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/repository/branches/feature%2Fx%2E1"),
                    200,
                    r#"{"name":"feature/x.1","protected":false,"commit":{"id":"def"}}"#,
                ),
                Exchange::new(
                    "DELETE",
                    &format!("{P}/repository/branches/feature%2Fx%2E1"),
                    204,
                    "",
                ),
                Exchange::new(
                    "DELETE",
                    &format!("{P}/repository/branches/gone"),
                    404,
                    "{}",
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/protected_branches?per_page=100"),
                    200,
                    r#"[{"name":"main","push_access_levels":[{"access_level":40}],"merge_access_levels":[{"access_level":30}]}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/protected_branches/main"),
                    200,
                    r#"{"name":"main","push_access_levels":[{"access_level":0}],"merge_access_levels":[{"user_id":5}]}"#,
                ),
                Exchange::new("GET", &format!("{P}/protected_branches/feature"), 404, "{}"),
                Exchange::new("GET", &format!("{P}/protected_branches/other"), 500, "{}"),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","merge_method":"rebase_merge","ci_config_path":"ci/main.yml"}"#,
                ),
                Exchange::new(
                    "HEAD",
                    &format!("{P}/repository/files/ci%2Fmain%2Eyml?ref=head"),
                    200,
                    "",
                ),
                Exchange::new("HEAD", &format!("{P}/repository/files/x?ref=head"), 403, ""),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let cancel = &NeverCancelled;
        assert_eq!(
            harness
                .run(client.current_user(cancel))
                .expect("user")
                .username,
            "ann"
        );
        let member = harness
            .run(client.member(&project(), 1, cancel))
            .expect("member")
            .expect("is a member");
        assert!(member.access_level.can_push_and_merge_unprotected());
        assert_eq!(
            harness
                .run(client.member(&project(), 2, cancel))
                .expect("not a member"),
            None
        );
        assert_eq!(
            error_kind(harness.run(client.member(&project(), 3, cancel))),
            GitLabErrorKind::NoPermission
        );
        assert_eq!(
            harness
                .run(client.pipelines_for_sha(&project(), "head", cancel))
                .expect("pipelines")[0]
                .status,
            GitLabCiStatus::Success
        );
        let jobs = harness
            .run(client.pipeline_jobs(&project(), 5, true, cancel))
            .expect("jobs");
        assert_eq!(
            larch_core::gitlab::classify_failure_reason(jobs[0].failure_reason.as_ref()),
            larch_core::gitlab::GitLabFailureClass::Infrastructure
        );
        let bridges = harness
            .run(client.pipeline_bridges(&project(), 5, cancel))
            .expect("bridges");
        assert_eq!(
            bridges[0]
                .downstream_pipeline
                .as_ref()
                .map(|child| child.id),
            Some(6)
        );
        assert_eq!(
            harness
                .run(client.retry_job(&project(), 9, cancel))
                .expect("retry")
                .id,
            11
        );
        assert_eq!(
            harness
                .run(client.job_trace(&project(), 9, cancel))
                .expect("trace"),
            "log line\n"
        );
        assert_eq!(
            harness
                .run(client.commit_tags(&project(), "head", cancel))
                .expect("tags"),
            ["v1.0.0"]
        );
        assert!(
            harness
                .run(client.branches(&project(), cancel))
                .expect("branches")[0]
                .protected
                .expect("told")
        );
        assert_eq!(
            harness
                .run(client.branch(&project(), "feature/x.1", cancel))
                .expect("branch")
                .commit
                .id,
            "def"
        );
        harness
            .run(client.delete_branch(&project(), "feature/x.1", cancel))
            .expect("deleted");
        assert_eq!(
            error_kind(harness.run(client.delete_branch(&project(), "gone", cancel))),
            GitLabErrorKind::NotFoundOrNoAccess
        );
        assert_eq!(
            harness
                .run(client.protected_branches(&project(), cancel))
                .expect("protected")[0]
                .merge_access_levels[0]
                .access_level,
            Some(larch_core::gitlab::GitLabAccessLevel::DEVELOPER)
        );
        assert!(
            harness
                .run(client.protected_branch(&project(), "main", cancel))
                .expect("main")
                .is_some()
        );
        assert_eq!(
            harness
                .run(client.protected_branch(&project(), "feature", cancel))
                .expect("unprotected"),
            None
        );
        assert_eq!(
            error_kind(harness.run(client.protected_branch(&project(), "other", cancel))),
            GitLabErrorKind::Transport
        );
        assert!(
            harness
                .run(client.ci_configured_at(&project(), "head", cancel))
                .expect("ci file")
        );
        assert_eq!(
            error_kind(harness.run(client.repository_file_exists(&project(), "x", "head", cancel))),
            GitLabErrorKind::NoPermission
        );
        harness.finish();
    }

    #[test]
    fn helpers_parse_headers_and_encode_segments() {
        assert_eq!(
            encode_segment("group/sub/my.project"),
            "group%2Fsub%2Fmy%2Eproject"
        );
        assert_eq!(encode_segment("a-b_c~d"), "a-b_c~d");
        let mut headers = HeaderMap::new();
        headers.insert(
            "link",
            r#"<https://h/a?page=1>; rel="prev", <https://h/a?page=3>; rel="next""#
                .parse()
                .expect("header"),
        );
        assert_eq!(next_link(&headers).as_deref(), Some("https://h/a?page=3"));
        headers.insert("retry-after", "not-a-number".parse().expect("header"));
        assert_eq!(retry_after(&headers), None);
        assert_eq!(insufficient_scope(&HeaderMap::new(), b"{}"), None);
        assert_eq!(
            insufficient_scope(&HeaderMap::new(), br#"{"error":"insufficient_scope"}"#).as_deref(),
            Some("api")
        );
    }

    fn project_json(namespace: &str) -> String {
        format!(
            r#"{{"id":42,"path_with_namespace":"group/sub/project","merge_method":"merge"{namespace}}}"#
        )
    }

    fn epic_node(iid: u64, kind: &str) -> String {
        format!(
            r#"{{"id":"gid://gitlab/WorkItem/{iid}0","iid":"{iid}","title":"Ship it","state":"OPEN",
            "reference":"group/sub&{iid}","workItemType":{{"name":"{kind}"}},"widgets":[
            {{"type":"DESCRIPTION","description":"Plan"}},{{"type":"HIERARCHY","parent":null}}]}}"#
        )
    }

    fn types_page(next: Option<&str>, nodes: &str) -> String {
        let info = next.map_or_else(
            || r#"{"hasNextPage":false,"endCursor":null}"#.to_owned(),
            |cursor| format!(r#"{{"hasNextPage":true,"endCursor":"{cursor}"}}"#),
        );
        format!(
            r#"{{"data":{{"namespace":{{"workItemTypes":{{"pageInfo":{info},"nodes":[{nodes}]}}}}}}}}"#
        )
    }

    const ISSUE_TYPE: &str = r#"{"id":"gid://gitlab/WorkItems::Type/1","name":"Issue"}"#;
    const EPIC_TYPE: &str = r#"{"id":"gid://gitlab/WorkItems::Type/8","name":"Epic"}"#;

    #[test]
    fn an_audit_item_is_an_epic_of_the_group_with_its_page() {
        use larch_core::implement_epic::forge::RunForge as _;
        let created = format!(
            r#"{{"data":{{"workItemCreate":{{"workItem":{},"errors":[]}}}}}}"#,
            epic_node(5, "Epic")
        );
        let harness = Harness::new(
            vec![
                Exchange::new("POST", GQL, 200, &types_page(None, EPIC_TYPE)),
                Exchange::new("POST", GQL, 200, &created),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let (reference, url) = harness
            .run(forge.create_audit_item("group/sub", "Ship it", "Plan"))
            .expect("filed");
        assert_eq!(reference, "group/sub&5");
        assert!(url.ends_with("/groups/group/sub/-/epics/5"), "{url}");
        let sent: Value = serde_json::from_str(&harness.finish()[1].body).expect("graphql body");
        let input = &sent["variables"]["input"];
        assert_eq!(input["namespacePath"], json!("group/sub"));
        assert_eq!(input["descriptionWidget"]["description"], json!("Plan"));
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn epic_creation_capabilities_and_project_groups_follow_the_documented_shapes() {
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    P,
                    200,
                    &project_json(
                        r#","namespace":{"id":3,"full_path":"group/sub","kind":"group"}"#,
                    ),
                ),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    &project_json(r#","namespace":{"id":4,"full_path":"ann","kind":"user"}"#),
                ),
                Exchange::new("GET", P, 200, &project_json("")),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    &project_json(r#","namespace":{"id":5,"full_path":"x","kind":"enterprise"}"#),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"namespace":{"availableFeatures":{"hasEpicsFeature":true,"hasBlockedIssuesFeature":false,"hasOkrsFeature":true}}}}"#,
                ),
                Exchange::new("POST", GQL, 200, r#"{"data":{"namespace":null}}"#),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"errors":[{"message":"Field 'availableFeatures' doesn't exist on type 'Namespace'"}]}"#,
                ),
                Exchange::new("POST", GQL, 200, &types_page(Some("t1"), ISSUE_TYPE)),
                Exchange::new("POST", GQL, 200, &types_page(None, EPIC_TYPE)),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItemCreate":{{"workItem":{},"errors":[]}}}}}}"#,
                        epic_node(5, "Epic")
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItemUpdate":{{"workItem":{},"errors":[]}}}}}}"#,
                        epic_node(5, "Epic")
                    ),
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let cancel = &NeverCancelled;
        assert_eq!(
            harness
                .run(client.project_group(&project(), cancel))
                .expect("group")
                .as_str(),
            "group/sub"
        );
        assert_eq!(
            error_kind(harness.run(client.project_group(&project(), cancel))),
            GitLabErrorKind::PersonalNamespace
        );
        for _ in 0..2 {
            assert_eq!(
                error_kind(harness.run(client.project_group(&project(), cancel))),
                GitLabErrorKind::MalformedResponse
            );
        }
        let group = GitLabNamespacePath::parse("group/sub").expect("group");
        let capabilities = harness
            .run(client.epic_capabilities(&group, cancel))
            .expect("capabilities");
        assert!(capabilities.epics && !capabilities.blocking_links);
        assert_eq!(
            error_kind(harness.run(client.epic_capabilities(&group, cancel))),
            GitLabErrorKind::NotFoundOrNoAccess
        );
        assert_eq!(
            error_kind(harness.run(client.epic_capabilities(&group, cancel))),
            GitLabErrorKind::UnsupportedVersion
        );
        let epic = harness
            .run(client.create_group_epic(&group, "Ship it", "Plan", cancel))
            .expect("created epic");
        assert_eq!(epic.work_item_type, GitLabWorkItemType::Epic);
        assert_eq!(epic.iid, 5);
        let mut update = GitLabWorkItemUpdate::new(epic.id);
        update.title = Some("Ship it now".to_owned());
        harness
            .run(client.update_work_item(&update, cancel))
            .expect("title write");
        let recorded = harness.finish();
        let bodies: Vec<Value> = recorded[4..]
            .iter()
            .map(|request| serde_json::from_str(&request.body).expect("graphql body"))
            .collect();
        assert_eq!(bodies[0]["variables"], json!({"path":"group/sub"}));
        assert!(
            bodies[0]["query"]
                .as_str()
                .expect("query")
                .contains("availableFeatures { hasEpicsFeature hasBlockedIssuesFeature }")
        );
        assert_eq!(bodies[4]["variables"]["after"], "t1");
        assert_eq!(
            bodies[5]["variables"]["input"],
            json!({
                "namespacePath": "group/sub",
                "title": "Ship it",
                "workItemTypeId": "gid://gitlab/WorkItems::Type/8",
                "descriptionWidget": {"description": "Plan"},
            })
        );
        assert_eq!(
            bodies[6]["variables"]["input"],
            json!({"id":"gid://gitlab/WorkItem/50","title":"Ship it now"})
        );
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn linked_items_page_keep_unknown_link_types_and_fail_closed() {
        let linked = |link_type: &str, item: &str| {
            format!(r#"{{"linkType":"{link_type}","workItem":{item}}}"#)
        };
        let issue = |id: u64, iid: u64| {
            format!(
                r#"{{"id":"gid://gitlab/WorkItem/{id}","iid":"{iid}","state":"OPEN","reference":"group/sub/project#{iid}","workItemType":{{"name":"Issue"}}}}"#
            )
        };
        let page = |info: &str, nodes: &str| {
            format!(
                r#"{{"data":{{"workItem":{{"widgets":[{{}},{{"type":"LINKED_ITEMS","linkedItems":{{"pageInfo":{info},"nodes":[{nodes}]}}}}]}}}}}}"#
            )
        };
        let group = GitLabNamespacePath::parse("group/sub").expect("group");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &page(
                        r#"{"hasNextPage":true,"endCursor":"l1"}"#,
                        &linked("is_blocked_by", &issue(2, 3)),
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &page(
                        r#"{"hasNextPage":false}"#,
                        &format!(
                            "{},{}",
                            linked("mentioned_in", &issue(4, 5)),
                            linked("blocks", "null")
                        ),
                    ),
                ),
                Exchange::new("POST", GQL, 200, r#"{"data":{"workItem":{"widgets":[]}}}"#),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"workItemAddLinkedItems":{"message":"Successfully linked","errors":[]}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"workItemAddLinkedItems":{"message":"","errors":["Blocked issues are not available"]}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"errors":[{"message":"No more than 10 work items can be modified at the same time."}]}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"workItemRemoveLinkedItems":{"message":"Successfully unlinked","errors":[]}}}"#,
                ),
                Exchange::new("POST", GQL, 200, &types_page(None, ISSUE_TYPE)),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &types_page(None, r#"{"id":"gid://gitlab/8","name":"Epic"}"#),
                ),
                Exchange::new("POST", GQL, 200, &types_page(None, EPIC_TYPE)),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"workItemCreate":{"workItem":null,"errors":["Title is too long"]}}}"#,
                ),
                Exchange::new("POST", GQL, 200, &types_page(None, EPIC_TYPE)),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &format!(
                        r#"{{"data":{{"workItemCreate":{{"workItem":{},"errors":[]}}}}}}"#,
                        epic_node(6, "Issue")
                    ),
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let cancel = &NeverCancelled;
        let leaf = GitLabWorkItemId::parse("gid://gitlab/WorkItem/1").expect("leaf");
        let blocker = GitLabWorkItemId::parse("gid://gitlab/WorkItem/2").expect("blocker");
        let links = harness
            .run(client.linked_items(leaf, cancel))
            .expect("two pages of links");
        assert_eq!(links.len(), 3);
        assert_eq!(links[0].link_type, GitLabIssueLinkType::IsBlockedBy);
        assert_eq!(
            links[0].work_item.as_ref().map(|item| item.id),
            Some(blocker)
        );
        assert_eq!(
            links[1].link_type,
            GitLabIssueLinkType::Other("mentioned_in".to_owned())
        );
        assert_eq!(links[2].link_type, GitLabIssueLinkType::Blocks);
        assert_eq!(links[2].work_item, None);
        assert_eq!(
            harness
                .run(client.linked_items(leaf, cancel))
                .expect("no linked items widget"),
            []
        );
        harness
            .run(client.add_linked_items(
                leaf,
                &[blocker],
                &GitLabIssueLinkType::IsBlockedBy,
                cancel,
            ))
            .expect("linked");
        let error = harness
            .run(client.add_linked_items(leaf, &[blocker], &GitLabIssueLinkType::Blocks, cancel))
            .expect_err("payload errors");
        assert_eq!(error.kind(), GitLabErrorKind::Rejected);
        assert!(
            error
                .to_string()
                .contains("Blocked issues are not available")
        );
        assert_eq!(
            error_kind(harness.run(client.add_linked_items(
                leaf,
                &[blocker],
                &GitLabIssueLinkType::RelatesTo,
                cancel
            ))),
            GitLabErrorKind::Rejected
        );
        harness
            .run(client.remove_linked_items(leaf, &[blocker], cancel))
            .expect("unlinked");
        assert_eq!(
            error_kind(harness.run(client.remove_linked_items(leaf, &[blocker; 11], cancel))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.remove_linked_items(leaf, &[], cancel))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.add_linked_items(
                leaf,
                &[blocker],
                &GitLabIssueLinkType::Other("x".to_owned()),
                cancel
            ))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.create_group_epic(&group, " ", "", cancel))),
            GitLabErrorKind::InvalidInput
        );
        assert_eq!(
            error_kind(harness.run(client.create_group_epic(&group, "t", "/close", cancel))),
            GitLabErrorKind::InvalidInput
        );
        for expected in [
            GitLabErrorKind::FeatureUnavailable,
            GitLabErrorKind::MalformedResponse,
            GitLabErrorKind::Rejected,
            GitLabErrorKind::MalformedResponse,
        ] {
            assert_eq!(
                error_kind(harness.run(client.create_group_epic(&group, "t", "", cancel))),
                expected
            );
        }
        let mut update = GitLabWorkItemUpdate::new(leaf);
        update.title = Some("  ".to_owned());
        assert_eq!(
            error_kind(harness.run(client.update_work_item(&update, cancel))),
            GitLabErrorKind::InvalidInput
        );
        let recorded = harness.finish();
        let bodies: Vec<Value> = recorded
            .iter()
            .map(|request| serde_json::from_str(&request.body).expect("graphql body"))
            .collect();
        assert_eq!(bodies[1]["variables"]["after"], "l1");
        assert_eq!(
            bodies[3]["variables"]["input"],
            json!({"id":"gid://gitlab/WorkItem/1","workItemsIds":["gid://gitlab/WorkItem/2"],"linkType":"BLOCKED_BY"})
        );
        assert_eq!(bodies[4]["variables"]["input"]["linkType"], "BLOCKS");
        assert_eq!(bodies[5]["variables"]["input"]["linkType"], "RELATED");
        assert_eq!(
            bodies[6]["variables"]["input"],
            json!({"id":"gid://gitlab/WorkItem/1","workItemsIds":["gid://gitlab/WorkItem/2"]})
        );
    }

    #[test]
    fn the_description_editor_is_the_last_editor_or_else_the_author() {
        let item = |widgets: &str| {
            format!(
                r#"{{"data":{{"namespace":{{"workItem":{{"author":{{"id":"gid://gitlab/User/7"}},"widgets":{widgets}}}}}}}}}"#
            )
        };
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &item(
                        r#"[{},{"type":"DESCRIPTION","description":"Record.","lastEditedBy":{"id":"gid://gitlab/User/12"}}]"#,
                    ),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    &item(r#"[{"type":"DESCRIPTION","description":null,"lastEditedBy":null}]"#),
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"namespace":{"workItem":{"author":{"id":"gid://gitlab/Group/7"},"widgets":[{"type":"DESCRIPTION","description":""}]}}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"namespace":{"workItem":{"author":{"id":"gid://gitlab/User/7"},"widgets":[]}}}}"#,
                ),
                Exchange::new(
                    "POST",
                    GQL,
                    200,
                    r#"{"data":{"namespace":{"workItem":null}}}"#,
                ),
            ],
            &["glpat-one"],
        );
        let client = &harness.client;
        let group = GitLabNamespacePath::parse("group").expect("group");
        assert_eq!(
            harness.run(client.work_item_editor(&group, 5, &NeverCancelled)),
            Ok((String::from("Record."), 12))
        );
        assert_eq!(
            harness.run(client.work_item_editor(&group, 5, &NeverCancelled)),
            Ok((String::new(), 7))
        );
        for expected in [
            GitLabErrorKind::MalformedResponse,
            GitLabErrorKind::MalformedResponse,
            GitLabErrorKind::NotFoundOrNoAccess,
        ] {
            assert_eq!(
                error_kind(harness.run(client.work_item_editor(&group, 5, &NeverCancelled))),
                expected
            );
        }
        let recorded = harness.finish();
        let body: Value = serde_json::from_str(&recorded[0].body).expect("graphql body");
        assert_eq!(body["variables"], json!({"path":"group","iid":"5"}));
        assert!(
            body["query"]
                .as_str()
                .is_some_and(|query| query.contains("lastEditedBy { id username }"))
        );
    }

    fn merge_request_at(sha: &str, pipeline: &str) -> String {
        merge_request_json(sha, "mergeable", None).replace(
            "\"head_pipeline\":null",
            &format!("\"head_pipeline\":{pipeline}"),
        )
    }

    #[test]
    // One scripted conversation keeps the request order readable end to end.
    #[allow(clippy::too_many_lines)]
    fn the_run_forge_judges_the_gating_pipeline_and_starts_one() {
        use larch_core::implement_epic::forge::{Gate, RunForge, StartResult};
        const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
        let request = format!("{P}/merge_requests/7");
        let merged = r#"{"id":50,"sha":"merge1","ref":"refs/merge-requests/7/merge","status":"failed","project_id":42,"duration":42.7,"web_url":"https://gitlab.example.com/group/sub/project/-/pipelines/50"}"#;
        let commit = format!("{P}/repository/commits/merge1");
        let starts = format!("{P}/merge_requests/7/pipelines");
        let job = r#"[{"id":9,"name":"test","stage":"test","status":"failed","allow_failure":false,
            "failure_reason":"unknown_failure","started_at":"2026-01-01T00:00:00Z",
            "finished_at":"2026-01-01T00:01:00Z","web_url":"https://gitlab.example.com/j/9"}]"#;
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &request, 200, &merge_request_at(HEAD, merged)),
                Exchange::new(
                    "GET",
                    &commit,
                    200,
                    &format!(r#"{{"id":"merge1","parent_ids":["tip","{HEAD}"]}}"#),
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/pipelines/50/jobs?per_page=100"),
                    200,
                    job,
                ),
                Exchange::new(
                    "GET",
                    &format!("{P}/pipelines/50/bridges?per_page=100"),
                    200,
                    "[]",
                ),
                Exchange::new("GET", &request, 200, &merge_request_at(HEAD, merged)),
                Exchange::new(
                    "GET",
                    &commit,
                    200,
                    &format!(r#"{{"id":"merge1","parent_ids":["{HEAD}","tip"]}}"#),
                ),
                Exchange::new("GET", &request, 200, &merge_request_at(HEAD, merged)),
                Exchange::new("GET", &commit, 404, r#"{"message":"404 Commit Not Found"}"#),
                Exchange::new(
                    "GET",
                    &request,
                    200,
                    &merge_request_at(
                        HEAD,
                        r#"{"id":60,"sha":null,"ref":"feature","status":"running"}"#,
                    ),
                ),
                Exchange::new("GET", &format!("{P}/pipelines/60"), 502, "bad gateway"),
                Exchange::new("GET", &request, 200, &merge_request_at(HEAD, "null")),
                Exchange::new(
                    "GET",
                    &request,
                    200,
                    &merge_request_at(HEAD, "null")
                        .replace(&format!("\"sha\":\"{HEAD}\""), "\"sha\":null"),
                ),
                Exchange::new("GET", &request, 200, &merge_request_at("", merged)),
                Exchange::new("GET", &request, 200, &merge_request_at("moved", "null")),
                Exchange::new(
                    "POST",
                    &starts,
                    201,
                    r#"{"id":101,"sha":"head","ref":"refs/merge-requests/7/head","status":"created","web_url":"https://gitlab.example.com/p/101"}"#,
                ),
                Exchange::new(
                    "POST",
                    &starts,
                    400,
                    r#"{"message":{"base":["No stages / jobs for this pipeline."]}}"#,
                ),
                Exchange::new("POST", &starts, 403, ""),
                Exchange::new("POST", &starts, 502, r#"{"message":"502 Bad Gateway"}"#),
                Exchange::new(
                    "GET",
                    &format!("{starts}?per_page=100"),
                    200,
                    r#"[{"id":101,"sha":"head","ref":"refs/merge-requests/7/head","status":"created","created_at":"2026-01-01T00:00:00Z"}]"#,
                ),
                Exchange::new(
                    "GET",
                    P,
                    200,
                    r#"{"id":42,"path_with_namespace":"group/sub/project","merge_method":"merge","ci_config_path":"other/group@ci.yml"}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let change = "group/sub/project!7";
        let Gate::Ours {
            checks,
            url,
            seconds,
            project,
            notes,
            unshown: _,
        } = harness
            .run(forge.gating_ci(change, HEAD))
            .expect("merged results")
        else {
            panic!("a merge commit whose second parent is the head is the head's");
        };
        assert_eq!(checks.len(), 1);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(project.as_deref(), Some("group/sub/project"));
        assert_eq!(
            url.as_deref(),
            Some("https://gitlab.example.com/group/sub/project/-/pipelines/50")
        );
        assert_eq!(
            seconds,
            Some(42),
            "the pipeline's own duration, whole seconds"
        );
        for why in ["the head is the first parent", "the commit is gone"] {
            assert_eq!(
                harness.run(forge.gating_ci(change, HEAD)).expect(why),
                Gate::NotYet,
                "{why}"
            );
        }
        assert_eq!(
            harness
                .run(forge.gating_ci(change, HEAD))
                .expect("a failed pipeline read"),
            Gate::NotYet
        );
        assert_eq!(
            harness.run(forge.gating_ci(change, HEAD)).expect("absent"),
            Gate::Absent(larch_core::implement_epic::ci_absence::Unshown::default())
        );
        for (why, gate) in [
            ("neither head nor pipeline", Gate::NoHead),
            ("a pipeline and no head", Gate::NoHead),
            ("another head and no pipeline", Gate::NotYet),
        ] {
            let read = harness.run(forge.gating_ci(change, HEAD)).expect(why);
            assert_eq!(read, gate, "{why}");
        }
        assert_eq!(
            harness.run(forge.start_ci(change)).expect("started"),
            StartResult::Started {
                id: "101".to_owned(),
                url: "https://gitlab.example.com/p/101".to_owned()
            }
        );
        assert!(matches!(
            harness.run(forge.start_ci(change)).expect("refused"),
            StartResult::Refused(message) if message.contains("No stages / jobs")
        ));
        assert!(
            harness.run(forge.start_ci(change)).is_err(),
            "a bare 403 may be a proxy's: not a refusal"
        );
        assert!(harness.run(forge.start_ci(change)).is_err(), "a 502");
        let pipelines = harness.run(forge.ci_pipelines(change)).expect("pipelines");
        assert_eq!(pipelines[0].git_ref, "refs/merge-requests/7/head");
        assert_eq!(pipelines[0].created, Some(1_767_225_600));
        assert!(
            harness
                .run(forge.ci_configured("group/sub/project", HEAD))
                .expect("configured"),
            "another project's configuration counts"
        );
        harness.finish();
    }

    #[test]
    fn a_branch_read_that_leaves_out_a_fact_fails() {
        use larch_core::implement_epic::forge::RunForge;
        let route = format!("{P}/repository/branches/old");
        let whole = r#"{"name":"old","protected":false,"commit":{"id":"abc"}}"#;
        let named = project_json(r#","default_branch":"main""#);
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &route, 200, whole),
                Exchange::new("GET", P, 200, &named),
                Exchange::new(
                    "GET",
                    &route,
                    200,
                    r#"{"name":"old","commit":{"id":"abc"}}"#,
                ),
                Exchange::new("GET", P, 200, &named),
                Exchange::new("GET", &route, 200, whole),
                Exchange::new("GET", P, 200, &project_json("")),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let read = || harness.run(RunForge::branch(&forge, "group/sub/project", "old"));
        let branch = read().expect("whole").expect("branch");
        assert!(!branch.protected && !branch.default);
        for part in ["whether it is protected", "which branch is the default"] {
            let why = read().expect_err(part);
            assert!(why.detail.contains(part), "{why}");
        }
        harness.finish();
    }

    #[test]
    fn every_open_mr_that_needs_a_branch_is_listed_or_the_read_fails() {
        use larch_core::implement_epic::forge::RunForge;
        let request = |iid: u64, project: u64, source: u64| {
            merge_request_json("abc", "mergeable", None)
                .replace("\"iid\":7", &format!("\"iid\":{iid}"))
                .replace(
                    "\"project_id\":42",
                    &format!("\"project_id\":{project},\"source_project_id\":{source}"),
                )
        };
        let at = |iid: u64, state: &str| {
            request(iid, 42, 42).replace("\"state\":\"opened\"", &format!("\"state\":\"{state}\""))
        };
        let onto = format!("{P}/merge_requests?state=all&target_branch=old&per_page=100");
        let from = "/api/v4/merge_requests?scope=all&state=all&source_branch=old&source_project_id=42&per_page=100";
        let second = format!("{from}&page=2");
        let home = || Exchange::new("GET", P, 200, &project_json(""));
        let harness = Harness::new(
            vec![
                home(),
                Exchange::new(
                    "GET",
                    &onto,
                    200,
                    &format!(
                        "[{},{},{},{}]",
                        request(5, 42, 42),
                        at(9, "locked"),
                        at(10, "merged"),
                        at(11, "closed")
                    ),
                ),
                // An instance that ignores the source filter: another
                // project's branch of the same name is none of ours.
                Exchange::new("GET", from, 200, &format!("[{}]", request(6, 42, 99)))
                    .header("link", &format!(r#"<@BASE@{second}>; rel="next""#)),
                Exchange::new(
                    "GET",
                    &second,
                    200,
                    &format!(
                        "[{},{},{},{},{}]",
                        request(7, 42, 42),
                        request(8, 43, 42),
                        at(12, "locked"),
                        at(13, "merged"),
                        at(14, "closed")
                    ),
                ),
                Exchange::new(
                    "GET",
                    "/api/v4/projects/43",
                    200,
                    r#"{"id":43,"path_with_namespace":"up/project","merge_method":"merge"}"#,
                ),
                home(),
                Exchange::new("GET", &onto, 200, "[]"),
                Exchange::new("GET", from, 403, "{}"),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let read = || harness.run(RunForge::open_changes(&forge, "group/sub/project", "old"));
        let open = read().expect("open");
        // One whose merge is under way still needs the branch.
        assert_eq!(open.onto, ["group/sub/project!5", "group/sub/project!9"]);
        assert_eq!(
            open.from,
            [
                "group/sub/project!7",
                "up/project!8",
                "group/sub/project!12"
            ]
        );
        read().expect_err("a list that can't be read");
        harness.finish();
    }

    /// #9786: every MR from a branch is read, and none that targets it is asked
    /// for: the harness answers no other request.
    #[test]
    fn the_mrs_from_a_branch_are_read_without_those_onto_it() {
        use larch_core::implement_epic::forge::RunForge;
        let from = format!("{P}/merge_requests?state=opened&source_branch=old&per_page=100");
        let second = format!("{from}&page=2");
        let request = |iid: u64| {
            merge_request_json("abc", "mergeable", None)
                .replace("\"iid\":7", &format!("\"iid\":{iid}"))
        };
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &from, 200, &format!("[{}]", request(5)))
                    .header("link", &format!(r#"<@BASE@{second}>; rel="next""#)),
                Exchange::new("GET", &second, 200, &format!("[{}]", request(6))),
                Exchange::new("GET", &from, 403, "{}"),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let read = || harness.run(RunForge::changes_from(&forge, "group/sub/project", "old"));
        assert_eq!(
            read().expect("read"),
            ["group/sub/project!5", "group/sub/project!6"]
        );
        read().expect_err("a list that can't be read");
        harness.finish();
    }

    #[test]
    fn the_gate_s_commit_reads_use_the_documented_rest_paths_and_refuse_partial_answers() {
        use larch_core::implement_epic::forge::{Commit, FailureKind, RunForge};
        let commit = format!("{P}/repository/commits/abc1234");
        let compare = |to: &str| format!("{P}/repository/compare?from=main&to={to}");
        let harness = Harness::new(
            vec![
                Exchange::new(
                    "GET",
                    &format!("{commit}/merge_requests?per_page=100"),
                    200,
                    r#"[{"iid":5,"state":"opened","target_branch":"main"},{"iid":6,"state":"merged","target_branch":"a"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &format!("{commit}/merge_requests?per_page=100"),
                    200,
                    r#"[{"state":"opened","target_branch":"main"}]"#,
                ),
                Exchange::new(
                    "GET",
                    &commit,
                    200,
                    r#"{"id":"abc1234ff","parent_ids":["p1","p2"]}"#,
                ),
                Exchange::new("GET", &commit, 200, r#"[{"id":"abc1234ff"}]"#),
                Exchange::new(
                    "GET",
                    &compare("h1"),
                    200,
                    r#"{"commits":[{"id":"c1"},{"id":"c2"}],"diffs":[]}"#,
                ),
                Exchange::new("GET", &compare("bare"), 200, r#"{"diffs":[]}"#),
                Exchange::new(
                    "GET",
                    &compare("noid"),
                    200,
                    r#"{"commits":[{"title":"x"}]}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let project = "group/sub/project";
        assert_eq!(
            harness
                .run(RunForge::commit_changes(&forge, project, "abc1234"))
                .expect("merge requests"),
            ["group/sub/project!5", "group/sub/project!6"]
        );
        assert!(
            harness
                .run(RunForge::commit_changes(&forge, project, "abc1234"))
                .is_err(),
            "an entry with no iid"
        );
        assert_eq!(
            harness
                .run(RunForge::commit(&forge, project, "abc1234"))
                .expect("commit"),
            Commit {
                id: "abc1234ff".to_owned(),
                parents: vec!["p1".to_owned(), "p2".to_owned()],
            }
        );
        assert!(
            harness
                .run(RunForge::commit(&forge, project, "abc1234"))
                .is_err(),
            "not one object"
        );
        assert_eq!(
            harness
                .run(RunForge::commits_between(&forge, project, "main", "h1"))
                .expect("commits"),
            ["c1", "c2"]
        );
        let bare = harness
            .run(RunForge::commits_between(&forge, project, "main", "bare"))
            .expect_err("no commits list");
        assert_eq!(bare.kind, FailureKind::Other);
        assert!(
            harness
                .run(RunForge::commits_between(&forge, project, "main", "noid"))
                .is_err(),
            "a commit with no id"
        );
        harness.finish();
    }

    #[test]
    fn a_commit_read_needs_a_list_of_parents() {
        use larch_core::implement_epic::forge::RunForge;
        let commit = format!("{P}/repository/commits/abc1234");
        let harness = Harness::new(
            vec![
                Exchange::new("GET", &commit, 200, r#"{"id":"abc1234ff","parent_ids":[]}"#),
                Exchange::new("GET", &commit, 200, r#"{"id":"abc1234ff"}"#),
                Exchange::new(
                    "GET",
                    &commit,
                    200,
                    r#"{"id":"abc1234ff","parent_ids":null}"#,
                ),
                Exchange::new(
                    "GET",
                    &commit,
                    200,
                    r#"{"id":"abc1234ff","parent_ids":"p1"}"#,
                ),
            ],
            &["glpat-one"],
        );
        let forge = GitLabRunForge::new(
            &harness.client,
            larch_core::gitlab::GitLabLifecycleConfig::default(),
            &NeverCancelled,
        );
        let project = "group/sub/project";
        let root = harness.run(RunForge::commit(&forge, project, "abc1234"));
        assert_eq!(root.expect("root").parents, Vec::<String>::new());
        for parents in ["missing", "null", "text"] {
            let read = harness.run(RunForge::commit(&forge, project, "abc1234"));
            assert!(read.is_err(), "{parents}: no list of parents");
        }
        harness.finish();
    }
}
