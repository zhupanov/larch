//! A scripted loop driver (#9209 acceptances 1 to 5, #9211 acceptance 5)
//! on both fake forges: it follows `SKILL.md`, protocol 2's loop driver
//! since the switch, and, when `loop-start` prints no `protocol 2` line,
//! `references/v1/driver.md`, each rule a small function the test checks
//! against the text, the verbs run as the loop driver runs them and the
//! operator's answers played by the test. A protocol-2 start is reported
//! with exactly the lines Step 1 names and reads nothing under
//! `references/v1/`; a protocol-1 loop takes the branch to
//! `references/v1/driver.md`, whose steps are version 58's byte for byte,
//! and reads nothing under `references/v2/`; `--limit` under protocol 1
//! stops the driver; a bound lift question records `--grant lift` only for
//! the answer "lift", mid-session too, where a refused `loop-answer` is
//! relayed and the loop goes on; a grant naming no project gets one
//! follow-up; and a tripwire, limit, limited stop and done end are relayed
//! whole.
#[cfg(test)]
mod scripted_driver_tests {
    use super::super::{
        lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        COUNTED_FILE, Run, WaitingAddArgs, binding::Pace, granting::give, looping::record_answer,
        steps::waiting_add,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState, render_list},
    };
    use sha2::{Digest as _, Sha256};
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const CONTINUATION: &str =
        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

    fn shipped(path: &str) -> String {
        fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../skills/implement-epic")
                .join(path),
        )
        .unwrap_or_else(|error| panic!("{path}: {error}"))
    }

    /// The loop driver's text this script follows: `SKILL.md` (#9211).
    fn driver_text() -> String {
        shipped("SKILL.md")
    }

    /// The text's line that starts with `start`, one line.
    fn bullet(start: &str) -> String {
        driver_text()
            .lines()
            .find(|line| line.starts_with(start))
            .unwrap_or_else(|| panic!("SKILL.md has no line `{start}`"))
            .to_owned()
    }

    /// The SHA-256 of version 58's `SKILL.md` from `## Step 1: Start` up to
    /// `## Verification` (`git show v58.0.0:skills/implement-epic/SKILL.md`),
    /// 2263 bytes: Steps 1 to 3.
    const V58_STEPS: &str = "9fd28e9eff4afc687a6c0feed0348f5f28a7363260833fb6cf5a0f76cc424395";

    /// The text from the line `from` up to the line `to`, both headings.
    fn span<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
        let start = text
            .find(&format!("\n{from}\n"))
            .unwrap_or_else(|| panic!("no `{from}`"))
            + 1;
        let end = text[start..]
            .find(&format!("\n{to}\n"))
            .unwrap_or_else(|| panic!("no `{to}`"))
            + start
            + 1;
        &text[start..end]
    }

    // ---- the driver's rules ----------------------------------------------

    /// `SKILL.md` Step 1's branch: the file it reads after the first
    /// `loop-start`, or none.
    fn branch(printed: &[String]) -> Option<&'static str> {
        (!printed.iter().any(|line| line == "protocol\t2")).then_some("references/v1/driver.md")
    }

    /// What the driver does with a helper's result: go on with its lines,
    /// stop and report a refusal of `loop-start` or `loop-end`, or relay any
    /// other verb's refusal and go on.
    enum Act {
        Go(Vec<String>),
        Stop(String),
        Relay(String),
    }

    fn act(verb: &str, result: Result<Vec<String>, String>) -> Act {
        match result {
            Ok(printed) => Act::Go(printed),
            Err(why) if matches!(verb, "loop-start" | "loop-end") => Act::Stop(why),
            Err(why) => Act::Relay(why),
        }
    }

    /// Step 1's report: the lines of `loop-start` the text names.
    fn report(printed: &[String]) -> Vec<String> {
        printed
            .iter()
            .filter(|line| {
                let (key, rest) = line.split_once('\t').unwrap_or((line.as_str(), ""));
                match key {
                    "session" | "id" | "continuation" | "steps" | "spend" | "panel"
                    | "migration" => true,
                    "answers" | "limit" | "tripwire" => rest != "none",
                    "skill" => rest.contains("older than the run's") || rest.contains("stale"),
                    _ => line.starts_with("migration warning: "),
                }
            })
            .cloned()
            .collect()
    }

    /// One `question` line of an `ask` end: its ref and its question.
    fn question(line: &str) -> (String, String) {
        let parts: Vec<&str> = line.splitn(4, '\t').collect();
        assert_eq!(parts.len(), 4, "{line}");
        assert_eq!(parts[0], "question", "{line}");
        (parts[1].to_owned(), parts[3].to_owned())
    }

    /// Whether a question is bound to a PR at its head.
    fn bound(question: &str) -> bool {
        question.contains("(lift ") && question.contains(" at ")
    }

    /// Whether a plain `loop-answer`'s refusal names the question's binding.
    fn refused_as_bound(why: &str) -> bool {
        why.contains(" is bound to ") && why.contains("--grant lift or --grant hold")
    }

    /// Whether a question's ref is a step, not a `q<n>`: a person row.
    fn person(reference: &str) -> bool {
        !reference
            .strip_prefix('q')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }

    /// The choices a question gets.
    fn choices(reference: &str, question: &str) -> Vec<&'static str> {
        if person(reference) {
            vec!["done", "not yet"]
        } else if bound(question) {
            vec!["lift", "hold"]
        } else {
            vec!["go ahead", "hold"]
        }
    }

    /// `loop-answer`'s `--grant` for an answer: on a bound question alone,
    /// `lift` only for the choice "lift" alone.
    fn grant_for(question: &str, answer: &str) -> Option<&'static str> {
        bound(question).then_some(grant_of(answer))
    }

    /// The `--grant` of an answer to a bound question: `lift` only for the
    /// choice "lift" alone.
    fn grant_of(answer: &str) -> &'static str {
        if answer == "lift" { "lift" } else { "hold" }
    }

    /// Whether the operator's words name `project`: its path, or its last
    /// part as a word.
    fn names_project(words: &str, project: &str) -> bool {
        let last = project.rsplit('/').next().unwrap_or(project);
        words.contains(project)
            || words
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .any(|word| word.eq_ignore_ascii_case(last))
    }

    /// What step 3 relays of a `loop-end` that ends the loop: every line of a
    /// stop or a limit, and every line after `done`.
    fn relay(ended: &[String]) -> Vec<String> {
        match ended.first().and_then(|line| line.split('\t').next()) {
            Some("done") => ended[1..].to_vec(),
            Some("stop" | "limit") => ended.to_vec(),
            other => panic!("not an end of the loop: {other:?}"),
        }
    }

    // ---- the worlds ------------------------------------------------------

    fn head(letter: char) -> String {
        letter.to_string().repeat(40)
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        let n = names(kind);
        format!("{}{}{number}", n.app, n.change)
    }

    /// `step` in `state`, written as `run`'s state table.
    fn table(run: &Path, step: Step) {
        Run::open(run)
            .expect("run")
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
    }

    /// A continuation file in `run`.
    fn continuation(run: &Path) -> String {
        let file = run.join("continue.md");
        fs::write(&file, CONTINUATION).expect("continuation");
        file.display().to_string()
    }

    /// A running session's run of a loop with `limit`.
    fn session(looped: &Loop, n: u32, printed: &[String]) -> PathBuf {
        let id = value(printed, "id").to_owned();
        let limit = value(printed, "limit");
        let limit = (limit != "none").then_some(limit);
        looped.run_limited(n, &id, limit).0
    }

    // ---- acceptance 1 ----------------------------------------------------

    /// A protocol-2 loop, the setting unset, prints `protocol 2` first, takes
    /// no branch, and the driver reports exactly the lines Step 1 names: no
    /// `answers`, `limit`, `tripwire` or plain `skill` line, the `panel` line
    /// of a CLI that is down; a limited run's `limit` too. A protocol-1 loop
    /// prints version 58's eight lines, takes the branch to
    /// `references/v1/driver.md`, and starts with no `references/v2/` in the
    /// plugin.
    #[test]
    fn the_driver_reports_step_ones_lines_and_protocol_one_reads_no_v2_file() {
        let skill = shipped("SKILL.md");
        assert!(skill.contains("If `loop-start` printed no `protocol 2` line, this loop is pinned to protocol 1: follow `references/v1/driver.md`."));
        assert!(skill.contains("A new loop pinned to 1 also prints `protocol 1 is removed in the next release` on stderr: tell the operator so; it is not one of the eight lines, and `LOOP` comes from the `loop` line."));
        assert!(!skill.contains("references/v2/driver.md"));
        assert!(skill.contains("[<continuation file>] [--limit <n>]\""));
        assert!(skill.contains("${LIMIT:+--limit \"$LIMIT\"}"));
        let text = driver_text();
        for key in [
            "`session` and its `id`",
            "`continuation`",
            "`answers`, when it isn't `none`",
            "`steps`",
            "`spend`",
            "`limit` and `tripwire`, each when it isn't `none`",
            "`skill`, when it says `older than the run's` or `stale`",
            "each `panel<TAB><cli><TAB>unavailable<TAB><why>` line",
            "the `migration` line",
        ] {
            assert!(
                text.contains(&format!("- {key}")),
                "driver.md reports no {key}"
            );
        }
        assert!(
            text.contains("Report nothing else from it: not `loop`, `description` or `prompt`.")
        );
        for kind in KINDS {
            let looped = Loop::new(kind);
            let Act::Go(printed) = act(
                "loop-start",
                looped.start_limited(&looped.scratch(), None, &["cursor"], None, None),
            ) else {
                panic!("loop-start refused");
            };
            assert_eq!(printed[0], "protocol\t2");
            assert_eq!(branch(&printed), None);
            let expected: Vec<String> = ["session", "id", "continuation", "steps", "spend"]
                .into_iter()
                .map(|key| format!("{key}\t{}", value(&printed, key)))
                .chain(std::iter::once(
                    "panel\tcursor\tunavailable\tcursor is down".to_owned(),
                ))
                .collect();
            assert_eq!(report(&printed), expected, "{printed:?}");

            let limited = Loop::new(kind);
            let printed = limited
                .start_limited(&limited.scratch(), Some("2"), &[], None, Some("3"))
                .expect("loop-start");
            let reported = report(&printed);
            assert!(reported.contains(&format!("limit\t{}", value(&printed, "limit"))));
            assert!(!reported.iter().any(|line| line.starts_with("panel")));

            let old = Loop::new(kind);
            fs::remove_dir_all(old.root().join("skills/implement-epic/references/v2"))
                .expect("no v2 files");
            let printed = old
                .start_limited(&old.scratch(), Some("1"), &[], None, None)
                .expect("loop-start");
            assert_eq!(printed.len(), 8, "{printed:?}");
            assert!(printed[0].starts_with("loop "), "{printed:?}");
            assert!(!printed.iter().any(|line| line.starts_with("protocol")));
            assert_eq!(branch(&printed), Some("references/v1/driver.md"));
        }
    }

    /// #9211 acceptance 5: the protocol-1 branch's file holds version 58's
    /// Steps 1 to 3 byte for byte, and its Verification; `SKILL.md` keeps
    /// the branch right after the first `loop-start`, before any report.
    #[test]
    fn the_protocol_one_branch_reads_version_58s_steps() {
        let v1 = shipped("references/v1/driver.md");
        let steps = span(&v1, "## Step 1: Start", "## Verification");
        let mut digest = String::new();
        for byte in Sha256::digest(steps.as_bytes()) {
            let _ = write!(digest, "{byte:02x}");
        }
        assert_eq!(digest, V58_STEPS, "{steps}");
        assert!(v1.contains("stop and report a refusal of `loop-start` or `loop-end`"));
        assert!(v1.contains("Verify that `loop-start` printed all eight lines"));
        let skill = shipped("SKILL.md");
        let step_one = span(&skill, "## Step 1: Start", "## Step 2: One session");
        let branch_at = step_one
            .find("If `loop-start` printed no `protocol 2` line")
            .expect("the branch");
        let first = step_one
            .find("implement-epic loop-start")
            .expect("loop-start");
        let report = step_one.find("Report to the operator").expect("report");
        assert!(first < branch_at && branch_at < report);
        let starts = step_one[..branch_at].matches("implement-epic loop-start");
        assert_eq!(starts.count(), 1);
    }

    // ---- acceptance 2 ----------------------------------------------------

    /// `--limit 3` under protocol 1 is refused, and the driver stops on it.
    #[test]
    fn a_limit_under_protocol_one_stops_the_driver() {
        assert!(driver_text().contains("When `loop-start` or `loop-end` refuses (exit 1, `refused <why>` on stderr), stop and report the message to the operator as it stands: the loop ends."));
        assert!(
            shipped("references/v1/driver.md")
                .contains("stop and report a refusal of `loop-start` or `loop-end`")
        );
        for kind in KINDS {
            let looped = Loop::new(kind);
            match act(
                "loop-start",
                looped.start_limited(&looped.scratch(), Some("1"), &[], None, Some("3")),
            ) {
                Act::Stop(why) => assert_eq!(why, "--limit needs protocol 2"),
                Act::Go(printed) => panic!("loop-start ran: {printed:?}"),
                Act::Relay(why) => panic!("a refused loop-start went on: {why}"),
            }
        }
    }

    // ---- acceptance 3 ----------------------------------------------------

    /// A lift question answered "lift" is recorded with `--grant lift`;
    /// answered "Lift only after I confirm", with `--grant hold`.
    #[test]
    fn a_lift_question_records_lift_only_for_the_choice_lift() {
        let rule = bullet("On a bound lift question alone, add `--grant lift` or `--grant hold`");
        assert!(rule.contains(
            "`--grant lift` only when the operator's answer is the choice \"lift\" alone"
        ));
        assert!(rule.contains("(\"Lift only after I confirm\" is a hold)"));
        assert!(
            bullet("- A question whose text holds `(lift <PR> at <head>)`")
                .contains("offer \"lift\" and \"hold\"")
        );
        for kind in KINDS {
            for (answer, grant) in [("lift", "lift"), ("Lift only after I confirm", "hold")] {
                let looped = Loop::new(kind);
                let printed = looped.start();
                let run = session(&looped, 1, &printed);
                let n = names(kind);
                let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.app)));
                step.state = StepState::Agreed;
                step.mr = vec![pr(kind, 5)];
                step.head = vec![head('a')];
                table(&run, step);
                lines(waiting_add(&WaitingAddArgs {
                    run: run.clone(),
                    kind: "question".to_owned(),
                    reference: "-".to_owned(),
                    holds: "s1".to_owned(),
                    why: "Lift it?".to_owned(),
                    lift: Some(pr(kind, 5)),
                }));
                let file = continuation(&run);
                looped.hand_back(1, "blocked", &run, &file, "none");
                let ended = looped.end();
                assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
                let (reference, asked) = question(&ended[1]);
                assert_eq!(choices(&reference, &asked), ["lift", "hold"], "{asked}");
                let given = grant_for(&asked, answer);
                assert_eq!(given, Some(grant), "{answer}");
                let recorded =
                    record_answer(&looped.dir(), &reference, answer, given, &Pace::fake(0))
                        .expect("loop-answer");
                assert_eq!(recorded[0], format!("answered\t{reference}"));
                assert_eq!(
                    recorded[1],
                    format!("{grant}\t{}\t{}", pr(kind, 5), head('a')),
                    "{answer}"
                );
            }
        }
        assert_eq!(grant_for("Ship it?", "lift"), None);
        assert_eq!(choices("q1", "Ship it?"), ["go ahead", "hold"]);
        assert!(
            bullet("- A question whose ref is a step, not a `q<n>`, is a person row")
                .contains("Offer \"done\" and \"not yet\"")
        );
        assert_eq!(choices("p1", "Sign the release."), ["done", "not yet"]);
    }

    /// The operator answers "lift" to a bound lift question while its session
    /// runs. A plain `loop-answer` is refused as bound; the driver relays the
    /// refusal and goes on, and records the answer with `--grant lift`.
    #[test]
    fn a_mid_session_lift_answer_is_recorded_with_its_grant() {
        let text = driver_text();
        assert!(text.contains("When `loop-answer`, `loop-grant` or `loop-hold` refuses, relay the message to the operator as it stands, and the loop goes on."));
        let rule = bullet("- **The operator's words while a session runs.**");
        assert!(
            rule.contains(
                "is recorded with `--grant lift` or `--grant hold`, by the rule of *Questions*"
            ),
            "{rule}"
        );
        for kind in KINDS {
            let looped = Loop::new(kind);
            let printed = looped.start();
            let run = session(&looped, 1, &printed);
            let n = names(kind);
            let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.app)));
            step.state = StepState::Agreed;
            step.mr = vec![pr(kind, 5)];
            step.head = vec![head('a')];
            table(&run, step);
            let added = lines(waiting_add(&WaitingAddArgs {
                run,
                kind: "question".to_owned(),
                reference: "-".to_owned(),
                holds: "s1".to_owned(),
                why: "Lift it?".to_owned(),
                lift: Some(pr(kind, 5)),
            }));
            let reference = added[0]
                .strip_prefix("waiting ")
                .and_then(|rest| rest.strip_suffix(" added"))
                .unwrap_or_else(|| panic!("{added:?}"))
                .to_owned();
            let answer = "lift";
            let plain = record_answer(&looped.dir(), &reference, answer, None, &Pace::fake(0));
            let Act::Relay(why) = act("loop-answer", plain) else {
                panic!("a refused loop-answer stopped the driver or was taken");
            };
            assert!(refused_as_bound(&why), "{why}");
            let recorded = record_answer(
                &looped.dir(),
                &reference,
                answer,
                Some(grant_of(answer)),
                &Pace::fake(0),
            )
            .expect("loop-answer --grant lift");
            assert_eq!(
                recorded,
                [
                    format!("answered\t{reference}"),
                    format!("lift\t{}\t{}", pr(kind, 5), head('a')),
                ]
            );
        }
    }

    // ---- acceptance 4 ----------------------------------------------------

    /// A grant whose words name no project gets one follow-up question, and
    /// `loop-grant` records `<grant> / <answer>` as its words.
    #[test]
    fn a_grant_naming_no_project_gets_one_follow_up() {
        let rule = bullet("Where their words name no project, ask once which");
        assert!(rule.contains("`<grant> / <answer>`"), "{rule}");
        for kind in KINDS {
            let looped = Loop::new(kind);
            looped.start();
            let project = names(kind).app;
            let words = "Lift every approval this run needs";
            let mut asked = 0;
            let recorded = if names_project(words, project) {
                words.to_owned()
            } else {
                asked += 1;
                let answer = project;
                format!("{words} / {answer}")
            };
            assert_eq!(asked, 1);
            // The words alone name no project: `loop-grant` refuses them.
            let refused = give(&looped.dir(), project, words, &Pace::fake(0)).expect_err("refused");
            assert!(refused.contains("nothing granted"), "{refused}");
            assert_eq!(
                give(&looped.dir(), project, &recorded, &Pace::fake(0)),
                Ok(vec![format!("granted g1 {project}")])
            );
        }
    }

    // ---- acceptance 5 ----------------------------------------------------

    /// A tripwire end is relayed with its `tripped` and `raise` lines; a
    /// limit end with its resume line and the table; a limited run's stop
    /// with `resume … --limit <left>`; `done` with the summary and the table.
    #[test]
    fn each_end_is_relayed_with_its_lines() {
        let stop_rule = bullet("- `stop <blocked|tripwire|denied> <why>`");
        assert!(
            stop_rule.contains("`tripped") && stop_rule.contains("`raise <command>`"),
            "{stop_rule}"
        );
        let limit = bullet("- `limit <n> <why>`");
        assert!(
            limit.contains("the per-step cost table after it, as printed"),
            "{limit}"
        );
        let done = bullet("- `done`");
        assert!(
            done.contains("the summary for the team's channel and the per-step cost table"),
            "{done}"
        );
        assert!(driver_text().contains("A `resume` line that ends with `--limit <left>`"));
        for kind in KINDS {
            // Tripwire.
            let looped = Loop::new(kind);
            let printed = looped.start();
            let run = session(&looped, 1, &printed);
            fs::write(run.join("tripped"), "tripped 20.00 finished 25.00\n").expect("kept");
            let file = continuation(&run);
            looped.hand_back(1, "tripwire", &run, &file, "none");
            let relayed = relay(&looped.end());
            assert_eq!(relayed[0], "stop\ttripwire\ta reason");
            assert_eq!(relayed[1], "tripped\t20.00\tfinished\t25.00");
            assert!(relayed[2].starts_with("raise\t"), "{relayed:?}");
            assert!(relayed[2].ends_with("--set <dollars>"), "{relayed:?}");
            assert!(relayed[3].starts_with("resume\t"), "{relayed:?}");

            // A limited run's stop before its limit, then its end at it.
            let looped = Loop::new(kind);
            let printed = looped
                .start_limited(&looped.scratch(), Some("2"), &[], None, Some("2"))
                .expect("loop-start");
            let run = session(&looped, 1, &printed);
            fs::write(run.join(COUNTED_FILE), render_list(&["a".to_owned()])).expect("counted");
            let file = continuation(&run);
            looped.hand_back(1, "blocked", &run, &file, "none");
            let relayed = relay(&looped.end());
            assert_eq!(relayed[0], "stop\tblocked\ta reason");
            assert!(relayed[1].ends_with(" --limit 1"), "{relayed:?}");

            let printed = looped
                .start_limited(&looped.scratch(), Some("2"), &[], None, Some("2"))
                .expect("loop-start");
            let first = value(&printed, "id").to_owned();
            let run = session(&looped, 2, &printed);
            let mut step = Step::new("s4", StepKind::Issue, None);
            step.state = StepState::Done;
            table(&run, step);
            fs::write(
                run.join(COUNTED_FILE),
                render_list(&["s4".to_owned(), "s5".to_owned()]),
            )
            .expect("counted");
            let file = continuation(&run);
            looped.hand_back(2, "limit", &run, &file, "none");
            let relayed = relay(&looped.end());
            assert_eq!(relayed[0], "limit\t2\ta reason");
            assert!(relayed[1].starts_with("resume\t"), "{relayed:?}");
            assert!(!relayed[1].contains("--limit"), "{relayed:?}");
            assert!(
                relayed[2].starts_with(&format!(
                    "Each step's cost, over the limited run's sessions from {first}"
                )),
                "{relayed:?}"
            );

            // Done.
            let looped = Loop::new(kind);
            let printed = looped.start();
            let id = value(&printed, "id").to_owned();
            let run = session(&looped, 1, &printed);
            let mut step = Step::new("s1", StepKind::Issue, None);
            step.state = StepState::Done;
            table(&run, step);
            let summary = run.join("summary.md");
            fs::write(&summary, "FYI: Epic done: u\nAll done.\n").expect("summary");
            looped.hand_back(1, "done", &run, "none", &summary.display().to_string());
            let relayed = relay(&looped.end());
            assert_eq!(
                relayed[..3],
                ["FYI: Epic done: u", "All done.", ""],
                "{relayed:?}"
            );
            assert!(
                relayed[3].starts_with(&format!(
                    "Each step's cost, over every session of the epic, {id}"
                )),
                "{relayed:?}"
            );
        }
    }
}
