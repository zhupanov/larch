//! Focused offline coverage for the run-audit compatibility commands.
//!
//! Artifact fixtures exercise the same hostile archived-run handling as the
//! command, while loopback GitHub exchanges keep command-level range and
//! mapping coverage offline.

use super::*;
use crate::github_service::with_test_github_service;
use chrono::{TimeZone, Utc};
use larch_adapters::github::OctocrabGitHubService;
use larch_core::GitHubTransportPolicy;
use larch_test_support::{HttpResponseBuilder, IssueServiceExchange, IssueServiceStub};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::tempdir;

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("fixture parent");
    fs::write(path, contents).expect("fixture file");
}

fn fixture_run(root: &Path) -> PathBuf {
    let run = root.join("larch-logs/implement/run-a");
    fs::create_dir_all(run.join("round-1")).expect("round one");
    fs::create_dir_all(run.join("round-3")).expect("round three");
    write(
        &run,
        "manifest.json",
        r#"{"schema_version":2,"pr_number":7,"started_at":"2026-08-09T12:00:00Z","ended_at":"done","larch_version":"56.2.2","steps_ran":{"step8":true}}"#,
    );
    run
}

fn result(value: &Value) -> &str {
    value["result"].as_str().expect("scan result")
}

fn clean_outcome(kind: AssessmentKind) -> Value {
    let mut value = json!({
        "schema_version": "1",
        "phase": "implement",
        "step": "8",
        "base_ref": "origin/main",
        "head_sha": "abc123",
        "outcome": "clean",
        "reason": "clean-note",
        "assessment_kind": "clean",
    });
    value[match kind {
        AssessmentKind::Guidelines => "guidelines_status",
        AssessmentKind::Invariants => "invariants_status",
    }] = json!("present");
    value
}

fn arguments(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

fn audit_pull_request(number: u64, title: &str, body: &str, merged_at: Option<&str>) -> Value {
    let mut value = json!({
        "number": number,
        "title": title,
        "body": body,
        "base": {"ref": "main"},
        "merged_at": merged_at,
    });
    if merged_at.is_none() {
        value["merged_at"] = Value::Null;
    }
    value
}

fn audit_issue(number: u64, title: &str, body: &str) -> Value {
    let mut issue: Value = serde_json::from_str(include_str!(
        "../../../larch-adapters/fixtures/github_issue.json"
    ))
    .expect("issue fixture");
    issue["number"] = json!(number);
    issue["id"] = json!(number);
    issue["title"] = json!(title);
    issue["body"] = json!(body);
    issue["state"] = json!("closed");
    issue["closed_at"] = json!("2026-08-09T12:00:00Z");
    issue
}

fn open_audit_issue(number: u64, title: &str) -> Value {
    let mut issue = audit_issue(number, title, "");
    issue["state"] = json!("open");
    issue["closed_at"] = Value::Null;
    issue["updated_at"] = json!("2026-08-09T12:00:00Z");
    issue
}

fn audit_comment(body: &str) -> Value {
    let issue = open_audit_issue(7, "[Implement Run Logs Audit 2026 Report]");
    json!({
        "id": 11,
        "node_id": "C_11",
        "url": "https://api.github.com/repos/o/r/issues/comments/11",
        "html_url": "https://github.com/o/r/issues/7#issuecomment-11",
        "body": body,
        "user": issue["user"].clone(),
        "created_at": "2026-08-09T12:00:00Z",
        "updated_at": "2026-08-09T12:00:00Z",
    })
}

fn loopback_service(base: String) -> Arc<dyn Fn() -> OctocrabGitHubService + Send + Sync> {
    Arc::new(move || OctocrabGitHubService::with_test_base(&base))
}

#[test]
#[allow(clippy::too_many_lines)] // One table preserves small Python-compatible scalar boundaries.
#[allow(clippy::cognitive_complexity)] // The boundary table deliberately groups related legacy rules.
fn compatibility_helpers_keep_parser_and_mapping_boundaries() {
    let arguments = [OsString::from("--help")];
    assert!(wants_help(&arguments));
    assert!(!wants_help(&[OsString::from("--hel")]));
    assert_eq!(audit_help("unknown"), ExitCode::SUCCESS);
    assert!(valid_skill("design", "audit-test"));
    assert!(valid_skill("implement", "audit-test"));
    assert!(!valid_skill("other", "audit-test"));

    assert_eq!(normalized_log_root("", "implement"), "larch-logs/implement");
    assert_eq!(
        normalized_log_root("/tmp/larch-logs", "design"),
        "/tmp/larch-logs/design"
    );
    assert_eq!(normalized_log_root("logs/custom", "design"), "logs/custom");
    assert_eq!(
        design_run_id(
            "chore(larch-logs): design run ABCDEF01-2345-6789-ABCD-EF0123456789 (issue #4)"
        ),
        Some("ABCDEF01-2345-6789-ABCD-EF0123456789".to_owned())
    );
    assert_eq!(design_run_id("ordinary"), None);
    assert_eq!(closing_issue("Fixes #12"), Some("12".to_owned()));
    assert_eq!(closing_issue("Closes #12 and closes #13"), None);
    assert_eq!(closing_issue("no closing wire"), None);
    assert!(matches_skill(
        "design",
        "chore(larch-logs): design run ABCDEF01-2345-6789-ABCD-EF0123456789"
    ));
    assert!(!matches_skill(
        "implement",
        "chore(larch-logs): design run ABCDEF01-2345-6789-ABCD-EF0123456789"
    ));
    assert!(matches_audit_title(
        "implement",
        "[Run Logs Audit 2026 Report]"
    ));
    assert!(matches_audit_title(
        "design",
        "[Design Run Logs Audit 2026 Report]"
    ));
    assert!(!matches_audit_title(
        "design",
        "[Run Logs Audit 2026 Report]"
    ));
    assert_eq!(
        frontmatter_last_pr("---\naudited_pr_range:\n  last: \"42\"\n---\n"),
        Some(42)
    );
    assert_eq!(frontmatter_last_pr("body\n---\nlast: 42\n---"), None);
    assert!(valid_full_instant("2026-08-09T12:00:00Z"));
    assert!(valid_full_instant("2026-08-09T12:00+07:00"));
    assert!(!valid_full_instant("2026-08-09"));
    assert_eq!(explicit_pr_number("#42"), Some(42));
    assert_eq!(explicit_pr_number("PR #42"), Some(42));
    assert_eq!(explicit_pr_number("42"), None);

    assert_eq!(
        render_pacific_timestamp(Utc.with_ymd_and_hms(2026, 3, 8, 10, 0, 0).unwrap()),
        "2026-03-08T03:00-07:00"
    );
    assert_eq!(
        pacific_offset_hours(Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap()),
        -8
    );
    assert_eq!(first_sunday(2026, 3).day(), 1);
    assert_eq!(second_sunday(2026, 3).day(), 8);

    assert_eq!(top_frontmatter("---\na: 1\n---\nignored"), "a: 1");
    assert_eq!(top_frontmatter("not frontmatter\n---\n"), "");
    assert_eq!(prior_value("count: 12\n", "count"), 12);
    assert_eq!(prior_value("count: nope\n", "count"), 0);
    assert_eq!(number_value(Some(&json!(12))), 12);
    assert_eq!(number_value(Some(&json!(" 9 "))), 9);
    assert_eq!(number_value(Some(&json!(-1))), 0);
    assert_eq!(value_string(&json!({"a": true}), "a"), "true");
    assert_eq!(value_string(&json!({"a": false}), "a"), "false");
    assert_eq!(value_string(&json!({"a": 2}), "a"), "2");
    assert_eq!(category(&json!({"category": false})), "false");
    assert_eq!(category(&json!({"category": null})), "");
    assert!(json_truthy(Some(&json!([1]))));
    assert!(!json_truthy(Some(&json!([]))));
    assert!(json_truthy(Some(&json!(-1))));
    assert!(!json_truthy(Some(&json!(0))));
    assert_eq!(clean_controls("  line\n\tvalue\u{0000}  "), "linevalue");
    assert_eq!(clean_reason("  line\n\tvalue\u{0000}  "), "line  value");
    assert_eq!(nonempty_or("", "fallback"), "fallback");
    assert_eq!(nonempty_or("value", "fallback"), "value");
}

#[test]
fn audit_title_helpers_keep_the_python_title_and_matching_boundaries() {
    assert_eq!(
        render_audit_title("implement", "3, 1, 2, 002", "T"),
        Some("[Implement Run Logs Audit T Report] PRs #1-#3".to_owned())
    );
    assert_eq!(
        render_audit_title("design", "10,20,30", "T"),
        Some("[Design Run Logs Audit T Report] PRs #10-#30 (3 total)".to_owned())
    );
    assert_eq!(
        render_audit_title("implement", "999999999999999999999999", "T"),
        Some("[Implement Run Logs Audit T Report] PRs #999999999999999999999999".to_owned())
    );
    assert_eq!(render_audit_title("implement", ", ,", "T"), None);
    assert!(matches_audit_title(
        "implement",
        "[Run Logs Audit 2026 Report] old"
    ));
    assert!(matches_audit_title(
        "implement",
        "[Implement Run Logs Audit 2026 Report] old"
    ));
    assert!(matches_audit_title(
        "design",
        "[Design Run Logs Audit 2026 Report] old"
    ));
    assert!(!matches_audit_title(
        "implement",
        "[Run Logs Audit 2026 Report missing"
    ));
    assert!(!matches_audit_title(
        "design",
        "[Design Run Logs Audit 2026\nReport]"
    ));
    assert_eq!(
        parse_utc_instant("2026-08-09"),
        Some(Utc.with_ymd_and_hms(2026, 8, 9, 0, 0, 0).unwrap())
    );
}

#[test]
fn backlog_nudge_uses_a_bounded_typed_read_without_comments() {
    let mut recent = audit_issue(7, "[DONE] [BUG] fixed", "");
    recent["closed_at"] = json!("2026-08-09T02:00:00Z");
    let mut before = audit_issue(8, "[BUG] old", "");
    before["closed_at"] = json!("2026-08-09T01:00:00Z");
    let plain = audit_issue(9, "plain task", "");
    let server = IssueServiceStub::start([IssueServiceExchange::any_json(
        200,
        json!({
            "total_count": 3,
            "incomplete_results": false,
            "items": [recent, before, plain],
        })
        .to_string(),
    )
    .expect("search response")])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());

    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let boundary = parse_utc_instant("2026-08-09T01:00:00Z").expect("boundary");
        let count = with_github_service(async |service, cancellation| {
            bugs_backlog_nudge_count_remote(service, cancellation, &repository, boundary)
                .await
                .map_err(NudgeReadFailure::into_wire)
        })
        .expect("typed search succeeds");
        assert_eq!(count, 1);
    });
    let requests = server.finish().expect("recorded requests");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert!(requests.iter().all(|request| request.method != "POST"));
}

