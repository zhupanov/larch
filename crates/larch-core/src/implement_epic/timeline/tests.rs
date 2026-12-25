#[cfg(test)]
mod timeline_tests {
    use super::super::*;

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "89abcdef0123456789abcdef0123456789abcdef";

    /// Parse `text` under `phase`, format the value back, and return it.
    fn round_trip(phase: &str, text: &str) -> Text {
        let value = parse(phase, text)
            .unwrap_or_else(|error| panic!("{phase}: {text}: {error}"))
            .unwrap_or_else(|| panic!("{phase}: {text}: no fixed form"));
        let again = match &value {
            Text::Start(v) => v.to_string(),
            Text::Wait(v) => v.to_string(),
            Text::Pipeline(v) => v.to_string(),
            Text::Risk(v) => v.to_string(),
            Text::Review(v) => v.to_string(),
            Text::Triage(v) => v.to_string(),
            Text::Discuss(v) => v.to_string(),
            Text::Settled(v) => v.to_string(),
            Text::Decided(v) => v.to_string(),
            Text::Agreed(v) => v.to_string(),
            Text::Merged(v) => v.to_string(),
            Text::Ask(v) => v.to_string(),
            Text::Answer(v) => v.to_string(),
            Text::Pushed(v) => v.to_string(),
            Text::Ran(v) => v.to_string(),
            Text::Context(v) => v.to_string(),
            Text::Own(v) => v.to_string(),
            Text::Landing(v) => v.to_string(),
            Text::Rows(v) => v.to_string(),
            Text::Findings(v) => v.to_string(),
            Text::Panel(v) => v.to_string(),
            Text::Checked(v) => v.to_string(),
            Text::Conflict(v) => v.to_string(),
        };
        assert_eq!(again, text, "{phase}");
        assert_eq!(parse(phase, &again), Ok(Some(value.clone())));
        value
    }

    /// The error for a broken text names the form expected.
    fn refused(phase: &str, text: &str, form: &str) {
        let error = check(2, phase, text).expect_err(text);
        assert!(error.contains(form), "{phase}: {text}: {error}");
    }

    #[test]
    fn the_phases_follow_the_protocol() {
        assert_eq!(PHASES_2.len(), 17);
        for phase in PHASES_2 {
            assert!(
                !check(2, phase, "free words").is_err_and(|error| error.contains("unknown phase"))
            );
        }
        let error = check(2, "deploy", "x").expect_err("deploy");
        assert!(
        error.contains("unknown phase `deploy`")
            && error.contains(
                "start handback wait pipeline risk review triage discuss settled decided escalate agreed merged end note ask answer"
            ),
        "{error}"
    );
        assert!(check(1, "risk", "easy x").is_err());
        for phase in PHASES_1 {
            assert_eq!(check(1, phase, "pushed the fix"), Ok(None));
        }
        assert_eq!(check(1, "wait", "CI on a/b#1 abc"), Ok(None));
        assert!(check(2, "end", "  \t ").is_err());
    }

    #[test]
    fn each_phase_form_round_trips() {
        for (phase, text) in [
            ("start", "s4 own 2"),
            ("start", "7b implement"),
            ("wait", &format!("acme/widgets#12 {HEAD}")),
            ("wait", &format!("grp/sub/widgets!12 {HEAD}")),
            (
                "pipeline",
                &format!("green success https://ci/run/1 340 {HEAD}"),
            ),
            ("pipeline", &format!("none - - - {HEAD}")),
            ("risk", "hard touches the landing"),
            ("review", "1 ran codex,cursor failed -"),
            ("review", "2 ran codex,opus for cursor failed cursor"),
            ("triage", "1 accepted 3 contested 1"),
            ("discuss", "1-2 parties owner,codex,cursor"),
            (
                "settled",
                "settled accepted 3 agreed 2 majority 1 tie 0 dropped 1 open 0",
            ),
            ("decided", "3 4 the panel split and the fix is cheap"),
            (
                "agreed",
                &format!("{HEAD},{OTHER} rounds 2 blocking 0 other 1 capped 0 decided_alone 0"),
            ),
            ("merged", &format!("acme/widgets!12 {OTHER}")),
            ("ask", "q3 holds s4,s5: Lift the approval?"),
            ("ask", "q1 holds -: Which home?"),
            ("answer", "q3 holds s4"),
            (
                "answer",
                &format!("q3 holds s4; lifts acme/widgets#12 at {HEAD}: lift"),
            ),
            (
                "answer",
                &format!(
                    "q3 holds s4; lifts acme/widgets#12 at {HEAD}: by the operator's standing grant g1: yes"
                ),
            ),
            ("answer", "q3 holds -: no"),
        ] {
            round_trip(phase, text);
        }
    }

