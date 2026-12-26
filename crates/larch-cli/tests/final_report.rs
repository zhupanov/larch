//! End-to-end `final-report write` and `final-report step18b` composition.
//!
//! The fixtures below are the artifact set a recorded `/implement` run
//! leaves in its temporary root, reduced to the files the terminal report
//! reads. Assertions pin the rendered bytes the retired Python owner produced
//! for the same inputs.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use larch_core::{DuplicatePolicy, KvDocument, ParseOptions};
use larch_test_support::ClaudeProject;
use tempfile::TempDir;

const RUN_ID: &str = "20260808-120000-abcdef";

struct Run {
    _sandbox: TempDir,
    tmpdir: PathBuf,
}

impl Run {
    fn create() -> Self {
        let sandbox = TempDir::new().expect("sandbox");
        let root = sandbox.path().canonicalize().expect("canonical sandbox");
        let tmpdir = root.join("implement-tmpdir");
        let run_dir = tmpdir.join("larch-logs").join("implement").join(RUN_ID);
        fs::create_dir_all(&run_dir).expect("run directory");
        Self {
            _sandbox: sandbox,
            tmpdir,
        }
    }

    fn run_dir(&self) -> PathBuf {
        self.tmpdir
            .join("larch-logs")
            .join("implement")
            .join(RUN_ID)
    }

    fn write(&self, relative: &str, body: &str) {
        let path = self.tmpdir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent directory");
        }
        fs::write(path, body).expect("fixture write");
    }

    fn command(&self, verb: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
        command
            .arg("final-report")
            .arg(verb)
            .arg("--implement-tmpdir")
            .arg(&self.tmpdir)
            // Keep the delegated Python verbs unreachable so the assertions
            // cover the Rust composition and its documented degraded sections.
            .env_remove("CLAUDE_PLUGIN_ROOT")
            .env_remove("CLAUDE_CODE_EFFORT_LEVEL")
            .env_remove("CLAUDE_EFFORT")
            .env_remove("LARCH_TEST_PLUGIN_VERSION");
        command
    }
}

/// A shipped run with review tallies, timing, filed OOS issues, and a manifest.
fn shipped_run() -> Run {
    let run = Run::create();
    run.write(
        "parent-issue.md",
        &format!("ISSUE_NUMBER=4242\nRUN_ID={RUN_ID}\n"),
    );
    run.write(
        "session-env.sh",
        "REPO=character-ai/larch\nMODE=implement\nWORKFLOW_PATH=standard\nREPO_UNAVAILABLE=true\n",
    );
    run.write(
        "ship-pr-state.sh",
        "PR_NUMBER=8260\nPR_URL=https://github.com/character-ai/larch/pull/8260\n\
DURATION=00:41:07\nLINES_PR_NUMBER=8260\nLINES_STATUS=ok\nCODE_ADDED=1204\n\
CODE_DELETED=1470\nLOGS_ADDED=88\nLOGS_DELETED=0\n",
    );
    run.write("run-flags.sh", "FORCE_REQUESTED=false\n");
    let run_dir = format!("larch-logs/implement/{RUN_ID}");
    run.write(
        &format!("{run_dir}/manifest.json"),
        r#"{"schema_version": 2, "skill": "implement", "status": "done",
            "pr_number": 8260, "larch_version": "56.2.2",
            "model_roster": {"main": "claude-opus-4-8"}, "effort": "high",
            "steps_ran": {}, "run_id": "20260808-120000-abcdef",
            "issue_number": 4242, "started_at": "2026-08-08T12:00:00Z"}"#,
    );
    run.write(
        &format!("{run_dir}/plan-review-tally.json"),
        r#"{"phase": "plan-review", "accepted_count": 3, "rejected_count": 5}"#,
    );
    run.write(
        &format!("{run_dir}/code-review-tally.json"),
        r#"{"phase": "code-review", "accepted_count": 2, "rejected_count": 6}"#,
    );
    run.write(
        &format!("{run_dir}/timing-report.json"),
        r#"{"total_hms": "00:41:07", "total_seconds": 2467}"#,
    );
    run.write(
        &format!("{run_dir}/oos-issues.ndjson"),
        "{\"body\": \"- **Filed URL**: https://github.com/character-ai/larch/issues/8261\\n\"}\n",
    );
    run.write(
        &format!("{run_dir}/difficulty-rating.json"),
        r#"{"predicted_tier": "MODERATE", "applied_tier": "HARD",
            "floors_applied": ["plan-size"]}"#,
    );
    run.write(
        &format!("{run_dir}/token-report.json"),
        r#"{"claude": {"totals": {"total": 1200000}},
            "BUCKETS_claude": {"input": 100000, "cache_read": 900000,
                               "cache_create_5m": 150000, "cache_create_1h": 0,
                               "output": 50000}}"#,
    );
    run
}