#[test]
fn backlog_nudge_refuses_a_search_that_stops_at_the_page_bound_with_rows_unread() {
    let mut recent = audit_issue(7, "[BUG] fixed", "");
    recent["closed_at"] = json!("2026-08-09T02:00:00Z");
    let page = json!({
        "total_count": 1,
        "incomplete_results": false,
        "items": [recent],
    })
    .to_string();
    let pages = GitHubTransportPolicy::github_com().limits().pages();
    let server = IssueServiceStub::start((0..pages).map(|_| {
        let response = HttpResponseBuilder::new(200)
            .header("content-type", "application/json")
            .expect("content type")
            .header("link", "</search/issues?page=2>; rel=\"next\"")
            .expect("pagination link")
            .body(page.clone().into_bytes())
            .build()
            .expect("paginated search page");
        IssueServiceExchange::any(response)
    }))
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());

    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let boundary = parse_utc_instant("2026-08-09T01:00:00Z").expect("boundary");
        let detail = with_github_service(async |service, cancellation| {
            bugs_backlog_nudge_count_remote(service, cancellation, &repository, boundary)
                .await
                .map_err(NudgeReadFailure::into_wire)
        })
        .expect_err("an unread continuation must refuse the count")
        .into_detail();
        assert!(detail.starts_with("service:"), "{detail}");
        assert!(detail.contains("matches unread"), "{detail}");
    });
    assert_eq!(server.finish().expect("recorded requests").len(), pages);
}

#[test]
fn prior_closure_refuses_ambiguity_and_verifies_one_close() {
    let one = open_audit_issue(7, "[Implement Run Logs Audit 2026 Report]");
    let two = open_audit_issue(8, "[Implement Run Logs Audit 2026 Report]");
    let server = IssueServiceStub::start([IssueServiceExchange::any_json(
        200,
        json!([one, two]).to_string(),
    )
    .expect("prior list")])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let authorization = authorization_request("", "", "", true);
        let outcome = with_github_service(async |service, cancellation| {
            close_priors_remote(
                service,
                cancellation,
                &repository,
                "implement",
                "99",
                &authorization,
            )
            .await
            .map_err(ClosePriorsFailure::into_wire)
        })
        .expect("typed list succeeds");
        assert_eq!(outcome, ClosePriorsOutcome::Ambiguous);
    });
    let requests = server.finish().expect("recorded requests");
    assert_eq!(requests.len(), 1);
    assert!(requests.iter().all(|request| request.method != "POST"));

    let prior = open_audit_issue(7, "[Implement Run Logs Audit 2026 Report]");
    let mut closed = prior.clone();
    closed["state"] = json!("closed");
    closed["closed_at"] = json!("2026-08-09T12:01:00Z");
    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(200, json!([prior.clone()]).to_string())
            .expect("prior list"),
        IssueServiceExchange::any_json(200, prior.to_string()).expect("prior snapshot"),
        IssueServiceExchange::any_json(201, audit_comment("Superseded by #99").to_string())
            .expect("comment response"),
        IssueServiceExchange::any_json(200, closed.to_string()).expect("closed response"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let authorization = authorization_request("", "", "", true);
        let outcome = with_github_service(async |service, cancellation| {
            close_priors_remote(
                service,
                cancellation,
                &repository,
                "implement",
                "99",
                &authorization,
            )
            .await
            .map_err(ClosePriorsFailure::into_wire)
        })
        .expect("typed close succeeds");
        assert_eq!(outcome, ClosePriorsOutcome::Closed(7));
    });
    let requests = server.finish().expect("recorded requests");
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[2].method, "POST");
    assert_eq!(requests[3].method, "PATCH");
    let comment: Value = serde_json::from_slice(&requests[2].body.bytes).expect("comment JSON");
    assert_eq!(comment["body"], "Superseded by #99");
}