    /// #9186 acceptance 8: a review Opus ran alone, standing in for each
    /// failed CLI, names it once per CLI and parses back seat by seat.
    #[test]
    fn a_review_outage_line_parses_back_with_each_stand_in() {
        let text = "1 ran opus for codex,opus for cursor failed codex,cursor";
        let Text::Review(review) = round_trip("review", text) else {
            panic!("{text}: not a review");
        };
        let seat = |cli, stands_for| Seat { cli, stands_for };
        assert_eq!(review.round, 1);
        assert_eq!(
            review.ran,
            [
                seat(Cli::Opus, Some(Cli::Codex)),
                seat(Cli::Opus, Some(Cli::Cursor))
            ]
        );
        assert_eq!(
            review.failed,
            [seat(Cli::Codex, None), seat(Cli::Cursor, None)]
        );
        assert_eq!(check(2, "review", text), Ok(Some(Text::Review(review))));
    }

    /// `ci-wait` prints `-` seconds when the forge reports no duration, and a
    /// `pipeline` line copies that first line.
    #[test]
    fn a_pipeline_without_seconds_round_trips() {
        for verdict in ["green success", "manual manual"] {
            let text = format!("{verdict} https://ci/run/1 - {HEAD}");
            let value = round_trip("pipeline", &text);
            let Text::Pipeline(pipeline) = &value else {
                panic!("{text}: not a pipeline");
            };
            assert_eq!(
                pipeline.ci.as_ref().map(|ci| ci.seconds),
                Some(None),
                "{text}"
            );
            assert_eq!(check(2, "pipeline", &text), Ok(Some(value)));
        }
    }

    #[test]
    fn broken_phase_texts_name_their_form() {
        refused(
            "wait",
            "acme/widgets#12 abc123",
            "<PR> <head>, the head 40 hex digits",
        );
        refused("wait", &format!("acme#12 {HEAD}"), "<PR> <head>");
        refused(
            "risk",
            "medium because",
            "<easy|moderate|hard|risky> <reason>",
        );
        refused(
            "review",
            "1 ran codex",
            "<round> ran <clis> failed <clis or ->",
        );
        refused("review", "1 ran gpt failed -", "<round> ran <clis>");
        refused(
            "agreed",
            &format!("{HEAD} rounds 2 blocking 0"),
            "<heads> rounds <n> blocking <n> other <n> capped <n> decided_alone <n>",
        );
        refused(
            "pipeline",
            &format!("none x - - {HEAD}"),
            "none - - - <head>",
        );
        refused("triage", "1 accepted three contested 0", "accepted <n>");
        refused("discuss", "1 parties a", "<round>-<k> parties");
        refused("settled", "settled 3", "settled accepted <a>");
        refused("decided", "3 x why", "<round> <finding number> <why>");
        refused("merged", "acme/widgets#12 abc", "<merge commit>");
        refused("ask", "q3 holds s4", "<q> holds <steps or ->: <question>");
        refused("start", "owner started", "<step> <role>[ <n>]");
        refused("start", "s4 own 1", "<step> <role>");
        refused(
            "answer",
            "q3 holds s4; lifts acme/widgets#12",
            "[; lifts <PR> at <head>]",
        );
    }

    #[test]
    fn answers_with_and_without_a_lift_parse() {
        let Text::Answer(answer) = round_trip(
            "answer",
            &format!("q3 holds s4; lifts acme/widgets#12 at {HEAD}: lift"),
        ) else {
            panic!("answer");
        };
        assert_eq!(
            answer,
            Answer {
                question: 3,
                holds: vec!["s4".to_owned()],
                lifts: Some(("acme/widgets#12".to_owned(), HEAD.to_owned())),
                answer: Some("lift".to_owned()),
            }
        );
        let Text::Answer(bare) = round_trip("answer", "q3 holds s4") else {
            panic!("answer");
        };
        assert_eq!((bare.lifts, bare.answer), (None, None));
    }