fn seed_rust_step5_round_without_meta(run: &Run) {
    let round = format!("larch-logs/implement/{RUN_ID}/round-1");
    run.write(
        &format!("{round}/findings-classification.tsv"),
        concat!(
            "finding_id\tfinding_reviewers\tvoting_result\tv1_vote\tv1_severity\tv2_vote\tv2_severity\tv3_vote\tv3_severity\tscope\n",
            "FINDING_1\tcodex-generalist-output.txt\trejected\tNO\tminor\tNO\tminor\tNO\tminor\tin_scope\n",
        ),
    );
    run.write(
        &format!("{round}/collector-results.env"),
        "TOOL=codex\nSTATUS=OK\nREVIEWER_FILE=codex-generalist-output.txt\n",
    );
    run.write(
        &format!("{round}/panel-manifest.ndjson"),
        "{\"slot\":\"generalist\",\"tool\":\"codex\",\"output\":\"codex-generalist-output.txt\"}\n",
    );
    run.write(
        "timing-ledger.tsv",
        concat!(
            "v1\tround\t-\timplement\t-\t1\t100\t220\t-\t-\t-\t-\t1\n",
            "v1\tvendor\t-\t-\t-\tcodex\treview\t110\t200\t-\tcodex-generalist-output.txt\t-\tcomplete\n",
        ),
    );
}

fn kv(stdout: &str) -> BTreeMap<String, String> {
    KvDocument::parse(stdout, ParseOptions::legacy())
        .expect("KEY=value envelope")
        .select(DuplicatePolicy::Last)
}

fn summary(path: &Path) -> String {
    fs::read_to_string(path).expect("rendered summary")
}

#[test]
fn write_composes_the_terminal_summary_for_a_shipped_run() {
    let run = shipped_run();
    let output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let values = kv(&stdout);
    assert_eq!(values.get("STATUS").map(String::as_str), Some("ok"));
    assert_eq!(values.get("COMMENT_URL").map(String::as_str), Some(""));
    assert!(output.status.success(), "stdout: {stdout}");

    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert_eq!(
        body,
        format!(
            "## Review Phase Detail\n\
\n\
No review rounds completed.\n\
\n\
## /implement run {RUN_ID}: pr-created\n\
\n\
- **Outcome**: \u{2705} DONE\n\
- **Path**: standard\n\
- **Duration**: 00:41:07\n\
- **Cost**: \u{1f4b0} TOTAL ~$3.14: Claude $3.14, Codex-default $0.00, Codex-mini $0.00, \
Cursor $0.00, Claude (subprocess) $0.00  |  Tokens: 1200k\n\
- **Issue**: #4242: https://github.com/character-ai/larch/issues/4242\n\
- **PR**: #8260: https://github.com/character-ai/larch/pull/8260\n\
- **Plan review**: 3/8 accepted\n\
- **Difficulty**: predicted MODERATE, applied HARD, floor raised\n\
- **Dynamic archetypes**: unknown\n\
- **Code review**: 2/8 accepted\n\
- **Lines (PR diff)**: code +1204/-1470, larch-logs +88/-0\n\
- **OOS filed**: 1: https://github.com/character-ai/larch/issues/8261\n\
- **Exec issues**: 0\n\
- **Warnings**: 0\n\
- **Run log**: provider `unknown`, skill `implement`, run ID `{RUN_ID}`\n\
- **Main agent model**: claude-opus-4-8\n\
- **Effort**: high\n\
- **Larch version**: 56.2.2\n\
\n\
<!-- larch:run-summary v=1 -->\n"
        )
    );
    // The committed run-log copy is written whenever `--comment-only` is absent.
    assert_eq!(summary(&run.run_dir().join("final-summary.md")), body);
}

