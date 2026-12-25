#[cfg(test)]
mod blocks_tests {
    use super::super::*;
    use crate::implement_epic::table::{Step, StepKind, WaitingKind};

    const PROPOSAL: &str =
        "<!-- larch:epic-proposal:start -->\n{\"x\":1}\n<!-- larch:epic-proposal:end -->\n";

    fn table() -> StateTable {
        let mut a = Step::new("1", StepKind::Issue, Some("o/r#1"));
        a.state = StepState::Merged;
        let mut b = Step::new("2", StepKind::Issue, Some("o/r#2"));
        b.blocked_by = vec!["3".to_owned()];
        let mut c = Step::new("3", StepKind::Issue, Some("o/s#3"));
        c.note = "split from 1".to_owned();
        let mut d = Step::new("4", StepKind::Issue, None);
        d.state = StepState::Dropped;
        let mut table = StateTable::new(vec![a, b, c, d]);
        // As protocol 1 reads them: it has no `decided_alone`.
        for step in &mut table.steps {
            step.decided_alone = None;
        }
        table
    }

    #[test]
    fn blocks_are_written_in_order_and_keep_the_proposal() {
        let body = format!("Goal.\n\n{PROPOSAL}");
        let with_state = write_block(&body, "state", Some("S")).expect("state");
        assert!(with_state.starts_with("Goal.\n\n<!-- implement-epic:state:begin -->\nS\n<!-- implement-epic:state:end -->\n<!-- larch:epic"));
        let with_plan = write_block(&with_state, "plan", Some("P\n")).expect("plan");
        assert!(with_plan.find("plan:begin") < with_plan.find("state:begin"));
        let with_cont = write_block(&with_plan, "continuation", Some("C")).expect("continuation");
        assert!(with_cont.find("state:end") < with_cont.find("continuation:begin"));
        assert_eq!(read_block(&with_cont, "state").as_deref(), Some("S\n"));
        let rewritten = write_block(&with_cont, "state", Some("T")).expect("rewrite");
        assert_eq!(read_block(&rewritten, "state").as_deref(), Some("T\n"));
        assert!(
            rewritten.ends_with(PROPOSAL),
            "the proposal block is untouched"
        );
        let dropped = write_block(&rewritten, "continuation", None).expect("drop");
        assert_eq!(read_block(&dropped, "continuation"), None);
        assert_eq!(
            write_block(&dropped, "continuation", None).as_deref(),
            Ok(dropped.as_str())
        );
        let plain = write_block("Goal.", "state", Some("S")).expect("plain");
        assert_eq!(
            plain,
            "Goal.\n\n<!-- implement-epic:state:begin -->\nS\n<!-- implement-epic:state:end -->\n"
        );
        assert!(write_block("<!-- implement-epic:state:begin -->\n", "plan", Some("x")).is_err());
    }

    #[test]
    fn the_state_block_round_trips_and_reads_older_state() {
        let state = DurableState {
            table: table(),
            waiting: vec![WaitingRow {
                kind: WaitingKind::Question,
                reference: "q1".to_owned(),
                holds: vec!["2".to_owned()],
                since: "t".to_owned(),
                why: "uses ```fences```".to_owned(),
            }],
            found: Vec::new(),
            moved: Vec::new(),
            no_skill_steps: true,
            limit: None,
            broken_limit: None,
            migrated: None,
        };
        let rendered = render_state(&state);
        assert!(rendered.starts_with("Skill steps: none\n\n```state.tsv\n"));
        assert_eq!(parse_state(&rendered), Ok(state));
        let older = format!("```state.tsv\n{}```\n", table().render());
        let parsed = parse_state(&older).expect("older");
        assert!(parsed.waiting.is_empty() && !parsed.no_skill_steps);
        assert!(parse_state("```state.tsv\nbad\n```\n").is_err());
    }