#[test]
#[allow(clippy::too_many_lines)] // The fixture intentionally spans every safe artifact reader branch.
#[allow(clippy::cognitive_complexity)] // One archived fixture keeps related hostile-input cases together.
fn artifact_readers_and_review_classifiers_handle_complete_and_degraded_runs() {
    let temporary = tempdir().expect("temporary run");
    let run = fixture_run(temporary.path());
    write(&run, "root-note.md", "root\r\ntext\r\n");
    write(&run, "round-3/round-note.txt", "round\n");
    write(
        &run,
        "round-1/voting-tally.md",
        "| FINDING_A | 0 | 0 | 2 | body | rejected |\n",
    );
    write(
        &run,
        "review-findings-full.jsonl",
        concat!(
            r#"{"id":"OOS_1","phase":"plan-review","outcome":"accepted","category":"wrong-category"}"#,
            "\n",
            r####"{"id":"REJ_1","phase":"code-review","outcome":"rejected","category":false,"prose_body":"### FINDING_A: security"}"####,
            "\n",
            r#"{"id":"RETRO","phase":"retroactive-backfill","outcome":"accepted","category":"security"}"#,
            "\n",
            "not-json\n",
            "[]\n"
        ),
    );
    write(
        &run,
        "code-review-tally.json",
        r#"{"mode":"self-review","accepted_count":2,"rejected_count":"1"}"#,
    );

    let rounds = round_directories(&run);
    assert_eq!(
        rounds.iter().map(|path| run_name(path)).collect::<Vec<_>>(),
        ["round-1", "round-3"]
    );
    assert_eq!(
        read_text(&run.join("root-note.md")),
        Some("root\ntext\n".to_owned())
    );
    assert_eq!(
        manifest_json(&run.join("manifest.json")).expect("manifest JSON")["pr_number"],
        7
    );
    assert_eq!(manifest_json(&run.join("missing.json")), None);
    let (rows, malformed) = ndjson_rows(&run.join("review-findings-full.jsonl"));
    assert_eq!(rows.len(), 3);
    assert!(malformed);
    assert_eq!(
        ndjson_rows(&run.join("missing.ndjson")),
        (Vec::new(), false)
    );
    assert_eq!(
        effective_review_rows(&run, "design", rows.clone(), malformed).len(),
        3
    );
    assert_eq!(
        effective_review_rows(&run, "implement", rows, false).len(),
        2
    );
    assert_eq!(
        effective_review_rows(&run, "implement", Vec::new(), false).len(),
        3
    );

    let required = temporary.path().join("required.tsv");
    fs::write(
        &required,
        "relative_path\tcondition\nmanifest.json\talways\nroot-note.md\talways\nround-*/round-note.txt\talways\n",
    )
    .expect("required fixture");
    assert_eq!(
        result(&required_file_scan(&run, 7, Some(&required))),
        "pass"
    );
    fs::write(&required, "missing.md\talways\n").expect("missing fixture");
    let missing = required_file_scan(&run, 7, Some(&required));
    assert_eq!(result(&missing), "fail");
    assert_eq!(missing["missing"], json!(["missing.md"]));
    fs::write(&required, "root-note.md\tunknown-condition\n").expect("invalid fixture");
    assert_eq!(
        result(&required_file_scan(&run, 7, Some(&required))),
        "error"
    );
    assert_eq!(result(&required_file_scan(&run, 7, None)), "skip");
    assert!(required_glob_hit(&run, "root-note.md"));
    assert!(required_glob_hit(&run, "round-*/round-note.txt"));
    assert!(!required_glob_hit(&run, "missing*.md"));
    assert_eq!(result(&exon_scan(&run, 7)), "fail");

    let reviews = vec![
        json!({"id":"OOS_1","phase":"plan-review","outcome":"accepted","category":"wrong-category"}),
        json!({"id":"OK","phase":"plan-review","outcome":"accepted","category":"security"}),
        json!({"id":"REJ_1","category":false,"prose_body":"### FINDING_X: correctness"}),
    ];
    assert_eq!(mangled_review_rows(&reviews).len(), 1);
    let rejected = rejected_blank_category_scan(&reviews, 7, "rej-category-blank");
    assert_eq!(result(&rejected), "fail");
    assert_eq!(rejected["rej_blank_with_cat_in_prose"], 1);
    assert_eq!(
        result(&rejected_blank_category_scan(
            &[json!({"id":"REJ_2"})],
            7,
            "rej"
        )),
        "pass"
    );

    assert!(invalid_run_directory(&run, "implement").is_none());
    assert!(
        invalid_run_directory(run.parent().expect("skill root"), "implement")
            .expect("skill root rejected")
            .contains("specific run")
    );
    assert!(
        invalid_run_directory(&run, "design")
            .expect("wrong skill rejected")
            .contains("--skill=design")
    );
    assert_eq!(parent_issue_number(&run.join("parent-issue.md")), None);
    write(&run, "parent-issue.md", "ISSUE_NUMBER=12\n");
    assert_eq!(
        parent_issue_number(&run.join("parent-issue.md")),
        Some("12".to_owned())
    );
    assert_eq!(
        parent_issue_candidates(std::slice::from_ref(&run), "12"),
        vec![run.clone()]
    );
    assert!(manifest_epoch(&run) > 0.0);
    assert_eq!(
        manifest_fields(&run.join("manifest.json")),
        (
            "2026-08-09T12:00:00Z".to_owned(),
            "56.2.2".to_owned(),
            String::new()
        )
    );
}