#[test]
fn the_summary_names_the_model_that_its_cost_is_for() {
    let run = shipped_run();
    let run_dir = format!("larch-logs/implement/{RUN_ID}");
    run.write(
        &format!("{run_dir}/manifest.json"),
        r#"{"schema_version": 2, "model_roster": {"main": "glm-5.2"}}"#,
    );
    run.write(
        &format!("{run_dir}/token-report.json"),
        r#"{"claude": {"totals": {"total": 1000000}}, "claude_model": "claude-opus-5-6",
            "BUCKETS_claude": {"input": 1000000}}"#,
    );
    let output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    assert!(output.status.success(), "{output:?}");
    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert!(
        body.contains("- **Main agent model**: claude-opus-5-6\n"),
        "{body}"
    );
    assert!(body.contains("TOTAL ~$4.00: Claude $4.00,"), "{body}");

    // The same holds for a report with nothing to price.
    run.write(
        &format!("{run_dir}/token-report.json"),
        r#"{"claude": {"totals": {"total": 0}}, "claude_model": "claude-opus-5-6"}"#,
    );
    let output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    assert!(output.status.success(), "{output:?}");
    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert!(
        body.contains("- **Main agent model**: claude-opus-5-6\n"),
        "{body}"
    );
}

#[test]
fn a_run_with_no_manifest_is_priced_at_the_model_it_names() {
    let run = shipped_run();
    fs::remove_file(run.run_dir().join("manifest.json")).expect("remove manifest");
    let repository = TempDir::new().expect("repository");
    let project = ClaudeProject::at(repository.path());
    let transcript = project.transcript(
        ".claude",
        "s",
        "{\"type\":\"assistant\",\"message\":{\"model\":\"claude-opus-4-8\"}}\n",
    );
    let output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .current_dir(&project.repository)
        .envs(project.environment(""))
        .env("LARCH_CLAUDE_SOURCE_FILE", project.snapshot(&transcript))
        .output()
        .expect("final-report write");
    assert!(output.status.success(), "{output:?}");
    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert!(
        body.contains("- **Main agent model**: claude-opus-4-8\n"),
        "{body}"
    );
    assert!(body.contains("Claude $3.14,"), "{body}");
}

#[test]
fn write_never_embeds_the_temporary_root_or_a_credential() {
    let run = shipped_run();
    let _output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert!(!body.contains(&run.tmpdir.display().to_string()));
    assert!(!body.contains("ghp_"));
}

#[test]
fn write_renders_a_completed_rust_step5_round_without_round_meta() {
    let run = shipped_run();
    seed_rust_step5_round_without_meta(&run);
    assert!(!run.run_dir().join("round-1/round-meta.json").exists());

    let output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert!(!body.contains("No review rounds completed."), "{body}");
    assert!(
        body.contains("| 1 | 0 | 0 | 0 | 0 | 2m 00s | N/A | 0 |"),
        "{body}"
    );
    assert!(body.contains("### Round 1 reviewer timing"), "{body}");
    assert!(body.contains("codex/generalist"), "{body}");
}

#[test]
fn write_degrades_missing_timing_token_and_findings_inputs() {
    let run = Run::create();
    run.write(
        "parent-issue.md",
        &format!("ISSUE_NUMBER=0\nRUN_ID={RUN_ID}\n"),
    );
    run.write("session-env.sh", "REPO_UNAVAILABLE=true\n");
    let output = run
        .command("write")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    assert!(output.status.success());
    let body = summary(&run.tmpdir.join("summary-final.md"));
    assert!(body.contains("- **Duration**: N/A\n"));
    assert!(body.contains("- **Cost**: N/A\n"));
    assert!(body.contains("- **Issue**: N/A\n"));
    assert!(body.contains("- **Plan review**: N/A\n"));
    assert!(body.contains("- **Code review**: N/A\n"));
    assert!(body.contains("- **Lines (PR diff)**: N/A\n"));
    assert!(body.contains("- **OOS filed**: 0\n"));
    assert!(!body.contains("- **Difficulty**:"));
    assert!(!body.contains("- **PR**:"));
}