    #[test]
    fn notes_that_claim_a_form_follow_it() {
        assert_eq!(check(2, "note", "looked at the CI config"), Ok(None));
        refused("note", "pushed the fix", "pushed <sha>: <what>");
        refused("note", "pushed 1234: x", "pushed <sha>: <what>");
        refused("note", "own two: more", "own <n>: <reason>");
        refused("note", "own 2: because", "own <n>: <reason>");
        refused("note", "rows: merged a", "rows: clean; merged <paths or ->");
        refused("note", "ran out of time", "ran <target>: <result>");
        refused(
            "note",
            "context full 1 2: x",
            "context <go-on|fixer|hand-back>",
        );
        refused("note", "landing: queued", "landing: asks for the lock");
        refused(
            "note",
            "conflict 5 acme/widgets#9: merged x, clean -",
            "conflict <n> <PR>",
        );
        refused(
            "note",
            &format!("conflict 5 acme/widgets#9: merged {HEAD}, conflicts -"),
            "conflict <n> <PR>",
        );
        for text in [
        format!("pushed {HEAD}: the grammar module"),
        "ran make rust-check: clean".to_owned(),
        "context fixer 160000 212: s4 own 2".to_owned(),
        "own 2: more context ran out".to_owned(),
        "own 3: conflict".to_owned(),
        "rows: clean; merged -".to_owned(),
        "rows: clean; merged docs/a.md b%3Bc.md".to_owned(),
        "landing: asks for the lock of acme/widgets as owner, asked 2026-12-14T10:00:00Z, process 41".to_owned(),
        "landing: waits for the lock of acme/widgets, held by s3 of acme/widgets#9".to_owned(),
        "landing: still waits for the lock of acme/widgets, held by s3 of g&1, after 300s".to_owned(),
        "landing: takes the lock of acme/widgets as reformat, asked 2026-12-14T10:00:00Z, process 41, after 312s".to_owned(),
        "landing: gives up the lock of acme/widgets as driver, asked 2026-12-14T10:00:00Z, process 41, after 9s: stopped by TERM".to_owned(),
        "landing: gives up the lock of acme/widgets as owner, asked 2026-12-14T10:00:00Z, process 41, after 9s: exit 2".to_owned(),
        "landing: gives up the lock of acme/widgets as owner, asked 2026-12-14T10:00:00Z, process 41, after 7200s: queue timeout".to_owned(),
        "landing: takes over the lock of acme/widgets from s3 of acme/widgets#9, whose process 77 is gone".to_owned(),
        "landing: waits for the lock of acme/widgets, held by s3 of acme/widgets#9, behind the ticket of s5 of acme/widgets#9".to_owned(),
        "landing: still waits for the lock of acme/widgets, held by s3 of g&1, behind the ticket of s5 of g&1, after 600s".to_owned(),
        "landing: passes over the ticket of s5 of acme/widgets#9 for the lock of acme/widgets, whose process 78 is gone".to_owned(),
        "landing: finds its ticket for the lock of acme/widgets gone, and takes another".to_owned(),
        "landing: ends conflict acme/widgets!12: main moved under the landing".to_owned(),
        format!("conflict 5 acme/widgets#9: merged {HEAD}, clean docs/a.md"),
        format!("conflict 5 acme/widgets#9: merged {HEAD}, clean -"),
        format!("conflict 6 g/p!3: merged {HEAD}, conflicts src/a.rs,a%2Cb%20c.md"),
    ] {
        round_trip("note", &text);
    }
        refused(
            "note",
            "landing: asks for the lock of acme/widgets as owner, asked yesterday, process 41",
            "asked <time>",
        );
    }