#[test]
#[allow(clippy::too_many_lines)] // Every result branch is an operator-visible audit classification.
#[allow(clippy::cognitive_complexity)] // Related artifact outcomes share one archived run fixture.
fn signal_execution_and_timing_scans_preserve_artifact_evidence() {
    let temporary = tempdir().expect("temporary run");
    let run = fixture_run(temporary.path());
    write(
        &run,
        "round-1/round-meta.json",
        r#"{
          "reviewer_signals":[
            {"ns_retry_reason":"OUTPUT_EMPTY","output_basename":"review.txt","first_pass_trailing_content":true},
            {"ns_retry_reason":"unexpected","output_basename":"other.txt"},
            {"output_basename":"codex-generalist-output.txt","result_kind":"NO_ISSUES_FOUND"}
          ],
          "wrapper_logs":{"codex":"125s elapsed"},
          "coder":{"CODER_TOOL":"codex"}
        }"#,
    );
    write(&run, "round-1/review-ns-retry.txt", "known signal");
    write(&run, "round-1/unlisted-ns-retry.txt", "legacy sidecar");
    write(
        &run,
        "round-3/cursor-ci-stall-one.json",
        r#"{"channel":"nightly"}"#,
    );
    write(&run, "round-3/cursor-ci-stall-two.json", "not-json");
    write(
        &run,
        "round-3/panel-manifest.ndjson",
        concat!(
            r#"{"tool":"codex","slot":"generalist"}"#,
            "\n",
            r#"{"tool":"codex","slot":"codex-plan-generic"}"#,
            "\n",
            r#"{"tool":"cursor","slot":"generalist"}"#,
            "\n"
        ),
    );
    write(&run, "round-3/coder.env", "CODER_TOOL=cursor\n");
    write(
        &run,
        "execution-issues.ndjson",
        concat!(
            r#"{"category":"Warnings","body":"ordinary warning"}"#,
            "\n",
            r#"{"category":"Correctness","body":"Changelog rebase conflict found"}"#,
            "\n"
        ),
    );
    write(
        &run,
        "timing-report.json",
        r#"{"vendor_task_averages":[{"vendor":"codex","task_kind":"codex-review-generic","max_seconds":"130"}],"steps":[{"task":"step 5 code review","elapsed_seconds":80}]}"#,
    );

    let (signals_present, signals) = round_signals(&run);
    assert!(signals_present);
    assert_eq!(signals.len(), 3);
    let retries = ns_retry_scan(&run, 7, "ns-retry-sidecars", signals_present, &signals);
    assert_eq!(result(&retries), "fail");
    assert_eq!(retries["count"], 3);
    assert_eq!(retries["reasons"]["UNKNOWN"], 2);
    let legacy = ns_retry_scan(&run, 7, "ns", false, &[]);
    assert_eq!(result(&legacy), "fail");
    let empty = tempdir().expect("empty run");
    assert_eq!(
        result(&ns_retry_scan(empty.path(), 7, "ns", false, &[])),
        "skip"
    );
    assert!(is_txt_file_name("artifact.txt"));
    assert!(!is_txt_file_name("artifact.md"));
    assert_eq!(
        histogram(&["a".to_owned(), "a".to_owned(), "b".to_owned()])["a"],
        2
    );

    let stalls = cursor_stall_scan(&run, 7, "cursor-ci-stall-causes");
    assert_eq!(result(&stalls), "informational");
    assert_eq!(stalls["count"], 2);
    assert_eq!(stalls["parsed_files"], 1);
    assert_eq!(
        result(&cursor_stall_scan(empty.path(), 7, "cursor")),
        "pass"
    );
    let adherence = codex_adherence_scan(&run, 7, "codex-round1-adherence");
    assert_eq!(result(&adherence), "fail");
    assert_eq!(adherence["rounds_with_generic_codex"], json!([3]));
    assert_eq!(
        result(&codex_adherence_scan(empty.path(), 7, "adherence")),
        "pass"
    );

    assert_eq!(
        result(&execution_categories_scan(&run, 7, "execution")),
        "fail"
    );
    assert_eq!(
        result(&execution_categories_scan(empty.path(), 7, "execution")),
        "skip"
    );
    assert_eq!(
        result(&cache_freshness_scan(&run, 7, "cache", "56.3.0")),
        "informational"
    );
    assert_eq!(
        result(&cache_freshness_scan(&run, 7, "cache", "unknown")),
        "skip"
    );
    write(
        &run,
        "manifest.json",
        r#"{"larch_version":"","steps_ran":{"step8":true}}"#,
    );
    assert_eq!(
        result(&cache_freshness_scan(&run, 7, "cache", "56.3.0")),
        "fail"
    );
    write(
        &run,
        "manifest.json",
        r#"{"larch_version":"56.3.0","steps_ran":{"step8":true}}"#,
    );
    assert_eq!(
        result(&cache_freshness_scan(&run, 7, "cache", "56.3.0")),
        "pass"
    );
    assert_eq!(version_numbers("release-56.3.0"), [56, 3, 0]);
    assert_eq!(version_numbers("none"), [0]);
    assert_eq!(strict_version_tuple("56.3.0"), Some((56, 3, 0)));
    assert_eq!(strict_version_tuple("56.3"), None);
    assert_eq!(result(&changelog_scan(&run, 7, "changelog")), "fail");
    assert_eq!(
        result(&changelog_scan(empty.path(), 7, "changelog")),
        "skip"
    );

    let coder = coder_tool_scan(&run, 7, "coder-tool");
    assert_eq!(result(&coder), "pass");
    assert_eq!(coder["by_round"]["round-1"], "codex");
    assert_eq!(coder["by_round"]["round-3"], "cursor");
    assert_eq!(
        result(&trailing_content_scan(7, "trailing", true, &signals)),
        "fail"
    );
    assert_eq!(
        result(&trailing_content_scan(7, "trailing", false, &[])),
        "skip"
    );
    assert_eq!(
        result(&trailing_content_scan(7, "trailing", true, &[])),
        "pass"
    );
    let waste = codex_waste_scan(&run, 7, "codex-waste");
    assert_eq!(result(&waste), "fail");
    assert_eq!(waste["elapsed_seconds"], 125);
    assert_eq!(codex_timing_elapsed(&run), 130);
    assert_eq!(
        timing_seconds(&json!({"duration_seconds": "12.9"})),
        Some(12)
    );
    assert_eq!(timing_seconds(&json!({"duration_seconds": -1})), None);
    assert_eq!(timing_seconds(&json!({"duration_seconds": "nan"})), None);
}

