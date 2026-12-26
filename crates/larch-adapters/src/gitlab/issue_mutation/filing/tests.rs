//! GitLab issue filing against the stateful loopback tracker from
//! `larch_test_support`, whose answers follow GitLab's API documentation.

#[cfg(test)]
mod gitlab_filing_tests {
    use super::super::{GitLabIssueCreateRequest, issue_url_matches};
    use crate::{
        github::{DependencyTargetCheck, LiveMutationRequest},
        gitlab::{
            GitLabClient, GitLabCredentialSource, GitLabIssueMutationOwner, GlabCredentialSource,
        },
    };
    use larch_core::{
        ExternalProcessRunner, IMPLEMENTING_PREFIX,
        epic_forge::{EpicForgeErrorKind, EpicMutation},
        gitlab::{GitLabHost, GitLabLifecycleConfig, GitLabProjectPath, GitLabTransportPolicy},
    };
    use larch_test_support::{
        FakeProcessRunner, IssueTracker, NeverCancelled, ProcessOutputBuilder, TRACKER_USER,
        serve_gitlab,
    };
    use std::sync::Arc;

    fn host() -> GitLabHost {
        GitLabHost::parse("gitlab.example.com").expect("host")
    }

    fn project() -> GitLabProjectPath {
        GitLabProjectPath::parse("g/p").expect("project")
    }

    async fn client(base: &str) -> GitLabClient {
        let runner: Arc<dyn ExternalProcessRunner> = Arc::new(FakeProcessRunner::new([Ok(
            ProcessOutputBuilder::success()
                .stdout(b"glpat-filing\n".to_vec())
                .build(),
        )]));
        let cwd = std::env::current_dir().expect("cwd");
        let source: Box<dyn GitLabCredentialSource> =
            Box::new(GlabCredentialSource::new(runner, &cwd, host()));
        GitLabClient::for_test(base, source, GitLabTransportPolicy::for_host(host()))
            .await
            .expect("client")
    }