    #[test]
    fn the_plan_table_orders_rows_after_their_blockers() {
        let what: BTreeMap<String, String> = [("1".to_owned(), "Original text".to_owned())].into();
        let titles: BTreeMap<String, String> =
            [("o/r#2".to_owned(), "Second | title".to_owned())].into();
        let rows = plan_rows(&table(), &what, &titles);
        let order: Vec<&str> = rows.iter().map(|row| row.step.as_str()).collect();
        assert_eq!(order, ["1", "3", "2"]);
        assert_eq!(rows[0].status, "Doing");
        assert_eq!(rows[1].what, "split from 1 (the note: no title yet)");
        let rendered = render_plan(&rows);
        assert!(rendered.contains("| 2 | Todo | o/r#2 | 3 | Second \\| title |"));
        assert_eq!(parse_plan(&rendered), rows);
        let mut later = table();
        later.steps[1].blocked_by.clear();
        later
            .steps
            .push(Step::new("5", StepKind::Issue, Some("o/r#5")));
        later.steps[0].state = StepState::Dropped;
        let changes = plan_changes(&rows, &plan_rows(&later, &what, &titles));
        assert_eq!(changes, ["reblocked 2: 3 -> -", "added 5", "removed 1"]);
        assert_eq!(plan_status(StepState::Done), "Done");
    }

    /// #9164: `<step>:agreed` is placed as `<step>`, and a cycle is found
    /// though the rows are still placed in table order.
    #[test]
    fn an_agreed_blocker_places_like_its_step_and_a_cycle_is_found() {
        let mut s1 = Step::new("s1", StepKind::Issue, Some("o/r#1"));
        s1.note = "first".to_owned();
        let mut s3 = Step::new("s3", StepKind::Issue, Some("o/r#3"));
        s3.blocked_by = vec!["s2:agreed".to_owned()];
        let s2 = Step::new("s2", StepKind::Issue, Some("o/r#2"));
        let mut table = StateTable::new(vec![s1, s3, s2]);
        table.protocol = 2;
        let none = BTreeMap::new();
        let order = |table: &StateTable| -> Vec<String> {
            plan_rows(table, &none, &none)
                .into_iter()
                .map(|row| row.step)
                .collect()
        };
        assert_eq!(order(&table), ["s1", "s2", "s3"]);
        assert!(!plan_cycle(&table));
        assert_eq!(
            plan_rows(&table, &none, &none)[2].blocked_by,
            "s2:agreed",
            "the cell keeps the reference as written"
        );

        table.steps[2].blocked_by = vec!["s3".to_owned()];
        assert!(plan_cycle(&table));
        assert_eq!(order(&table), ["s1", "s3", "s2"]);
        // A dropped step leaves the cycle.
        table.steps[1].state = StepState::Dropped;
        assert!(!plan_cycle(&table));
    }

    /// #9164: the What a body already gives: its plan block's rows less
    /// those still marked with their note; before the first checkpoint, its
    /// own `Step` table's.
    #[test]
    fn known_what_reads_the_plan_block_or_the_plans_own_table() {
        let own = "| Step | Issue | What |\n|---|---|---|\n| s1 | o/r#1 | Parse it |\n";
        assert_eq!(known_what(own)["s1"], "Parse it");
        assert!(known_what("").is_empty());
        let plan = "| Step | Status | Issue | Blocked by | What |\n|---|---|---|---|---|\n| s1 | Todo | o/r#1 | - | Parse \\| it |\n| s2 | Todo | o/r#2 | - | later (the note: no title yet) |\n";
        let body = write_block(own, "plan", Some(plan)).expect("plan");
        let what = known_what(&body);
        assert_eq!(what.len(), 1, "{what:?}");
        assert_eq!(what["s1"], "Parse | it");
        // A state block with no plan block: no What, as the checkpoint reads it.
        let state = write_block("Goal.\n", "state", Some("S")).expect("state");
        assert!(known_what(&format!("{state}{own}")).is_empty());
    }