#[test]
#[allow(clippy::too_many_lines)] // The outcome matrix is the public Step 8 compatibility contract.
fn assessment_and_outcome_scans_distinguish_missing_invalid_and_valid_artifacts() {
    let temporary = tempdir().expect("temporary run");
    let run = fixture_run(temporary.path());
    write(&run, "final-summary.md", "completed\n");

    assert_eq!(
        result(&assessment_scan(
            &run,
            7,
            "guideline-assessment",
            "architectural-guideline-assessment.md",
            AssessmentKind::Guidelines.clean_presentation_note(),
            "clean",
            "deviation",
            "guideline",
        )),
        "informational"
    );
    write(&run, "architectural-guideline-assessment.md", "\n");
    assert_eq!(
        result(&assessment_scan(
            &run,
            7,
            "guideline-assessment",
            "architectural-guideline-assessment.md",
            AssessmentKind::Guidelines.clean_presentation_note(),
            "clean",
            "deviation",
            "guideline",
        )),
        "fail"
    );
    write(
        &run,
        "architectural-guideline-assessment.md",
        &format!("{}\n", AssessmentKind::Guidelines.clean_presentation_note()),
    );
    let clean = assessment_scan(
        &run,
        7,
        "guideline-assessment",
        "architectural-guideline-assessment.md",
        AssessmentKind::Guidelines.clean_presentation_note(),
        "clean",
        "deviation",
        "guideline",
    );
    assert_eq!(result(&clean), "pass");
    assert_eq!(clean["assessment_kind"], "clean");
    write(
        &run,
        "architectural-guideline-assessment.md",
        "deviation noted\n",
    );
    assert_eq!(
        assessment_scan(
            &run,
            7,
            "guideline-assessment",
            "architectural-guideline-assessment.md",
            AssessmentKind::Guidelines.clean_presentation_note(),
            "clean",
            "deviation",
            "guideline",
        )["assessment_kind"],
        "deviation"
    );

    let guideline = || {
        outcome_scan(
            &run,
            7,
            "guideline-ship-outcome",
            AssessmentKind::Guidelines.ship_outcome_sidecar_filename(),
            AssessmentKind::Guidelines,
        )
    };
    assert_eq!(result(&guideline()), "fail");
    write(
        &run,
        "manifest.json",
        r#"{"larch_version":"52.4.15","steps_ran":{"step8":true}}"#,
    );
    assert_eq!(result(&guideline()), "informational");
    write(
        &run,
        "manifest.json",
        r#"{"larch_version":"56.3.0","steps_ran":{"step8":true}}"#,
    );
    write(
        &run,
        AssessmentKind::Guidelines.ship_outcome_sidecar_filename(),
        "\n",
    );
    assert_eq!(result(&guideline()), "fail");
    write(
        &run,
        AssessmentKind::Guidelines.ship_outcome_sidecar_filename(),
        "not JSON\n",
    );
    assert_eq!(result(&guideline()), "fail");
    write(
        &run,
        AssessmentKind::Guidelines.ship_outcome_sidecar_filename(),
        &serde_json::to_string(&clean_outcome(AssessmentKind::Guidelines)).expect("outcome JSON"),
    );
    let valid = guideline();
    assert_eq!(result(&valid), "pass");
    assert_eq!(valid["outcome"], "clean");

    write(
        &run,
        AssessmentKind::Invariants.ship_outcome_sidecar_filename(),
        &serde_json::to_string(&clean_outcome(AssessmentKind::Invariants)).expect("outcome JSON"),
    );
    assert_eq!(
        result(&outcome_scan(
            &run,
            7,
            "invariant-ship-outcome",
            AssessmentKind::Invariants.ship_outcome_sidecar_filename(),
            AssessmentKind::Invariants,
        )),
        "pass"
    );
    write(&run, "manifest.json", r#"{"steps_ran":{"step8":false}}"#);
    assert!(!step8_reachable(
        &run,
        &json!({"steps_ran":{"step8":false}}),
        7
    ));
    assert_eq!(result(&guideline()), "informational");
    assert_eq!(result(&oos_silent_drop_scan(&run, 7, "oos")), "skip");

    category_stats_scan(&[], false, false, false, 7, "design", None);
    category_stats_scan(&[], false, false, false, 7, "implement", None);
    category_stats_scan(
        &[json!({"id":"OOS_1","category":"security"})],
        true,
        true,
        false,
        7,
        "implement",
        None,
    );
    category_stats_scan(&[], true, false, true, 7, "implement", None);
    cross_cutting_scan(&run, 7);
    write(
        &run,
        "manifest.json",
        r#"{"schema_version":2,"pr_number":null,"ended_at":null}"#,
    );
    cross_cutting_scan(&run, 7);
}

#[test]
fn typed_audit_reads_resolve_all_supported_pr_descriptions() {
    let pulls = json!([
        audit_pull_request(
            11,
            "ordinary implementation",
            "Fixes #1",
            Some("2026-08-09T10:00:00Z"),
        ),
        audit_pull_request(
            12,
            "ordinary implementation follow-up",
            "Fixes #2",
            Some("2026-08-09T11:00:00Z"),
        ),
        audit_pull_request(
            13,
            "chore(larch-logs): design run ABCDEF01-2345-6789-ABCD-EF0123456789",
            "",
            Some("2026-08-09T12:00:00Z"),
        ),
    ]);
    let prior = audit_issue(
        90,
        "[Run Logs Audit 2026 Report]",
        "---\naudited_pr_range:\n  last: '11'\n---\n",
    );
    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(200, pulls.to_string()).expect("last PR listing"),
        IssueServiceExchange::any_json(200, pulls.to_string()).expect("since PR listing"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                12,
                "ordinary implementation follow-up",
                "Fixes #2",
                Some("2026-08-09T11:00:00Z"),
            )
            .to_string(),
        )
        .expect("explicit PR"),
        IssueServiceExchange::any_json(200, json!([prior.clone()]).to_string())
            .expect("prior audit list"),
        IssueServiceExchange::any_json(200, prior.to_string()).expect("prior audit body"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                11,
                "ordinary implementation",
                "Fixes #1",
                Some("2026-08-09T10:00:00Z"),
            )
            .to_string(),
        )
        .expect("prior PR"),
        IssueServiceExchange::any_json(200, pulls.to_string()).expect("post-audit PR listing"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());

    with_test_github_service(service, || {
        let repo = repository_ref("o/r").expect("repository ref");
        let resolve = |verbal: &str| {
            with_github_service(async |service, cancellation| {
                resolve_prs_remote(service, cancellation, &repo, "implement", verbal).await
            })
            .expect("typed GitHub service")
        };

        let last = resolve("last 2 PRs");
        assert_eq!(last.numbers, [11, 12]);
        assert!(!last.implicit);

        let since = resolve("since 2026-08-09T10:30:00Z");
        assert_eq!(since.numbers, [12]);

        let explicit = resolve("PR #12");
        assert_eq!(explicit.numbers, [12]);

        let implicit = resolve("");
        assert!(implicit.implicit);
        assert_eq!(implicit.prior, "90");
        assert_eq!(implicit.numbers, [12]);
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 7);
}