#[test]
fn write_uses_the_fixed_test_version_without_a_manifest() {
    let run = Run::create();
    run.write(
        "parent-issue.md",
        &format!("ISSUE_NUMBER=0\nRUN_ID={RUN_ID}\n"),
    );
    run.write("session-env.sh", "REPO_UNAVAILABLE=true\n");
    let output = run
        .command("write")
        .env("LARCH_TEST_PLUGIN_VERSION", "test-version")
        .arg("--skip-tracking-upsert")
        .output()
        .expect("final-report write");
    assert!(output.status.success());
    assert!(
        summary(&run.tmpdir.join("summary-final.md"))
            .contains("- **Larch version**: test-version\n")
    );
}

#[test]
fn write_rejects_a_traversing_run_identifier() {
    let run = Run::create();
    run.write("parent-issue.md", "ISSUE_NUMBER=0\nRUN_ID=../escape\n");
    let output = run.command("write").output().expect("final-report write");
    let values = kv(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(values.get("STATUS").map(String::as_str), Some("failed"));
    assert_eq!(
        values.get("ERROR").map(String::as_str),
        Some("invalid RUN_ID (path-traversal characters rejected)")
    );
    assert!(!output.status.success());
}

#[test]
fn write_rejects_an_unknown_cost_override_key() {
    let run = shipped_run();
    let output = run
        .command("write")
        .arg("--cost-overrides-json")
        .arg(r#"{"LARCH_NOT_A_RATE": "1"}"#)
        .output()
        .expect("final-report write");
    let values = kv(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(values.get("STATUS").map(String::as_str), Some("failed"));
    assert_eq!(
        values.get("ERROR").map(String::as_str),
        Some("final report render failed: unknown cost override key: LARCH_NOT_A_RATE")
    );
}

#[test]
fn step18b_emits_the_contract_and_refreshes_the_summary() {
    let run = shipped_run();
    fs::write(run.tmpdir.join(".step16-16a-done"), "").expect("marker");
    let output = run
        .command("step18b")
        .arg("--step17-emitted")
        .arg("false")
        .output()
        .expect("final-report step18b");
    let values = kv(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(values.get("EMIT_BODY").map(String::as_str), Some("true"));
    assert_eq!(values.get("WFR_RC").map(String::as_str), Some("0"));
    assert_eq!(
        values.get("STEP17_EMITTED_PRESENT").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        values.get("SNAPSHOT_OK").map(String::as_str),
        Some("absent")
    );
    assert_eq!(values.get("ERROR").map(String::as_str), Some(""));
    assert!(output.status.success());
    assert!(run.tmpdir.join("summary-final.md").is_file());
}

#[cfg(unix)]
#[test]
fn step18b_composes_a_missing_step16_through_the_verified_rust_entrypoint() {
    use std::os::unix::fs::PermissionsExt as _;

    let run = shipped_run();
    let plugin = run.tmpdir.join("plugin");
    let launcher = plugin.join("scripts/larch.sh");
    fs::create_dir_all(launcher.parent().expect("launcher parent")).expect("plugin scripts");
    fs::write(
        &launcher,
        "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" > \"$IMPLEMENT_TMPDIR/delegated-step16.argv\"\nprintf '%s\\n' \"$CLAUDE_PLUGIN_ROOT\" > \"$IMPLEMENT_TMPDIR/delegated-plugin-root\"\n",
    )
    .expect("launcher");
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).expect("launcher mode");

    let output = run
        .command("step18b")
        .arg("--step17-emitted")
        .arg("false")
        .env("CLAUDE_PLUGIN_ROOT", &plugin)
        .output()
        .expect("final-report step18b");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(run.tmpdir.join("delegated-step16.argv")).expect("delegated argv"),
        format!(
            "implement step-16-16a --implement-tmpdir {}\n",
            run.tmpdir.display()
        )
    );
    assert_eq!(
        fs::read_to_string(run.tmpdir.join("delegated-plugin-root"))
            .expect("delegated plugin root"),
        format!("{}\n", plugin.canonicalize().expect("plugin root").display())
    );
}

#[test]
fn step18b_suppresses_the_body_when_step17_already_emitted_an_identical_one() {
    let run = shipped_run();
    fs::write(run.tmpdir.join(".step16-16a-done"), "").expect("marker");
    let first = run
        .command("step18b")
        .arg("--step17-emitted")
        .arg("false")
        .output()
        .expect("first step18b");
    assert!(first.status.success());
    let second = run
        .command("step18b")
        .arg("--step17-emitted")
        .arg("true")
        .output()
        .expect("second step18b");
    let values = kv(&String::from_utf8_lossy(&second.stdout));
    assert_eq!(values.get("EMIT_BODY").map(String::as_str), Some("false"));
    assert_eq!(
        values.get("STEP17_EMITTED_PRESENT").map(String::as_str),
        Some("true")
    );
    assert_eq!(values.get("SNAPSHOT_OK").map(String::as_str), Some("true"));
}

#[cfg(unix)]
#[test]
fn step18_composite_forwards_effort_metadata_to_the_nested_final_report() {
    use std::os::unix::fs::PermissionsExt as _;

    let run = Run::create();
    run.write(
        "session-env.sh",
        &format!("LARCH_RUN_ID={RUN_ID}\nNO_LOGS_COMMIT=true\n"),
    );
    let plugin = run.tmpdir.join("plugin");
    let launcher = plugin.join("scripts/larch.sh");
    fs::create_dir_all(launcher.parent().expect("launcher parent")).expect("plugin scripts");
    fs::write(
        &launcher,
        r#"#!/bin/sh
set -eu
case "$1:$2" in
  final-report:step18b)
    printf '%s|%s\n' "${CLAUDE_CODE_EFFORT_LEVEL-}" "${CLAUDE_EFFORT-}" > "$IMPLEMENT_TMPDIR/step18-effort.txt"
    printf '## /implement run fixture: merged\n' > "$IMPLEMENT_TMPDIR/summary-final.md"
    printf 'EMIT_BODY=false\nWFR_RC=0\nSTEP17_EMITTED_PRESENT=true\nSNAPSHOT_OK=true\nERROR=\n'
    ;;
  run-log:prepare-terminal-snapshot)
    printf 'SESSION_TRANSCRIPT_STATUS=captured\nTERMINAL_SNAPSHOT_STATUS=prepared\n'
    ;;
  stall-recovery:normalize-outcome)
    printf 'IMPLEMENT_NORMALIZED_OUTCOME=merged\n'
    ;;
  token:report|token:mark|timing:report|timing:mark)
    ;;
  *)
    printf 'unexpected child: %s %s\n' "$1" "$2" >&2
    exit 64
    ;;
esac
"#,
    )
    .expect("launcher");
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).expect("launcher mode");

    let output = Command::new(env!("CARGO_BIN_EXE_larch"))
        .current_dir(&run.tmpdir)
        .env("IMPLEMENT_TMPDIR", &run.tmpdir)
        .env("CLAUDE_PLUGIN_ROOT", &plugin)
        .env("CLAUDE_CODE_EFFORT_LEVEL", "high")
        .env("CLAUDE_EFFORT", "legacy-high")
        .args([
            "implement",
            "step-18-gate-logs-flush",
            "--implement-tmpdir",
            run.tmpdir.to_str().expect("temporary root"),
            "--stall-tracking-memory",
            "false",
            "--step17-emitted",
            "true",
        ])
        .output()
        .expect("implement step-18-gate-logs-flush");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(run.tmpdir.join("step18-effort.txt")).expect("effort capture"),
        "high|legacy-high\n"
    );
}
