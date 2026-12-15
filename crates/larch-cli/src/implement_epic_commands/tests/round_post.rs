//! `round-post` on a GitHub pull request (#9268): GitHub answers a pull
//! request's comment with a `/pull/<n>` URL, and the post is read back once
//! and reported once, through the real GitHub binding on a fake GitHub.
#[cfg(test)]
mod round_post_tests {
    use super::super::{World, lines};
    use crate::{
        github_service::with_test_github_service,
        implement_epic_commands::{RoundPostArgs, binding::set_test_forge, steps::round_post},
    };
    use larch_adapters::github::OctocrabGitHubService;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        rounds::compose_comment,
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::{IssueServiceExchange, IssueServiceStub};
    use serde_json::{Value, json};
    use std::sync::Arc;

    const URL: &str = "https://github.com/o/r/pull/7#issuecomment-11";
    const COMMENTS: &str = "/repos/o/r/issues/7/comments";

    /// Comment 11 on pull request `o/r#7`, as GitHub answers it.
    fn comment(body: &str) -> String {
        let issue: Value = serde_json::from_str(include_str!(
            "../../../../larch-adapters/fixtures/github_issue.json"
        ))
        .expect("issue fixture");
        json!({
            "id": 11,
            "node_id": "C_11",
            "url": "https://example.test/repos/o/r/issues/comments/11",
            "html_url": URL,
            "body": body,
            "user": issue["user"],
            "created_at": "2026-12-01T00:00:00Z",
            "updated_at": "2026-12-01T00:00:00Z",
        })
        .to_string()
    }

    #[test]
    fn a_round_file_posted_on_a_pull_request_is_posted_once() {
        let world = World::new(ForgeKind::GitHub, "o/r#1");
        set_test_forge(None);
        let mut step = Step::new("s1", StepKind::Issue, Some("o/r#2"));
        step.mr = vec!["o/r#7".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        let content = "1. blocking: a finding.\n";
        let dir = world.run.step_dir("s1").expect("step dir");
        std::fs::write(dir.join("findings-1.md"), content).expect("round file");
        let body = compose_comment("s1", "findings-1.md", "findings", content).expect("body");
        let server = IssueServiceStub::start([
            IssueServiceExchange::json("POST", COMMENTS, 201, comment(&body)).expect("post"),
            IssueServiceExchange::json(
                "GET",
                format!("{COMMENTS}?per_page=100"),
                200,
                format!("[{}]", comment(&body)),
            )
            .expect("read-back"),
        ])
        .expect("stub");
        let base = server.base_url().to_owned();
        let posted = with_test_github_service(
            Arc::new(move || OctocrabGitHubService::with_test_base(&base)),
            || {
                round_post(&RoundPostArgs {
                    run: world.run.dir.clone(),
                    step: "s1".to_owned(),
                    file: "findings-1.md".to_owned(),
                    what: Some("findings".to_owned()),
                    pr: None,
                })
            },
        );
        assert_eq!(lines(posted), ["posted findings-1.md o/r#7"]);
        let requests = server.finish().expect("stub finished");
        assert_eq!(
            requests
                .iter()
                .map(|request| request.method.as_str())
                .collect::<Vec<_>>(),
            ["POST", "GET"],
            "one post and its read-back"
        );
    }
}