#[test]
fn mapping_uses_typed_pr_reads_for_implement_and_design_archives() {
    let temporary = tempdir().expect("temporary run corpus");
    let implement_root = temporary.path().join("larch-logs/implement");
    let parent = implement_root.join("parent-match");
    let fallback = implement_root.join("manifest-match");
    let tied_one = implement_root.join("ambiguous-one");
    let tied_two = implement_root.join("ambiguous-two");
    for directory in [&parent, &fallback, &tied_one, &tied_two] {
        fs::create_dir_all(directory).expect("run directory");
    }
    write(&parent, "parent-issue.md", "ISSUE_NUMBER=12\n");
    write(
        &parent,
        "manifest.json",
        r#"{"started_at":"2026-08-09T12:00:00Z","larch_version":"56.2.2"}"#,
    );
    write(
        &fallback,
        "manifest.json",
        r#"{"started_at":"2026-08-09T13:00:00Z","larch_version":"56.2.3","pr_number":9,"closes_issue":"13"}"#,
    );
    for directory in [&tied_one, &tied_two] {
        write(directory, "parent-issue.md", "ISSUE_NUMBER=14\n");
        write(
            directory,
            "manifest.json",
            r#"{"started_at":"2026-08-09T14:00:00Z","larch_version":"56.2.4"}"#,
        );
    }

    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                8,
                "ordinary implementation",
                "Fixes #12",
                Some("2026-08-09T12:00:00Z"),
            )
            .to_string(),
        )
        .expect("parent PR"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                9,
                "ordinary implementation",
                "No closing issue wire",
                Some("2026-08-09T13:00:00Z"),
            )
            .to_string(),
        )
        .expect("fallback PR"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                10,
                "ordinary implementation",
                "Closes #14",
                Some("2026-08-09T14:00:00Z"),
            )
            .to_string(),
        )
        .expect("ambiguous PR"),
        IssueServiceExchange::any_json(200, "{}").expect("malformed PR response"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    let implementation_arguments = vec![
        OsString::from("--skill"),
        OsString::from("implement"),
        OsString::from("--pr-list"),
        OsString::from("8,9,10,11"),
        OsString::from("--repo"),
        OsString::from("o/r"),
        OsString::from("--log-root"),
        implement_root.into_os_string(),
    ];
    with_test_github_service(service, || {
        assert_eq!(map_runs(&implementation_arguments), ExitCode::SUCCESS);
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 4);

    let design_root = temporary.path().join("larch-logs/design");
    let design_id = "ABCDEF01-2345-6789-ABCD-EF0123456789";
    write(
        &design_root.join(design_id),
        "manifest.json",
        r#"{"started_at":"2026-08-09T15:00:00Z","larch_version":"56.2.5"}"#,
    );
    let server = IssueServiceStub::start([IssueServiceExchange::any_json(
        200,
        audit_pull_request(
            13,
            &format!("chore(larch-logs): design run {design_id}"),
            "",
            Some("2026-08-09T15:00:00Z"),
        )
        .to_string(),
    )
    .expect("design PR")])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    let design_arguments = vec![
        OsString::from("--skill"),
        OsString::from("design"),
        OsString::from("--pr-list"),
        OsString::from("13"),
        OsString::from("--repo"),
        OsString::from("o/r"),
        OsString::from("--log-root"),
        design_root.into_os_string(),
    ];
    with_test_github_service(service, || {
        assert_eq!(map_runs(&design_arguments), ExitCode::SUCCESS);
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 1);
}

#[test]
fn preflight_and_command_input_failures_keep_the_legacy_success_wires() {
    assert_eq!(
        preflight(&arguments(&["--skill", "unknown"])),
        ExitCode::SUCCESS
    );
    assert_eq!(
        preflight(&arguments(&[
            "--skill",
            "implement",
            "--repo",
            "not-a-slug"
        ])),
        ExitCode::SUCCESS
    );
    assert_eq!(
        resolve_prs(&arguments(&[
            "--skill",
            "implement",
            "--repo",
            "not-a-slug"
        ])),
        ExitCode::SUCCESS
    );
    assert_eq!(
        map_runs(&arguments(&[
            "--skill",
            "implement",
            "--pr-list",
            "not-a-number"
        ])),
        ExitCode::FAILURE
    );
}

#[test]
fn compatibility_verb_boundaries_keep_help_and_input_errors_stable() {
    for verb in [
        "preflight",
        "resolve-prs",
        "map-runs",
        "scan-run",
        "compute-counters",
        "pacific-timestamp",
    ] {
        assert_eq!(audit_help(verb), ExitCode::SUCCESS);
    }
    assert_eq!(preflight(&arguments(&["--help"])), ExitCode::SUCCESS);
    assert_ne!(preflight(&arguments(&[])), ExitCode::SUCCESS);
    assert_ne!(
        preflight(&arguments(&["--skill", "implement", "--unexpected"])),
        ExitCode::SUCCESS
    );
    assert_eq!(pacific_timestamp(&[]), ExitCode::SUCCESS);

    assert_eq!(resolve_prs(&arguments(&["--help"])), ExitCode::SUCCESS);
    assert_ne!(resolve_prs(&arguments(&[])), ExitCode::SUCCESS);
    assert_ne!(
        resolve_prs(&arguments(&["--skill", "unexpected"])),
        ExitCode::SUCCESS
    );

    let temporary = tempdir().expect("temporary command directory");
    let root = temporary.path().join("larch-logs/implement");
    let missing_directory = temporary.path().join("missing");
    fs::create_dir_all(&root).expect("log root");
    assert_eq!(map_runs(&arguments(&["--help"])), ExitCode::SUCCESS);
    assert_ne!(map_runs(&arguments(&[])), ExitCode::SUCCESS);
    assert_eq!(
        map_runs(&[
            OsString::from("--skill"),
            OsString::from("implement"),
            OsString::from("--pr-list"),
            OsString::from("bad-token"),
            OsString::from("--log-root"),
            root.into_os_string(),
        ]),
        ExitCode::SUCCESS
    );

    assert_eq!(compute_counters(&arguments(&["--help"])), ExitCode::SUCCESS);
    assert_ne!(compute_counters(&arguments(&[])), ExitCode::SUCCESS);
    assert_ne!(
        compute_counters(&[
            OsString::from("--scan-results-dir"),
            missing_directory.into_os_string(),
        ]),
        ExitCode::SUCCESS
    );

    assert_eq!(scan_run(&arguments(&["--help"])), ExitCode::SUCCESS);
    assert_ne!(scan_run(&arguments(&[])), ExitCode::SUCCESS);
    assert_ne!(
        scan_run(&arguments(&[
            "--skill",
            "unexpected",
            "--pr",
            "7",
            "--scans-tsv",
            "missing.tsv",
        ])),
        ExitCode::SUCCESS
    );
    assert_ne!(
        scan_run(&arguments(&[
            "--skill",
            "implement",
            "--pr",
            "7",
            "--scans-tsv",
            "missing.tsv",
        ])),
        ExitCode::SUCCESS
    );
}

#[test]
fn resolve_command_prints_the_typed_last_pr_result() {
    let server = IssueServiceStub::start([IssueServiceExchange::any_json(
        200,
        json!([audit_pull_request(
            12,
            "ordinary implementation",
            "Fixes #2",
            Some("2026-08-09T12:00:00Z"),
        )])
        .to_string(),
    )
    .expect("last PR listing")])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        assert_eq!(
            resolve_prs(&arguments(&[
                "--skill",
                "implement",
                "--repo",
                "o/r",
                "--verbal-description",
                "last 1 PR",
            ])),
            ExitCode::SUCCESS
        );
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 1);
}

fn merged_pull(number: u64, title: &str, body: &str, merged_at: &str) -> AuditPullRequest {
    AuditPullRequest {
        number,
        title: title.to_owned(),
        body: body.to_owned(),
        base_ref: "main".to_owned(),
        merged_at: Some(merged_at.to_owned()),
    }
}

#[test]
fn issue_search_excludes_audit_noise_and_keeps_implementing_titles() {
    let audit = audit_issue(
        5,
        "[Implement Run Logs Audit 2026-08-01 Report] PRs #1-#2",
        "",
    );
    let design_audit = audit_issue(6, "[Design Run Logs Audit 2026-08-01 Report] PRs #3-#4", "");
    let implementing = open_audit_issue(7, "[IMPLEMENTING] [BUG] EXON rows misclassified");
    let plain = audit_issue(8, "[BUG] EXON rows misclassified", "");
    let mut pull_request = audit_issue(9, "[BUG] EXON fix PR", "");
    pull_request["pull_request"] = json!({
        "url": "https://api.github.com/repos/o/r/pulls/9",
        "html_url": "https://github.com/o/r/pull/9",
        "diff_url": "https://github.com/o/r/pull/9.diff",
        "patch_url": "https://github.com/o/r/pull/9.patch",
    });
    let server = IssueServiceStub::start([IssueServiceExchange::any_json(
        200,
        json!({
            "total_count": 5,
            "incomplete_results": false,
            "items": [audit, design_audit, implementing, plain, pull_request],
        })
        .to_string(),
    )
    .expect("search response")])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let matches = with_github_service(async |service, cancellation| {
            issue_search_remote(service, cancellation, &repository, "EXON misclassified").await
        })
        .expect("typed search succeeds");
        assert_eq!(
            matches.iter().map(|issue| issue.number).collect::<Vec<_>>(),
            [7, 8]
        );
        assert_eq!(issue_state_wire(matches[0].state), "open");
        assert_eq!(issue_state_wire(matches[1].state), "closed");
        assert_eq!(matches[1].closed_at, "2026-08-09T12:00:00Z");
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 1);

    let failing = IssueServiceStub::start([
        IssueServiceExchange::any_json(422, "{}").expect("search failure")
    ])
    .expect("GitHub loopback");
    let service = loopback_service(failing.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let error = with_github_service(async |service, cancellation| {
            issue_search_remote(service, cancellation, &repository, "EXON").await
        })
        .expect_err("degraded read must fail");
        assert!(error.into_detail().contains("gh issue list failed"));
    });
    let _ = failing.finish();
}