    #[test]
    fn the_first_checkpoint_replaces_the_plans_own_step_table() {
        let body = "Intro\n\n| Step | Issue | What |\n|---|---|---|\n| `1` | o/r#1 | Do it |\n| 2 | o/r#2 | Then |\n\nAfter\n";
        let ((start, stop), rows) = plan_table(body).expect("table");
        assert_eq!((start, stop), (2, 5));
        assert_eq!(rows["1"], "Do it");
        let taken = take_plan_table(body);
        assert_eq!(
            taken,
            "Intro\n\n<!-- implement-epic:plan:begin -->\n<!-- implement-epic:plan:end -->\n\nAfter\n"
        );
        let filled = write_block(&taken, "plan", Some("P")).expect("fill");
        assert!(filled.contains("plan:begin -->\nP\n<!--"));
        assert_eq!(take_plan_table("no table"), "no table");
        assert!(plan_table("```\n| Step |\n```\n").is_none());
    }

    #[test]
    fn session_comments_split_at_the_cap() {
        let small = compose_comments("costs", "20260101T000000Z", "row\n");
        assert_eq!(small.len(), 1);
        assert!(
            small[0]
                .starts_with("<!-- implement-epic:costs:20260101T000000Z -->\n```text\nrow\n```\n")
        );
        assert_eq!(
            parse_comment("costs", &small[0]),
            Some(("20260101T000000Z".to_owned(), 1, "row\n".to_owned()))
        );
        let line = "x".repeat(1_000) + "\n";
        let big = compose_comments("timeline", "k", &line.repeat(130));
        assert_eq!(big.len(), 3);
        assert!(big.iter().all(|part| part.len() <= limits::COMMENT_SPLIT));
        assert!(big[1].starts_with("<!-- implement-epic:timeline:k:2 -->"));
        assert_eq!(
            parse_comment("timeline", &big[2]).map(|(_, part, _)| part),
            Some(3)
        );
        // The fences and the publication line count too.
        for text in [
            format!("{}\n{}\n", "`".repeat(50), "z".repeat(64_748)),
            "`".repeat(70_000),
            format!("{}\n", "`".repeat(9_000)).repeat(9),
        ] {
            let parts = compose_publication("timeline", "20260101T000000Z", &"0".repeat(32), &text);
            let mut joined = String::new();
            for part in &parts {
                assert!(part.len() <= limits::COMMENT_SPLIT, "{}", part.len());
                joined += &parse_comment("timeline", part).expect("part").2;
            }
            // Only text with no last line break gains one.
            assert_eq!(joined.trim_end_matches('\n'), text.trim_end_matches('\n'));
            assert!(joined.ends_with('\n') && !joined.ends_with("\n\n"));
        }
        let huge = compose_comments("anomalies", "k", &"y".repeat(70_000));
        assert_eq!(huge.len(), 2);
        assert_eq!(parse_comment("costs", &big[0]), None);
        assert_eq!(
            parse_comment("costs", "<!-- implement-epic:costs:k -->\n```text\nopen\n"),
            None
        );
        // With no fence, or one of two backticks, a blank line or the same two
        // backticks would close the text.
        for unfenced in [
            "text\n### s1\n- 2026-01-01T00:00:00Z note: x\n\n",
            "### s1\n- 2026-01-01T00:00:00Z note: x\n\n",
            "``text\nrow\n``\n",
            "```\nrow\n```\n",
            "````text\nrow\n```\n",
        ] {
            let body = format!("<!-- implement-epic:costs:k -->\n{unfenced}");
            assert_eq!(parse_comment("costs", &body), None, "{unfenced}");
        }
        let empty = compose_comments("anomalies", "k", "");
        assert_eq!(
            parse_comment("anomalies", &empty[0]).map(|(_, _, text)| text),
            Some(String::new())
        );
    }

    #[test]
    fn continuations_have_a_fixed_form() {
        let good = "#### Where the run stands\nx\n#### First\nnone.\n#### Instructions\nnone.\n";
        assert_eq!(check_continuation(good), Ok(()));
        assert!(check_continuation(&format!("## Status\n{good}")).is_err());
        assert!(
            check_continuation("#### First\n#### Where the run stands\n#### Instructions\n")
                .is_err()
        );
        assert!(
            check_continuation(&format!("{good}<!-- implement-epic:state:begin -->\n")).is_err()
        );
        assert!(check_continuation(&format!("{good}{}", "line\n".repeat(60))).is_err());
        assert!(check_continuation(&format!("{good}#hashtag\n")).is_ok());
    }

