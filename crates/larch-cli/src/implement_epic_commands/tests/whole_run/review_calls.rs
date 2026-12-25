//! Rule 3's review calls on both fake forges, through `review-cli` as the
//! verb runs: the fake panel reads its staging directory, prints a session
//! id on its first call and resumes it later, answers between the markers,
//! and fails once, fails twice, times out past the watchdog, loses its
//! session, and reports usage, as the scenario's script says.
use super::{
    super::names,
    harness::{Harness, reference},
    panel::Call,
    served::{open_pr, serve},
};
use crate::implement_epic_commands::bindings::set_test_var;
use larch_core::implement_epic::{
    forge::ForgeKind,
    table::{Step, StepKind},
};
use std::path::Path;

/// The fake panel's session ids, less their counters.
const CODEX: &str = "0199a213-81c0-7800-8aa1-";
const CURSOR: &str = "62455177-16ee-4324-b2cf-";
const CLAUDE: &str = "4d3c2b1a-0f9e-4d8c-a7b6-";

/// Step `s1`'s reviewer calls in run `run` on `pr`.
struct Reviewers<'a> {
    harness: &'a Harness,
    run: &'a str,
    pr: &'a str,
}

/// What a call printed: its exit and its lines.
type Printed = (u8, Vec<String>);

impl Reviewers<'_> {
    /// One call, as the owner's brief makes it: the reviewer's brief, its
    /// own clone, then `review-cli`.
    fn call(&self, cli: &str, round: &str, attempt: &str) -> Printed {
        let (harness, run, pr) = (self.harness, self.run, self.pr);
        let template = reference("v2/review.md");
        let prs = format!("prs={pr}");
        let printed = harness.ok(&[
            "brief",
            "--run",
            run,
            "--step",
            "s1",
            "--role",
            "review",
            "--reviewer",
            cli,
            "--number",
            round,
            "--template",
            &template,
            "--set",
            &prs,
        ]);
        let brief = printed[0].strip_prefix("brief ").expect("brief").to_owned();
        let cloned = harness.ok(&["clone", "--run", run, "--step", "s1", "--prs", pr]);
        let clone = cloned[0].split('\t').nth(1).expect("clone").to_owned();
        let argv = [
            "review-cli",
            "--run",
            run,
            "--step",
            "s1",
            "--cli",
            cli,
            "--role",
            "review",
            "--round",
            round,
            "--attempt",
            attempt,
            "--brief",
            &brief,
            "--clone",
            &clone,
            "--prs",
            pr,
        ];
        let outcome = harness
            .run(&argv)
            .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
        (outcome.code, outcome.lines)
    }
}

/// A call that failed, exit 2, its last line starting `why`.
fn failed((code, lines): &Printed, why: &str) {
    assert_eq!(*code, 2, "{lines:?}");
    assert!(
        lines.last().is_some_and(|line| line.starts_with(why)),
        "{lines:?}"
    );
}

/// A call answered in session `answered` that wrote `file`.
fn wrote((code, lines): &Printed, answered: &str, file: &str) {
    assert_eq!(*code, 0, "{lines:?}");
    assert_eq!(lines[1], format!("answered {answered}"), "{lines:?}");
    assert_eq!(lines.last(), Some(&format!("wrote {file}")), "{lines:?}");
}