#[test]
fn fix_merge_disposition_applies_the_normative_order() {
    // An explicit closing reference beats a plain mention, whatever merges later.
    let outcome = fix_merge_disposition(
        &[
            merged_pull(
                5,
                "follow-up",
                "Refs #12 for context",
                "2026-08-09T15:00:00Z",
            ),
            merged_pull(7, "the fix", "Fixes #12", "2026-08-09T10:00:00Z"),
        ],
        12,
        "2026-08-09T09:00:00Z",
    );
    assert_eq!(
        outcome.matched,
        Some((7, "2026-08-09T10:00:00Z".to_owned()))
    );
    assert!(!outcome.ambiguous);
    assert_eq!(outcome.candidates, [7]);

    // Among tied closing references, the smallest positive delta wins.
    let outcome = fix_merge_disposition(
        &[
            merged_pull(8, "early fix", "Closes #12", "2026-08-09T11:00:00Z"),
            merged_pull(9, "late fix", "Resolved #12", "2026-08-09T12:00:00Z"),
        ],
        12,
        "2026-08-09T10:00:00Z",
    );
    assert_eq!(
        outcome.matched,
        Some((8, "2026-08-09T11:00:00Z".to_owned()))
    );
    assert_eq!(outcome.candidates, [8, 9]);

    // No candidate strictly after creation falls back to the latest merge.
    let outcome = fix_merge_disposition(
        &[
            merged_pull(3, "older", "Fixes #12", "2026-08-09T10:00:00Z"),
            merged_pull(4, "newer", "Fixes #12", "2026-08-09T11:00:00Z"),
        ],
        12,
        "2026-08-09T13:00:00Z",
    );
    assert_eq!(
        outcome.matched,
        Some((4, "2026-08-09T11:00:00Z".to_owned()))
    );

    // An unresolvable tie is reported, never silently suppressed.
    let outcome = fix_merge_disposition(
        &[
            merged_pull(3, "one", "Fixes #12", "2026-08-09T11:00:00Z"),
            merged_pull(4, "two", "Fixes #12", "2026-08-09T11:00:00Z"),
        ],
        12,
        "2026-08-09T10:00:00Z",
    );
    assert_eq!(outcome.matched, None);
    assert!(outcome.ambiguous);
    assert_eq!(outcome.candidates, [3, 4]);

    // A plain mention still counts when no explicit closing reference exists,
    // and `#12` never matches `#123`.
    let outcome = fix_merge_disposition(
        &[
            merged_pull(5, "mention only", "see #12", "2026-08-09T11:00:00Z"),
            merged_pull(6, "other issue", "Fixes #123", "2026-08-09T11:30:00Z"),
        ],
        12,
        "2026-08-09T10:00:00Z",
    );
    assert_eq!(
        outcome.matched,
        Some((5, "2026-08-09T11:00:00Z".to_owned()))
    );

    // Zero candidates leaves the skill on its timing-only fallback.
    let outcome = fix_merge_disposition(
        &[merged_pull(
            6,
            "unrelated",
            "Fixes #99",
            "2026-08-09T11:00:00Z",
        )],
        12,
        "2026-08-09T10:00:00Z",
    );
    assert_eq!(outcome.matched, None);
    assert!(!outcome.ambiguous);
    assert_eq!(outcome.candidates, [] as [u64; 0]);
}

#[test]
fn fix_merge_remote_reads_issue_timing_and_the_bounded_merge_history() {
    let mut issue = audit_issue(12, "[BUG] EXON rows misclassified", "");
    issue["created_at"] = json!("2026-08-09T09:00:00Z");
    let pulls = json!([
        audit_pull_request(7, "the fix", "Fixes #12", Some("2026-08-09T10:00:00Z")),
        audit_pull_request(9, "unrelated", "Fixes #99", Some("2026-08-09T11:00:00Z")),
    ]);
    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(200, issue.to_string()).expect("issue response"),
        IssueServiceExchange::any_json(200, pulls.to_string()).expect("pull listing"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let report = with_github_service(async |service, cancellation| {
            fix_merge_remote(service, cancellation, &repository, 12).await
        })
        .expect("typed reads succeed");
        assert_eq!(report.created_at, "2026-08-09T09:00:00Z");
        assert_eq!(report.closed_at, "2026-08-09T12:00:00Z");
        assert_eq!(
            report.outcome.matched,
            Some((7, "2026-08-09T10:00:00Z".to_owned()))
        );
        assert!(!report.outcome.ambiguous);
        assert_eq!(report.outcome.candidates, [7]);
    });
    let requests = server.finish().expect("recorded requests");
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.method == "GET"));
}

#[test]
fn comment_refuses_without_authorization_before_any_network() {
    // No loopback service exists here, so any network attempt would fail loudly.
    assert_eq!(
        comment(&arguments(&[
            "--repo",
            "o/r",
            "--issue",
            "7",
            "--body-file",
            "missing.md",
        ])),
        ExitCode::from(EXIT_MUTATION_REFUSED)
    );
}