    #[test]
    fn rows_notes_decode_their_paths() {
        let Text::Rows(rows) = round_trip("note", "rows: conflicts docs/a%20b.md %2D; merged -")
        else {
            panic!("rows");
        };
        assert_eq!(rows.conflicts, ["docs/a b.md", "-"]);
        assert_eq!(rows.merged, Vec::<String>::new());
        for path in ["-", "a b", "x;%\t", "a-b", "%2D"] {
            assert_eq!(decode_path(&encode_path(path)).as_deref(), Some(path));
        }
        assert_eq!(decode_path("a%2Db"), None, "only the canonical encoding");
        assert_eq!(decode_path("a%41"), None);
        assert!(parse("note", "rows: conflicts -; merged a").is_err());
    }

    fn landing(text: &str) -> LandingNote {
        match round_trip("note", text) {
            Text::Landing(note) => note,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_request_and_a_retry_in_the_same_second_pair_by_process() {
        let asked = "2026-12-14T10:00:00Z";
        let notes = [
            landing(&format!(
                "landing: asks for the lock of acme/widgets as owner, asked {asked}, process 41"
            )),
            landing("landing: waits for the lock of acme/widgets, held by s3 of acme/widgets#9"),
            landing(
                "landing: still waits for the lock of acme/widgets, held by s3 of acme/widgets#9, after 300s",
            ),
            landing(&format!(
                "landing: gives up the lock of acme/widgets as owner, asked {asked}, process 41, after 301s: stopped by INT"
            )),
            landing(&format!(
                "landing: asks for the lock of acme/widgets as owner, asked {asked}, process 42"
            )),
        ];
        let requests = lock_requests(&notes);
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert_eq!(
            (requests[0].key.pid, requests[0].notes.len()),
            (41, 4),
            "{requests:?}"
        );
        assert!(requests[0].ended());
        assert_eq!((requests[1].key.pid, requests[1].notes.len()), (42, 1));
        assert_eq!(requests[0].key.asked, requests[1].key.asked);
        assert_eq!(requests[1].key.waiter, Waiter::Owner);
    }

    #[test]
    fn holders_come_from_lock_lines() {
        assert_eq!(
            Holder::of_lock_line("4242 s3 of acme/widgets#9\n"),
            Some(Holder {
                step: "s3".to_owned(),
                epic: "acme/widgets#9".to_owned(),
            })
        );
        assert_eq!(
            Holder::of_lock_line("4242 s3 of acme/widgets#9\tstarted darwin:5:6\n"),
            Holder::of_lock_line("4242 s3 of acme/widgets#9\n")
        );
        assert_eq!(Holder::of_lock_line(""), None);
    }

    #[test]
    fn the_reader_passes_over_sections_of_another_kind() {
        let comment = "### run\n- 2026-12-14T10:00:00Z start: s1 own\n### s1\n- yesterday note: x\n- 2026-12-14T10:01:00Z note: free\n### skill steps\n```text\n| step | skill |\n|---|---|\n| s9 | /x |\n```\n### s2\n- 2026-12-14T10:02:00Z end: done\n";
        let (entries, bad) = parse_timeline(comment);
        assert_eq!(bad, ["- yesterday note: x"]);
        assert_eq!(
            entries
                .iter()
                .map(|entry| (entry.label.as_str(), entry.phase.as_str()))
                .collect::<Vec<_>>(),
            [("run", "start"), ("s1", "note"), ("s2", "end")]
        );
        assert!(matches!(entries[0].form(), Ok(Some(Text::Start(_)))));
    }

    // #9187: a round's records.

    #[test]
    fn round_records_round_trip_and_read_back() {
        let Text::Findings(findings) = round_trip(
            "note",
            "findings 1: 1 codex,cursor fix blocking accepted; 2 - drop - agreed-1; 3 cursor fix not-blocking tie",
        ) else {
            panic!("findings");
        };
        let FindingsNote::Items { round: 1, items } = findings else {
            panic!("items");
        };
        assert_eq!(items[0].reviewers, ["codex", "cursor"]);
        assert_eq!(items[1].reviewers, Vec::<String>::new());
        assert_eq!(
            items[1].disposition,
            Disposition {
                fix: false,
                blocking: None,
                how: "agreed 1".to_owned(),
            }
        );
        assert_eq!(items[2].disposition.blocking, Some(false));
        assert_eq!(
            round_trip("note", "findings 2: none codex,cursor"),
            Text::Findings(FindingsNote::None {
                round: 2,
                reviewers: vec!["codex".to_owned(), "cursor".to_owned()],
            })
        );
        let Text::Panel(panel) = round_trip(
            "note",
            "panel 4: 2 fix blocking majority; 5 drop - agreed-2",
        ) else {
            panic!("panel");
        };
        assert_eq!(panel.items[1].0, 5);
        let Text::Checked(checked) = round_trip(
            "note",
            "checked 3: 1 fixed settled; 2 later later; 4 - open; 7 new cursor not-blocking",
        ) else {
            panic!("checked");
        };
        assert_eq!(
            checked.entries[3],
            CheckedEntry::New {
                number: 7,
                reviewers: vec!["cursor".to_owned()],
                blocking: false,
            }
        );
        for (text, form) in [
            ("findings 1: 1 codex fix - accepted", "findings <n>: <item>"),
            (
                "findings 1: 1 codex drop blocking tie",
                "findings <n>: <item>",
            ),
            (
                "findings 1: 1 codex drop - accepted",
                "findings <n>: <item>",
            ),
            (
                "findings 1: 1 codex fix blocking agreed 1",
                "findings <n>: <item>",
            ),
            ("findings 1: none", "findings <n>: none <reviewers>"),
            ("panel 2: 1 fix not blocking tie", "panel <n>: <i>"),
            ("checked 3: 1 fixed done", "checked <m>: <k> <answer>"),
            (
                "checked 3: 1 new - blocking",
                "<k> new <reviewer> <severity>",
            ),
            ("checked 3: 1 maybe open", "checked <m>: <k> <answer>"),
        ] {
            refused("note", text, form);
        }
    }

    const MERGED: &str = "heads: abc\nsettled: 1, 3\nlater: 2\n\
## 4. blocking: still drops a line (open after round 2)\nsrc/a.rs:1\nwhy\nsettled: 4\nFix: x\nraised by: codex, cursor\n\
## 9. not blocking: a new nit (new)\nsrc/b.rs:2\nwhy\nFix: y\nraised by: cursor\n";

    #[test]
    fn the_checked_note_puts_each_answers_word_beside_its_disposition() {
        let answers = "## 1. fixed in abc1234\ntext\n## 2. later: a separate issue\n## 3. disputed\n## 4. fixed in abc1234\n";
        let note = CheckedNote::of(3, MERGED, Some(answers)).expect("written");
        assert_eq!(
            note.to_string(),
            "checked 3: 1 fixed settled; 2 later later; 3 disputed settled; 4 fixed open; 9 new cursor not-blocking"
        );
        assert_eq!(
            CheckedNote::of(3, MERGED, None)
                .expect("written")
                .to_string(),
            "checked 3: 1 - settled; 2 - later; 3 - settled; 4 - open; 9 new cursor not-blocking"
        );
        assert_eq!(
            check(2, "note", &note.to_string()),
            Ok(Some(Text::Checked(note)))
        );
    }

    #[test]
    fn the_checked_note_reads_only_the_merged_files_own_lists() {
        let finding_line_only = "heads: abc\n## 1. blocking: x (open after round 1)\nsettled: 1\nlater: none\nraised by: codex\n";
        assert!(CheckedNote::of(2, finding_line_only, None).is_err());
        let error = CheckedNote::of(2, "settled: x\nlater: none\n", None).expect_err("bad list");
        assert!(error.contains("neither `none` nor numbers"), "{error}");
        let error = CheckedNote::of(
            2,
            "settled: none\nlater: none\n## 3. blocking: y (new)\n",
            None,
        )
        .expect_err("no raiser");
        assert!(
            error.contains("new finding 3 of findings-2.md has no `raised by:` reviewer"),
            "{error}"
        );
        let error = CheckedNote::of(2, "settled: none\nlater: none\n", None).expect_err("empty");
        assert!(error.contains("checks no finding"), "{error}");
    }

    #[test]
    fn line_is_one_line_with_tabs_as_spaces() {
        assert_eq!(
            line("2026-12-14T10:00:00Z", "note", "a\tb\nc"),
            "- 2026-12-14T10:00:00Z note: a b c"
        );
    }
}