    fn operator() -> LiveMutationRequest<'static> {
        LiveMutationRequest {
            context_file: None,
            operator_mode: true,
            run_id: "",
            trusted_root: None,
            test_deny: false,
        }
    }

    fn request(title: &str, body: &str) -> GitLabIssueCreateRequest {
        GitLabIssueCreateRequest {
            project: project(),
            title: title.to_owned(),
            body: body.to_owned(),
            labels: vec!["bug".to_owned()],
            assign_authenticated_user: true,
        }
    }

    #[tokio::test]
    async fn create_assigns_the_authenticated_user_and_reads_the_issue_back() {
        let served = serve_gitlab(IssueTracker::with_open_issues(2)).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let created = owner
            .create(&NeverCancelled, &operator(), &request("New", "Body"))
            .await
            .expect("created");
        assert_eq!(created.number, 3);
        assert_eq!(created.url, "https://gitlab.example.com/g/p/-/issues/3");
        let tracker = served.snapshot();
        assert_eq!(tracker.issues[&3].assignees, [TRACKER_USER]);
        assert_eq!(tracker.issues[&3].labels, ["bug"]);
        assert_eq!(
            owner
                .existing_labels(
                    &project(),
                    &["bug".to_owned(), "missing".to_owned()],
                    &NeverCancelled
                )
                .await,
            ["bug"]
        );
        served.stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn an_assignment_the_read_back_does_not_show_names_the_orphan_to_close() {
        let mut tracker = IssueTracker::with_open_issues(1);
        tracker.drop_assignees = true;
        let served = serve_gitlab(tracker).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let failure = owner
            .create(&NeverCancelled, &operator(), &request("New", "Body"))
            .await
            .expect_err("read-back must fail");
        assert_eq!(failure.error.reason(), "invalid-read-back");
        assert_eq!(failure.orphan, Some(2));
        owner
            .close_created(&NeverCancelled, &project(), 2)
            .await
            .expect("orphan closed");
        assert!(!served.snapshot().issues[&2].open);
        served.stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn refusals_happen_before_any_gitlab_write() {
        let served = serve_gitlab(IssueTracker::with_open_issues(1)).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let denied = LiveMutationRequest {
            operator_mode: false,
            ..operator()
        };
        let reason = |result: Result<_, crate::github::IssueCreateFailure>| {
            result.expect_err("refused").error.reason().to_owned()
        };
        assert_eq!(
            reason(
                owner
                    .create(&NeverCancelled, &denied, &request("New", "Body"))
                    .await
            ),
            "unauthorized-mutation:no-context"
        );
        assert_eq!(
            reason(
                owner
                    .create(
                        &NeverCancelled,
                        &operator(),
                        &request(&format!("{IMPLEMENTING_PREFIX}New"), "Body")
                    )
                    .await
            ),
            "lifecycle-title-prefix"
        );
        assert_eq!(served.snapshot().issues.len(), 1);
        let token = format!("ghp_{}", "a".repeat(36));
        owner
            .create(
                &NeverCancelled,
                &operator(),
                &request(&format!("Leak {token}"), "Body"),
            )
            .await
            .expect("redacted create");
        assert!(!served.snapshot().issues[&2].title.contains(&token));
        served.stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn quick_action_lines_are_escaped_and_titles_trimmed_before_filing() {
        let served = serve_gitlab(IssueTracker::with_open_issues(1)).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let request = GitLabIssueCreateRequest {
            labels: Vec::new(),
            ..request("  Path trace  ", "Trace:\n/usr/lib/x.so\n/close\n")
        };
        owner
            .create(&NeverCancelled, &operator(), &request)
            .await
            .expect("escaped create");
        let filed = &served.snapshot().issues[&2];
        assert_eq!(filed.title, "Path trace");
        assert_eq!(filed.body, "Trace:\n\\/usr/lib/x.so\n\\/close\n");
        served.stub.finish().expect("stub");
    }

    #[tokio::test]
    async fn blocking_links_follow_the_group_features_and_fail_closed_before_18_3() {
        let served = serve_gitlab(IssueTracker::with_open_issues(2)).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let capabilities = owner
            .blocking_capabilities(&project(), &NeverCancelled)
            .await
            .expect("capabilities");
        assert!(capabilities.blocking_links);
        let (authorization, path) = (operator(), project());
        let link = |present| {
            owner.set_blocked_by(
                &NeverCancelled,
                &authorization,
                &path,
                (2, 1),
                present,
                DependencyTargetCheck::Enforce,
            )
        };
        assert_eq!(link(true).await, Ok(EpicMutation::Applied));
        assert_eq!(link(true).await, Ok(EpicMutation::AlreadyInDesiredState));
        assert_eq!(served.snapshot().issues[&2].blocked_by, [1]);
        assert_eq!(link(false).await, Ok(EpicMutation::Applied));
        assert_eq!(served.snapshot().issues[&2].blocked_by, [] as [u64; 0]);
        let denied = LiveMutationRequest {
            operator_mode: false,
            ..operator()
        };
        assert_eq!(
            owner
                .set_blocked_by(
                    &NeverCancelled,
                    &denied,
                    &project(),
                    (2, 1),
                    true,
                    DependencyTargetCheck::Enforce
                )
                .await
                .expect_err("refused")
                .kind(),
            EpicForgeErrorKind::Permission
        );
        {
            let mut tracker = served.tracker.lock().expect("tracker");
            tracker.blocking_links = false;
        }
        assert!(
            !owner
                .blocking_capabilities(&project(), &NeverCancelled)
                .await
                .expect("capabilities")
                .blocking_links
        );
        served.tracker.lock().expect("tracker").before_18_3 = true;
        assert_eq!(
            owner
                .blocking_capabilities(&project(), &NeverCancelled)
                .await
                .expect_err("old GitLab")
                .kind(),
            EpicForgeErrorKind::Unavailable
        );
        served.stub.finish().expect("stub");
    }

    #[test]
    fn an_issue_url_must_name_the_host_project_and_iid() {
        let project = project();
        let host = host();
        assert!(issue_url_matches(
            "https://gitlab.example.com/g/p/-/issues/3",
            &host,
            &project,
            3
        ));
        for url in [
            "http://gitlab.example.com/g/p/-/issues/3",
            "https://elsewhere.example.com/g/p/-/issues/3",
            "https://gitlab.example.com:8443/g/p/-/issues/3",
            "https://gitlab.example.com/g/other/-/issues/3",
            "https://gitlab.example.com/g/p/-/issues/4",
            "https://gitlab.example.com/g/p/-/issues/3?x=1",
            "not a url",
        ] {
            assert!(!issue_url_matches(url, &host, &project, 3), "{url}");
        }
    }

    #[tokio::test]
    async fn closing_a_source_posts_its_note_once_and_reads_the_issue_back_closed() {
        let served = serve_gitlab(IssueTracker::with_open_issues(2)).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let note = "Converted to epic g&4.\n/close";
        owner
            .close_with_note(&NeverCancelled, &operator(), &project(), 1, note)
            .await
            .expect("closed");
        owner
            .close_with_note(&NeverCancelled, &operator(), &project(), 1, note)
            .await
            .expect("already closed");
        let tracker = served.snapshot();
        assert!(!tracker.issues[&1].open);
        assert_eq!(
            tracker.issues[&1].notes,
            ["Converted to epic g&4.\n\\/close"]
        );
        let denied = LiveMutationRequest {
            operator_mode: false,
            ..operator()
        };
        let error = owner
            .close_with_note(&NeverCancelled, &denied, &project(), 2, note)
            .await
            .expect_err("denied");
        assert!(error.reason().starts_with("unauthorized-mutation"));
        let error = owner
            .close_with_note(&NeverCancelled, &operator(), &project(), 9, note)
            .await
            .expect_err("missing");
        assert_eq!(error.reason(), "read-failed");
        assert!(served.snapshot().issues[&2].open);
    }

    #[tokio::test]
    async fn a_protected_target_refuses_a_blocking_link_and_keeps_its_links() {
        let served = serve_gitlab(IssueTracker::with_open_issues(2)).expect("tracker");
        let client = client(served.stub.base_url()).await;
        let owner = GitLabIssueMutationOwner::new(&client, GitLabLifecycleConfig::default());
        let (authorization, path) = (operator(), project());
        let label = GitLabLifecycleConfig::default()
            .label(larch_core::gitlab::GitLabLifecycle::Implementing)
            .expect("label")
            .to_owned();
        let done = GitLabLifecycleConfig::default()
            .label(larch_core::gitlab::GitLabLifecycle::Done)
            .expect("label")
            .to_owned();
        let set_link = |present, check| {
            owner.set_blocked_by(
                &NeverCancelled,
                &authorization,
                &path,
                (2, 1),
                present,
                check,
            )
        };
        let link = |check| set_link(true, check);
        let set = |labels: Vec<String>, body: &str| {
            let mut tracker = served.tracker.lock().expect("tracker");
            let issue = tracker.issues.get_mut(&2).expect("issue");
            issue.labels = labels.into_iter().collect();
            issue.body = body.to_owned();
            drop(tracker);
        };
        for (labels, body) in [
            (vec![label.clone()], "plain"),
            (vec![label.clone(), done], "plain"),
            (vec!["needs-clarification".to_owned()], "plain"),
            (Vec::new(), "<!--  larch:plan:start -->"),
        ] {
            set(labels, body);
            for check in [
                DependencyTargetCheck::Enforce,
                DependencyTargetCheck::SkipKeywordTriage,
            ] {
                assert_eq!(
                    link(check).await.expect_err("protected").kind(),
                    EpicForgeErrorKind::Conflict,
                    "{body}"
                );
            }
        }
        set(Vec::new(), "leaks a private key");
        assert_eq!(
            link(DependencyTargetCheck::Enforce)
                .await
                .expect_err("security")
                .kind(),
            EpicForgeErrorKind::Conflict
        );
        assert_eq!(served.snapshot().issues[&2].blocked_by, [] as [u64; 0]);
        assert_eq!(
            link(DependencyTargetCheck::SkipKeywordTriage).await,
            Ok(EpicMutation::Applied)
        );
        set(vec![label], "plain");
        assert_eq!(
            set_link(false, DependencyTargetCheck::SkipKeywordTriage)
                .await
                .expect_err("protected")
                .kind(),
            EpicForgeErrorKind::Conflict
        );
        assert_eq!(served.snapshot().issues[&2].blocked_by, [1]);
    }
}