#[test]
fn comment_proves_the_exact_read_back_and_reports_write_failures() {
    let body = "**Additional data from PRs #1-#2:** recurrence noted\n";
    let posted = audit_comment(body);
    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(201, posted.to_string()).expect("comment response"),
        IssueServiceExchange::any_json(200, json!([posted]).to_string()).expect("comment list"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let authorization = authorization_request("", "", "", true);
        let url = with_github_service(async |service, cancellation| {
            comment_remote(service, cancellation, &authorization, &repository, 7, body).await
        })
        .expect("verified comment succeeds");
        assert_eq!(url, "https://github.com/o/r/issues/7#issuecomment-11");
    });
    let requests = server.finish().expect("recorded requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[1].method, "GET");
    let sent: Value = serde_json::from_slice(&requests[0].body.bytes).expect("comment JSON");
    assert_eq!(sent["body"], body);

    let failing =
        IssueServiceStub::start(
            [IssueServiceExchange::any_json(422, "{}").expect("write failure")],
        )
        .expect("GitHub loopback");
    let service = loopback_service(failing.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let authorization = authorization_request("", "", "", true);
        let error = with_github_service(async |service, cancellation| {
            comment_remote(
                service,
                cancellation,
                &authorization,
                &repository,
                7,
                "body",
            )
            .await
        })
        .expect_err("failed write must surface");
        assert_eq!(error.into_detail(), "comment-write-failed");
    });
    let _ = failing.finish();
}

#[test]
fn label_check_requires_an_exact_case_sensitive_match() {
    let labels = json!([{
        "id": 9,
        "node_id": "L_9",
        "url": "https://api.github.com/repos/o/r/labels/audit-report",
        "name": "audit-report",
        "description": "Audit reports",
        "color": "ededed",
        "default": false,
    }]);
    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(200, labels.to_string()).expect("label list"),
        IssueServiceExchange::any_json(200, labels.to_string()).expect("label list"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let present = |label: &str| {
            with_github_service(async |service, cancellation| {
                label_present_remote(service, cancellation, &repository, label).await
            })
            .expect("typed label list succeeds")
        };
        assert!(present("audit-report"));
        assert!(!present("Audit-Report"));
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 2);

    let failing =
        IssueServiceStub::start([IssueServiceExchange::any_json(422, "{}").expect("list failure")])
            .expect("GitHub loopback");
    let service = loopback_service(failing.base_url().to_owned());
    with_test_github_service(service, || {
        let repository = repository_ref("o/r").expect("repository ref");
        let error = with_github_service(async |service, cancellation| {
            label_present_remote(service, cancellation, &repository, "audit-report").await
        })
        .expect_err("failed read must surface");
        assert!(error.into_detail().contains("gh label list failed"));
    });
    let _ = failing.finish();
}

#[test]
fn version_helpers_keep_the_strict_window_contract() {
    assert_eq!(strict_window_version("35.0.0"), Some((35, 0, 0)));
    assert_eq!(strict_window_version("v35.0.0"), Some((35, 0, 0)));
    assert_eq!(strict_window_version("  35.0.0  "), Some((35, 0, 0)));
    assert_eq!(strict_window_version("34.0.0-rc1"), None);
    assert_eq!(strict_window_version("1.2"), None);
    assert_eq!(strict_window_version("1.2.3.4"), None);
    assert_eq!(strict_window_version("vv1.2.3"), None);

    // Numeric per-component comparison, never a naive string sort.
    assert!(version_window_decision(Some((1, 10, 0)), "1.9.999"));
    assert!(version_window_decision(Some((35, 0, 0)), "34.0.0, 34.0.1"));
    // Overlap with any audited run stays in scope.
    assert!(!version_window_decision(Some((35, 0, 0)), "34.0.0,35.0.0"));
    // A parse gap on either side proposes.
    assert!(!version_window_decision(Some((35, 0, 0)), "34.0.0-rc1"));
    assert!(!version_window_decision(None, "34.0.0"));
    // An empty audited set cannot prove post-dating.
    assert!(!version_window_decision(Some((35, 0, 0)), ""));
}

#[test]
fn typed_audit_resolution_rejects_each_ambiguous_or_incomplete_range() {
    let prior = audit_issue(
        90,
        "[Run Logs Audit 2026 Report]",
        "---\naudited_pr_range:\n  last: '11'\n---\n",
    );
    let no_new_pulls = json!([audit_pull_request(
        11,
        "ordinary implementation",
        "Fixes #1",
        Some("2026-08-09T10:00:00Z"),
    )]);
    let server = IssueServiceStub::start([
        IssueServiceExchange::any_json(200, "[]").expect("no prior audit"),
        IssueServiceExchange::any_json(200, json!([prior.clone()]).to_string())
            .expect("malformed prior list"),
        IssueServiceExchange::any_json(
            200,
            audit_issue(90, "[Run Logs Audit 2026 Report]", "not frontmatter").to_string(),
        )
        .expect("malformed prior body"),
        IssueServiceExchange::any_json(200, json!([prior.clone()]).to_string())
            .expect("unmerged prior list"),
        IssueServiceExchange::any_json(200, prior.clone().to_string()).expect("unmerged prior"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(11, "ordinary implementation", "", None).to_string(),
        )
        .expect("unmerged PR"),
        IssueServiceExchange::any_json(200, json!([prior.clone()]).to_string())
            .expect("no-new prior list"),
        IssueServiceExchange::any_json(200, prior.to_string()).expect("no-new prior"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                11,
                "ordinary implementation",
                "",
                Some("2026-08-09T10:00:00Z"),
            )
            .to_string(),
        )
        .expect("no-new prior PR"),
        IssueServiceExchange::any_json(200, no_new_pulls.to_string()).expect("no-new listing"),
        IssueServiceExchange::any_json(200, "[]").expect("empty last range"),
        IssueServiceExchange::any_json(200, "[]").expect("empty since range"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(12, "", "", Some("2026-08-09T12:00:00Z")).to_string(),
        )
        .expect("empty explicit title"),
        IssueServiceExchange::any_json(
            200,
            audit_pull_request(
                13,
                "chore(larch-logs): design run ABCDEF01-2345-6789-ABCD-EF0123456789",
                "",
                Some("2026-08-09T12:00:00Z"),
            )
            .to_string(),
        )
        .expect("wrong explicit title"),
    ])
    .expect("GitHub loopback");
    let service = loopback_service(server.base_url().to_owned());

    with_test_github_service(service, || {
        let repo = repository_ref("o/r").expect("repository ref");
        let resolve_error = |verbal: &str| {
            with_github_service(async |service, cancellation| {
                resolve_prs_remote(service, cancellation, &repo, "implement", verbal).await
            })
            .expect_err("incomplete range must fail")
            .into_detail()
        };

        assert!(resolve_error("since last audit").contains("no prior audit-report"));
        assert!(resolve_error("since last audit").contains("malformed or missing frontmatter"));
        assert!(resolve_error("since last audit").contains("could not get mergedAt"));
        assert!(resolve_error("since last audit").contains("no new PRs merged"));
        assert!(resolve_error("last 1 PR").contains("empty PR list"));
        assert!(resolve_error("since 2026-08-09").contains("must be a full instant"));
        assert!(resolve_error("since 2026-08-09T12:00:00Z").contains("no PRs merged after"));
        assert!(resolve_error("#12").contains("could not resolve PR #12 title"));
        assert!(resolve_error("#13").contains("does not match"));
        assert!(resolve_error("arbitrary prose").contains("unrecognized verbal description"));
    });
    assert_eq!(server.finish().expect("recorded requests").len(), 14);
}