    #[test]
    fn checkpoint_and_summary_lines() {
        assert_eq!(steps_line(&table()), "steps 4 0 1 0 0 0 2 1");
        let text = summary(
            "U",
            "[EPIC] Fix it",
            4,
            &["https://x/o/r".to_owned()],
            " Done. ",
        );
        assert_eq!(
            text,
            "FYI: Epic done: U\n[EPIC] Fix it\nChild Issues: 4\nAffected Repos:\nhttps://x/o/r\nSummary: Done.\n"
        );
    }

    #[test]
    fn the_state_protocol_line_is_read_and_an_unknown_one_refused() {
        let mut state = DurableState {
            table: table(),
            ..DurableState::default()
        };
        state.table.protocol = 2;
        assert_eq!(render_state_for(&state, 1), render_state(&state));
        let two = render_state_for(&state, 2);
        assert!(two.starts_with("Protocol: 2\n"), "{two}");
        assert_eq!(state_protocol(&two), Ok(2));
        assert_eq!(parse_state_for(&two, 2), Ok(state.clone()));
        assert_eq!(state_protocol(&render_state(&state)), Ok(1));
        assert_eq!(state_protocol(&format!("<!-- hidden -->\n{two}")), Ok(2));
        assert_eq!(
            state_protocol("Protocol: 9\n"),
            Err("this epic's records are protocol 9, newer than this larch reads".to_owned())
        );
        let body = "x\n<!-- implement-epic:state:begin -->\nProtocol: 9\n<!-- implement-epic:state:end -->\n";
        assert!(read_state(body, 1).is_err());
        assert!(read_state(body, 2).is_err());
        assert_eq!(read_state("no blocks\n", 2), Ok(None));
        let body = write_block("x\n", "state", Some(&two)).expect("write");
        let read = read_state(&body, 2).expect("read").expect("state");
        assert_eq!((read.protocol, read.state), (2, state));
    }

    #[test]
    fn block_marks_must_pair_under_protocol_two() {
        let b = "<!-- implement-epic:state:begin -->\n";
        let e = "<!-- implement-epic:state:end -->\n";
        let broken = "the epic's state block is broken: its begin and end marks don't pair. Mend the description by hand";
        for body in [
            format!("{b}S\n{b}T\n{e}"),
            format!("{e}S\n{b}T\n"),
            format!("{b}S\n"),
            format!("{b}S\n{e}{e}"),
        ] {
            assert_eq!(check_pairs(&body), Err(broken.to_owned()), "{body}");
            assert_eq!(read_state(&body, 2), Err(broken.to_owned()), "{body}");
        }
        let fenced = format!("{b}S\n{e}```text\n{b}{e}{e}```\n");
        assert_eq!(check_pairs(&fenced), Ok(()));
        assert_eq!(check_pairs("nothing\n"), Ok(()));
        // Protocol 1 keeps today's reading.
        assert!(read_state(&format!("{b}S\n{b}T\n{e}"), 1).is_ok());
    }