fn codex(n: u32) -> String {
    format!("codex {CODEX}{n:012}")
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn review_calls(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let issue = harness.child(n.app, 5);
    harness.plan(vec![Step::new("s1", StepKind::Issue, Some(&issue))]);
    harness.loop_start(None).expect("loop-start");
    let (run, _) = harness.start_session(1);
    harness.ok(&["step", "--run", &run, "start", "s1"]);
    let pr = format!("{}{}7", n.app, n.change);
    let (_, head) = open_pr(&harness, &run, "s1", &pr, "x.txt", "X\n", "Closes #5.\n");

    let reviewers = Reviewers {
        harness: &harness,
        run: &run,
        pr: &pr,
    };
    rounds_one_and_two(&reviewers, &head);
    round_three(&reviewers);
    read_as_scripted(&harness);
    usage_rows(&run);
    harness.finish();
    harness
}

/// Rounds 1 and 2 of the panel's calls.
fn rounds_one_and_two(reviewers: &Reviewers<'_>, head: &str) {
    let harness = reviewers.harness;
    // Codex fails once, then answers its retry in a new session.
    harness.panel.script("codex", &[Call::Fail, Call::Answer]);
    let first = reviewers.call("codex", "1", "1");
    failed(
        &first,
        "failed exit 1: error: the reviewer's server hung up",
    );
    let second = reviewers.call("codex", "1", "2");
    wrote(&second, &codex(1), "findings-1-codex.md");

    // Cursor fails twice: Codex reviews round 1 alone.
    harness.panel.script("cursor", &[Call::Fail, Call::Fail]);
    for attempt in ["1", "2"] {
        let lines = reviewers.call("cursor", "1", attempt);
        failed(&lines, "failed ");
    }

    // Codex's next call resumes its session, which is lost: the retry
    // starts a new one. Cursor answers in a new chat.
    harness.panel.script(
        "codex",
        &[
            Call::Lose,
            Call::Says("## 1. blocking: X has no tests\nx.txt:1\nblocking: 1   not blocking: 0"),
        ],
    );
    let lost = reviewers.call("codex", "2", "1");
    failed(
        &lost,
        &format!("failed session-lost (codex): session-codex.md {CODEX}000000000001 is lost"),
    );
    let renewed = reviewers.call("codex", "2", "2");
    wrote(&renewed, &codex(2), "findings-2-codex.md");
    let findings =
        std::fs::read_to_string(Path::new(reviewers.run).join("steps/s1/findings-2-codex.md"))
            .expect("findings");
    assert!(
        findings.starts_with(&format!("heads: {head}\n## 1. blocking: X has no tests")),
        "{findings}"
    );
    let chat = reviewers.call("cursor", "2", "1");
    wrote(
        &chat,
        &format!("cursor {CURSOR}000000000003"),
        "findings-2-cursor.md",
    );
}

/// Round 3: Cursor resumes its chat and runs past the watchdog; Codex
/// resumes its new session; Opus stands in, in a session of its own.
fn round_three(reviewers: &Reviewers<'_>) {
    reviewers.harness.panel.script("cursor", &[Call::TimeOut]);
    // On a loaded machine this can end the fake before it logs its read.
    set_test_var("LARCH_IMPLEMENT_EPIC_CLI_SECONDS", "3");
    let timed = reviewers.call("cursor", "3", "1");
    set_test_var("LARCH_IMPLEMENT_EPIC_CLI_SECONDS", "600");
    failed(
        &timed,
        "failed timed out after 3s (LARCH_IMPLEMENT_EPIC_CLI_SECONDS)",
    );
    let resumed = reviewers.call("codex", "3", "1");
    wrote(&resumed, &codex(2), "findings-3-codex.md");
    let opus = reviewers.call("opus", "3", "1");
    wrote(
        &opus,
        &format!("opus {CLAUDE}000000000001"),
        "findings-3-opus.md",
    );
}

/// Each call read its own staging directory, and resumed only where a
/// session was kept. The timed-out call's own read may be missing: the
/// watchdog can end the fake before it logs one.
fn read_as_scripted(harness: &Harness) {
    let reads: Vec<String> = harness
        .panel
        .reads()
        .iter()
        .map(|line| {
            let (call, stage) = line.rsplit_once(' ').expect("stage");
            let name = Path::new(stage)
                .file_name()
                .expect("name")
                .to_string_lossy();
            format!("{call} {name}")
        })
        .collect();
    let timed_out = format!("cursor {CURSOR}000000000003 timeout review-review-3-cursor-1-call1");
    let mut expected = vec![
        "codex new fail review-review-1-codex-1-call1".to_owned(),
        "codex new answer review-review-1-codex-2-call1".to_owned(),
        "cursor new fail review-review-1-cursor-1-call1".to_owned(),
        "cursor new fail review-review-1-cursor-2-call1".to_owned(),
        format!("codex {CODEX}000000000001 lose review-review-2-codex-1-call1"),
        "codex new answer says-1.md review-review-2-codex-2-call1".to_owned(),
        "cursor new answer review-review-2-cursor-1-call1".to_owned(),
        timed_out.clone(),
        format!("codex {CODEX}000000000002 answer review-review-3-codex-1-call1"),
        "claude new answer review-review-3-opus-1-call1".to_owned(),
    ];
    expected.retain(|line| *line != timed_out || reads.contains(line));
    assert_eq!(reads, expected);
}

/// Every call left one usage row; an answer's tokens are its own, a
/// resumed Codex thread's counted past its last total.
fn usage_rows(run: &str) {
    let usage =
        std::fs::read_to_string(Path::new(run).join("steps/s1/cli-usage.tsv")).expect("usage");
    let rows: Vec<String> = usage
        .lines()
        .skip(1)
        .map(|row| {
            let cells: Vec<&str> = row.split('\t').collect();
            [2, 3, 4, 6, 7, 9, 14, 16]
                .map(|index| cells[index])
                .join(" ")
        })
        .collect();
    assert_eq!(
        rows,
        [
            "1 codex 1 0 0 0 failed subscription",
            "1 codex 2 100 20 30 ok subscription",
            "1 cursor 1 ≥0 ≥0 ≥0 failed subscription",
            "1 cursor 2 ≥0 ≥0 ≥0 failed subscription",
            "2 codex 1 0 0 0 failed subscription",
            "2 codex 2 100 20 30 ok subscription",
            "2 cursor 1 40 0 10 ok subscription",
            "3 cursor 1 ≥0 ≥0 ≥0 failed subscription",
            "3 codex 1 100 20 30 ok subscription",
            "3 opus 1 50 0 20 ok metered",
        ]
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fake_panel_answers_fails_times_out_and_loses_its_session() {
        super::super::coverage::passes("review calls");
    }
}