    #[test]
    fn the_writer_line_reads_back_and_the_protocol_reader_passes_it() {
        let line = writer_line("20260102T030405Z", "2026-01-02T03:04:05Z");
        assert_eq!(
            line,
            "<!-- implement-epic:writer 20260102T030405Z 2026-01-02T03:04:05Z -->"
        );
        let content = format!("{line}\n{PROTOCOL_LINE}\n\n```state.tsv\n```\n");
        assert_eq!(
            read_writer(&content),
            Some((
                "20260102T030405Z".to_owned(),
                "2026-01-02T03:04:05Z".to_owned()
            ))
        );
        assert_eq!(state_protocol(&content), Ok(2));
        assert_eq!(read_writer("Protocol: 2\n"), None);
        for bad in [
            "<!-- implement-epic:writer k 2026-01-02 -->",
            "<!-- implement-epic:writer k zzzz-01-02T03:04:05Z -->",
            "<!-- implement-epic:writer  2026-01-02T03:04:05Z -->",
        ] {
            assert_eq!(read_writer(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_later_session_is_found_by_the_writer_line_or_a_comment_key() {
        assert_eq!(
            key_started("20260102T030405Z-ab"),
            Some("2026-01-02T03:04:05Z".to_owned())
        );
        assert_eq!(key_started("session"), None);
        assert_eq!(key_started("2026010T030405Z1"), None);
        let own = "20260102T030405Z";
        let started = "2026-01-02T03:04:05Z";
        let writer = |key: &str, time: &str| Some((key.to_owned(), time.to_owned()));
        // Its own line, an older one, and a tie are not later.
        assert_eq!(later_session(own, started, writer(own, started), &[]), None);
        assert_eq!(
            later_session(own, started, writer("old", "2026-01-01T00:00:00Z"), &[]),
            None
        );
        assert_eq!(
            later_session(own, started, writer("tie", started), &[]),
            None
        );
        assert_eq!(
            later_session(own, started, writer("new", "2026-01-03T00:00:00Z"), &[]),
            writer("new", "2026-01-03T00:00:00Z")
        );
        // A comment key alone; one of another form is ignored.
        let keys = [
            "20260104T000000Z".to_owned(),
            "zzzz".to_owned(),
            own.to_owned(),
        ];
        assert_eq!(
            later_session(own, started, writer("old", "2026-01-01T00:00:00Z"), &keys),
            writer("20260104T000000Z", "2026-01-04T00:00:00Z")
        );
        assert_eq!(
            later_session(own, started, None, &["other-form".to_owned()]),
            None
        );
    }

    #[test]
    fn protocol_two_summary_lists_repos_and_issues_past_the_child_limit() {
        let repos = ["https://x/o/a".to_owned(), "https://x/o/b".to_owned()];
        let issue = ["https://x/o/a/issues/9".to_owned()];
        assert_eq!(
            summary_two("U", "T", 2, &repos, &issue, " Done. "),
            "FYI: Epic done: U\nT\nChild Issues: 2\nAffected Repos:\nhttps://x/o/a\nhttps://x/o/b\nNot children (the forge's child limit):\nhttps://x/o/a/issues/9\nSummary: Done.\n"
        );
        assert_eq!(
            summary_two("U", "T", 2, &repos[..1], &[], "Done."),
            "FYI: Epic done: U\nT\nChild Issues: 2\nAffected Repos:\nhttps://x/o/a\nSummary: Done.\n"
        );
    }

    #[test]
    fn a_summary_file_that_repeats_the_header_gets_it_once() {
        let written = summary_two(
            "https://x/o/a/issues/1",
            "T",
            1,
            &["https://x/o/a".to_owned()],
            &["https://x/o/a/issues/9".to_owned()],
            "Shipped it.\nAll of it.",
        );
        assert_eq!(
            summary_text(&format!("\n{written}")),
            Ok("Shipped it.\nAll of it.".to_owned())
        );
        // A URL that opens the text after the blank line is the text's.
        let text = "FYI: Epic done: U\nT\nChild Issues: 1\nAffected Repos:\nhttps://x/o/a\n\nhttps://x/o/a/pull/3 landed.\n";
        assert_eq!(
            summary_text(text),
            Ok("https://x/o/a/pull/3 landed.".to_owned())
        );
        assert_eq!(summary_text("Plain text.\n"), Ok("Plain text.".to_owned()));
        assert_eq!(summary_text("Summary: Plain.\n"), Ok("Plain.".to_owned()));
        for refused in [
            "",
            " \n\n",
            "FYI: Epic done: U\nT\nChild Issues: 1\nAffected Repos:\nhttps://x/o/a\nSummary: \n",
        ] {
            assert!(summary_text(refused).is_err(), "{refused:?}");
        }
    }
}
