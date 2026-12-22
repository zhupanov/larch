//! The audit's parsing and report, fed by the writers `/implement-epic` uses,
//! so a reader that drifts from its writer fails here.

#[cfg(test)]
mod audit_tests {
    use super::super::proposals::{self, NO_PROPOSALS};
    use super::super::report::{Audit, Ending, EpicFacts, ending, evidence, normalize_anomaly};
    use super::super::*;
    use crate::implement_epic::blocks::compose_comments;
    use crate::implement_epic::cost::{
        AGENTS_HEADER, AgentRow, CheckpointLine, Skills, StepFigures, context_line,
        recorded_late_line, render_agents, render_checkpoints, render_drains, render_rows,
        render_session, transcript_line,
    };
    use crate::implement_epic::found::anomaly_entry;
    use crate::implement_epic::table::{Review, StateTable, Step, StepKind, StepState};
    use crate::implement_epic::waiting::log_line;
    use std::collections::BTreeSet;
    use std::fmt::Write as _;

    const K1: &str = "20261201T080000Z";
    const K2: &str = "20261201T100000Z";
    const K3: &str = "20261201T120000Z";

    fn comment(id: &str, trusted: bool, body: &str) -> Comment {
        Comment {
            id: id.to_owned(),
            author: if trusted { "run" } else { "stranger" }.to_owned(),
            author_id: String::new(),
            trusted,
            body: body.to_owned(),
            created_at: String::new(),
            system: false,
        }
    }

    fn agent(item: &str, role: &str, description: &str, cents: u128, at: &str) -> AgentRow {
        AgentRow {
            id: description.to_owned(),
            description: description.to_owned(),
            item: item.to_owned(),
            role: role.to_owned(),
            requests: 10,
            first: at.to_owned(),
            last: at.to_owned(),
            cost: cents * 10_000_000_000,
            ..AgentRow::default()
        }
    }

    /// A session's three blocks as a checkpoint writes them.
    struct Blocks {
        timeline: String,
        anomalies: String,
        costs: String,
    }

    fn blocks(
        key: &str,
        session: u32,
        steps: &[(&str, &[(&str, &str)])],
        anomalies: &[&str],
    ) -> Blocks {
        let hour = &key[9..11];
        let at = |minute: u32| format!("2026-12-01T{hour}:{minute:02}:00Z");
        let mut timeline = format!("### run\n{}\n", log_line(&at(0), "note", "session start"));
        for (step, lines) in steps {
            let _ = writeln!(timeline, "### {step}");
            for (index, (phase, text)) in lines.iter().enumerate() {
                let minute = u32::try_from(index).unwrap_or(0) + 1;
                timeline.push_str(&log_line(&at(minute), phase, text));
                timeline.push('\n');
            }
        }
        let mut anomaly_text = String::new();
        for (index, what) in anomalies.iter().enumerate() {
            let number = u32::try_from(index).unwrap_or(0) + 1;
            anomaly_text.push_str(&anomaly_entry(
                number,
                what,
                "checkpoint",
                "retried",
                "- none",
            ));
            anomaly_text.push('\n');
        }
        let mut rows = vec![agent(
            &session.to_string(),
            "session",
            &format!("session {session}"),
            300,
            &at(30),
        )];
        for (step, _) in steps {
            rows.push(agent(step, "own", &format!("{step} own"), 200, &at(10)));
            rows.push(agent(
                step,
                "review",
                &format!("{step} review"),
                100,
                &at(20),
            ));
        }
        let driver = agent("-", "other", "loop", 50, &at(40));
        let mut costs = render_rows(key, session, &rows, Some(&driver));
        let _ = writeln!(costs, "driver {} 40 90000 6.50 1", at(40));
        Blocks {
            timeline,
            anomalies: anomaly_text,
            costs,
        }
    }

    fn post(comments: &mut Vec<Comment>, key: &str, blocks: &Blocks) {
        for (name, content) in [
            ("timeline", &blocks.timeline),
            ("anomalies", &blocks.anomalies),
            ("costs", &blocks.costs),
        ] {
            if content.is_empty() {
                continue;
            }
            for (index, part) in compose_comments(name, key, content).into_iter().enumerate() {
                let id = format!("{name}-{key}-{}", index + 1);
                comments.push(comment(&id, true, &part));
            }
        }
    }

    fn state() -> StateTable {
        let mut s1 = Step::new("s1", StepKind::Issue, Some("a/app#2"));
        s1.state = StepState::Done;
        s1.rounds = 2;
        s1.review = Review::Disputed;
        s1.blocking = 1;
        let mut s2 = Step::new("s2", StepKind::Issue, Some("a/app#3"));
        s2.state = StepState::Review;
        s2.rounds = 1;
        s2.red_after = 1;
        StateTable::new(vec![s1, s2])
    }

    /// Three sessions: S1 drained with s1 and s2 under way, S2 broke (its costs
    /// block is malformed), S3 finished the epic. A checkpoint failure recurs.
    fn three_sessions() -> Vec<Comment> {
        let mut comments = Vec::new();
        let mut first = blocks(
            K1,
            1,
            &[
                ("s1", &[("own 1", "new"), ("wait", "CI on a/app#4 abc")]),
                ("s2", &[("own 1", "new")]),
            ],
            &["checkpoint write failed 2 times"],
        );
        first.costs = first.costs.clone()
            + &context_line("210000", true)
            + "\nspend 6.50\ntripwire 20.00 ok\n";
        post(&mut comments, K1, &first);
        let mut second = blocks(
            K2,
            2,
            &[
                (
                    "s1",
                    &[("own 2", "session"), ("escalate", "disputed: finding 2")],
                ),
                ("s2", &[("own 2", "red")]),
            ],
            &["checkpoint write failed 3 times"],
        );
        second.costs = "not a header\n".to_owned();
        post(&mut comments, K2, &second);
        let third = blocks(
            K3,
            3,
            &[
                ("s1", &[("own 3", "conflict"), ("merged", "a/app#4 def")]),
                ("s2", &[("own 3", "stale")]),
            ],
            &["a lone surprise"],
        );
        post(&mut comments, K3, &third);
        comments
    }

    fn facts(open: bool) -> EpicFacts {
        EpicFacts {
            reference: "a/app#1".to_owned(),
            forge: "github".to_owned(),
            open,
            url: "https://example.test/a/app/issues/1".to_owned(),
            state: Some(state()),
            has_plan: true,
        }
    }

    #[test]
    fn session_keys_are_compact_utc_times() {
        assert!(is_session_key(K1));
        assert!(!is_session_key("20261201T0800Z"));
        assert!(!is_session_key("2026120xT080000Z"));
        assert!(!is_session_key("begin"));
        assert!(is_session_key("20261201T080000Z-9f3a"));
        assert!(!is_session_key("20261201T080000Z-9F3A"));
    }

    #[test]
    fn continuation_parts_join_in_order() {
        let long: String = (0..2_000)
            .map(|n| {
                log_line(
                    "2026-12-01T08:00:00Z",
                    "note",
                    &format!("line {n} {}", "x".repeat(40)),
                ) + "\n"
            })
            .collect();
        let content = format!("### run\n{long}");
        let parts = compose_comments("timeline", K1, &content);
        assert!(
            parts.len() >= 2,
            "the fixture must continue past one comment"
        );
        // Post the continuation first: order on the forge must not matter.
        let mut comments: Vec<Comment> = parts
            .iter()
            .enumerate()
            .rev()
            .map(|(index, body)| comment(&format!("c{}", index + 1), true, body))
            .collect();
        comments.push(comment("other", true, "an ordinary comment"));
        let gathered = gather(&comments);
        let joined = &gathered.sessions[K1]["timeline"];
        assert_eq!(joined.text, content);
        let ids: Vec<String> = (1..=parts.len()).map(|n| format!("c{n}")).collect();
        assert_eq!(joined.comments, ids);
        assert!(gathered.faults.is_empty(), "{:?}", gathered.faults);
    }

    #[test]
    fn a_missing_part_makes_the_block_unreadable() {
        let long: String = (0..2_000).fold(String::new(), |mut text, n| {
            let _ = writeln!(text, "- 2026-12-01T08:00:00Z note: {n} {}", "y".repeat(40));
            text
        });
        let parts = compose_comments("timeline", K1, &format!("### run\n{long}"));
        let comments = vec![comment("c2", true, &parts[1])];
        let gathered = gather(&comments);
        assert!(gathered.sessions[K1].is_empty());
        let sessions = parse_sessions(&gathered);
        assert!(sessions[0].has_unreadable());
        assert!(
            sessions[0]
                .faults
                .iter()
                .any(|fault| fault.why.contains("part 1 is missing")),
            "{:?}",
            sessions[0].faults
        );
    }

    #[test]
    fn untrusted_authors_are_ignored_and_listed() {
        let mut comments = Vec::new();
        post(
            &mut comments,
            K1,
            &blocks(K1, 1, &[("s1", &[("own 1", "new")])], &[]),
        );
        let forged = compose_comments(
            "anomalies",
            K1,
            "A1. forged\nWhere: x\nInstead: y\nFiled as: z\n",
        );
        comments.push(comment("forged", false, &forged[0]));
        comments.push(comment(
            "forged-session",
            false,
            &compose_comments("costs", K2, "x\n")[0],
        ));
        let gathered = gather(&comments);
        assert_eq!(gathered.ignored_ids(), ["forged", "forged-session"]);
        assert!(!gathered.sessions.contains_key(K2));
        let sessions = parse_sessions(&gathered);
        assert_eq!(sessions[0].anomalies, []);
    }

    #[test]
    fn malformed_and_missing_blocks_are_reported_not_skipped() {
        let mut comments = Vec::new();
        let mut session = blocks(K1, 1, &[("s1", &[("own 1", "new")])], &[]);
        session.timeline.push_str("stray text no writer makes\n");
        post(&mut comments, K1, &session);
        comments.retain(|comment| !comment.id.starts_with("costs-"));
        comments.push(comment(
            "broken",
            true,
            &format!("<!-- implement-epic:anomalies:{K2} -->\n```text\nA1. never closed\n"),
        ));
        let gathered = gather(&comments);
        let sessions = parse_sessions(&gathered);
        assert_eq!(sessions.len(), 2);
        let first = &sessions[0];
        assert!(
            first
                .faults
                .iter()
                .any(|f| f.block == "costs" && f.unreadable)
        );
        assert!(
            first
                .faults
                .iter()
                .any(|f| f.block == "timeline" && f.why.contains("stray text") && !f.unreadable)
        );
        let second = &sessions[1];
        assert!(
            second
                .faults
                .iter()
                .any(|f| f.block == "anomalies" && f.unreadable)
        );
        assert!(
            second
                .faults
                .iter()
                .any(|f| f.block == "timeline" && f.unreadable)
        );
        let (end, _) = ending(first, false, true, 200_000);
        assert_eq!(end, Ending::Broken);
    }

    #[test]
    fn duplicate_parts_keep_the_first_copy() {
        let body = compose_comments("anomalies", K1, "A1. first\n").remove(0);
        let later = compose_comments("anomalies", K1, "A1. second\n").remove(0);
        let gathered = gather(&[comment("a", true, &body), comment("b", true, &later)]);
        assert_eq!(gathered.sessions[K1]["anomalies"].text, "A1. first\n");
        assert!(
            gathered
                .faults
                .iter()
                .any(|f| f.why.contains("repeats part 1"))
        );
    }

    #[test]
    fn costs_read_back_what_the_checkpoint_writes() {
        let session = blocks(K1, 4, &[("s1", &[("own 1", "new")])], &[]);
        let text = session.costs
            + &context_line("150000", false)
            + "\nspend 5.00\ntripwire 20.00 tripped started 22.00\n";
        let (costs, bad) = parse_costs(&text).expect("costs");
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(costs.rows.len(), 4);
        assert_eq!(costs.rows[0].key, K1);
        assert_eq!(costs.rows[1].key, format!("{K1}.4"));
        assert_eq!(costs.rows[1].cost, 30_000);
        assert_eq!(costs.driver[0].tokens, 90_000);
        assert_eq!(costs.context, Some((150_000, false)));
        assert!(matches!(costs.tripwire, Some(TripLine::Tripped { .. })));
        assert_eq!(costs.prices_read, None, "protocol 1 writes no date");
        assert!(parse_costs("key\tnope\n").is_err());
        // Protocol 2 names the date of its prices.
        let (costs, bad) = parse_costs(&format!("{text}prices read 2026-11-14\n")).expect("costs");
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(costs.prices_read.as_deref(), Some("2026-11-14"));
    }

    /// #9354: a session that tripped on an average ends naming that
    /// average per step; one that tripped on a step's or a work's own cost
    /// names the step or the work, as the tripwire table does.
    #[test]
    fn a_tripwire_ending_names_an_average_or_a_step() {
        let base = blocks(K1, 4, &[("s1", &[("own 1", "new")])], &[]).costs;
        let tripped = |verdict: &str| {
            let (costs, bad) =
                parse_costs(&format!("{base}spend 5.00\n{verdict}\n")).expect("costs");
            assert!(bad.is_empty(), "{bad:?}");
            let session = Session {
                key: K1.to_owned(),
                costs: Some(costs),
                ..Session::default()
            };
            ending(&session, false, true, 200_000)
        };
        assert_eq!(
            tripped("tripwire 20.00 tripped started 22.70"),
            (
                Ending::Tripwire,
                "the tripwire tripped: started average 22.70 USD per step".to_owned()
            )
        );
        assert_eq!(
            tripped("tripwire 20.00 tripped s2 21.00"),
            (
                Ending::Tripwire,
                "the tripwire tripped: step s2 cost 21.00 USD".to_owned()
            )
        );
        assert_eq!(
            tripped("tripwire 20.00 tripped @q6 21.00"),
            (
                Ending::Tripwire,
                "the tripwire tripped: work @q6 cost 21.00 USD".to_owned()
            )
        );
    }

    #[test]
    fn costs_read_the_protocol_two_transcript_line() {
        let session = blocks(K1, 4, &[("s1", &[("own 1", "new")])], &[]);
        let (costs, bad) = parse_costs(&session.costs).expect("costs");
        assert_eq!(costs.transcript, None);
        let text = session.costs + &transcript_line("0b6fd1c2-aa") + "\n";
        let (costs, bad_two) = parse_costs(&text).expect("costs");
        assert!(bad.is_empty() && bad_two.is_empty(), "{bad_two:?}");
        assert_eq!(costs.transcript.as_deref(), Some("0b6fd1c2-aa"));
        let (_, bad) = parse_costs(&(text + "transcript ../x\n")).expect("costs");
        assert_eq!(bad, ["transcript ../x"]);
    }

    /// The session's costs as a protocol-2 checkpoint writes them: parts
    /// separated by blank lines, the agents table first.
    fn protocol_two(key: &str, session: u32, at: &str) -> String {
        let rows = vec![
            agent(
                &session.to_string(),
                "session",
                &format!("session {session}"),
                300,
                at,
            ),
            agent("s1", "own", "s1 own", 200, at),
        ];
        let driver = agent("-", "other", "loop", 50, at);
        let parts = [
            render_agents(key, session, &rows, Some(&driver)),
            "driver-interval L1 - 2026-12-01T08:30:00.250Z\n".to_owned(),
            format!("driver {at} 40 90000 5.50 1\n"),
            context_line("1000", false) + "\n",
            "prices read 2026-11-14\n".to_owned(),
            "spend 5.50\n".to_owned(),
            "tripwire 20.00 ok\n".to_owned(),
        ];
        parts.join("\n")
    }

    #[test]
    fn both_costs_forms_read_by_column_name() {
        let at = "2026-12-01T08:30:00Z";
        let old = blocks(K1, 4, &[("s1", &[("own 1", "new")])], &[]).costs;
        let (old, bad) = parse_costs(&old).expect("version 58");
        assert!(bad.is_empty(), "{bad:?}");
        let (new, bad) = parse_costs(&protocol_two(K1, 4, at)).expect("protocol 2");
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(new.rows.len(), 3);
        assert_eq!(new.rows[1].key, format!("{K1}.4"));
        assert_eq!((old.rows[1].cost, new.rows[1].cost), (30_000, 30_000));
        assert_eq!(new.rows[1].column("cost"), "3.0000");
        assert_eq!(old.rows[1].column("cost"), "3.00", "cents as written");
        assert_eq!(new.rows[0].column("agent"), "loop");
        assert_eq!(new.prices_read.as_deref(), Some("2026-11-14"));
        assert_eq!(
            new.driver_interval
                .map(|line| (line.loop_id, line.from, line.to)),
            Some(("L1".to_owned(), None, "2026-12-01T08:30:00.250Z".to_owned()))
        );
        assert_eq!(new.context, Some((1000, false)));
        for name in AGENTS_HEADER.split('\t') {
            if !ROWS_HEADER.split('\t').any(|old| old == name) {
                assert_eq!(old.rows[1].column(name), "-", "{name} is unknown");
            }
        }
        // A table or column the reader doesn't know is skipped.
        let later =
            protocol_two(K1, 4, at).replacen(AGENTS_HEADER, &format!("{AGENTS_HEADER}\tlater"), 1);
        let widened: String = later
            .lines()
            .map(|line| {
                if line.starts_with(K1) {
                    format!("{line}\tx\n")
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        let text = format!("table later\nname\tvalue\nx\t1\n\n{widened}");
        let (read, bad) = parse_costs(&text).expect("unknown parts skipped");
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(read.rows.len(), 3);
        // An agents table lacking a column the audit reads is malformed.
        let lacking = protocol_two(K1, 4, at).replace("\tdescription\t", "\tnote\t");
        assert!(
            parse_costs(&lacking)
                .expect_err("malformed")
                .contains("`description`")
        );
        assert!(parse_costs("driver 2026-12-01T08:30:00Z 1 1 0.10 0\n").is_err());
    }

    /// Protocol 2's session, checkpoints and drains tables as their writers
    /// render them, and a late record's line, with no context line.
    fn session_tables(key: &str, session: u32, at: &str) -> String {
        let rows = vec![
            agent(
                &session.to_string(),
                "session",
                &format!("session {session}"),
                300,
                at,
            ),
            agent("s1", "own", "s1 own", 200, at),
        ];
        let driver = agent("-", "other", "loop", 50, at);
        let named = format!("{key}.{session}");
        let figures = StepFigures(["2", "1.25", "3", "-", "0", "-"].map(str::to_owned));
        let parts = [
            render_agents(key, session, &rows, Some(&driver)),
            render_session(
                key,
                session,
                &rows,
                crate::implement_epic::cost::Driver::Priced(Some(&driver)),
                &format!("session {session}"),
                Skills {
                    session: "-",
                    loop_driver: "-",
                },
                &figures,
                "gave up s4",
            ),
            render_checkpoints(
                &named,
                &[CheckpointLine {
                    time: at.to_owned(),
                    requests: 40,
                    context: 90_000,
                    dollars: "3.0000".to_owned(),
                    finished: 2,
                }],
            ),
            render_drains(&named, &format!("{at}\t210000\n")).expect("a drain"),
            "prices read 2026-11-14\n".to_owned(),
            recorded_late_line("2026-12-01T09:00:00Z") + "\n",
        ];
        parts.join("\n")
    }

    #[test]
    fn the_session_tables_read_by_name_and_reach_the_report() {
        let at = "2026-12-01T08:30:00Z";
        let (costs, bad) = parse_costs(&session_tables(K1, 4, at)).expect("protocol 2");
        assert!(bad.is_empty(), "{bad:?}");
        let row = costs.session_row(K1).expect("the session row");
        assert_eq!(row["total"], "5.0000");
        assert_eq!(row["driver"], "3.0000");
        assert_eq!(row["note"], "gave up s4");
        assert_eq!(costs.session.len(), 2);
        assert_eq!(costs.session[1]["note"], "loop driver");
        assert_eq!(costs.checkpoints[0]["context"], "90000");
        assert_eq!(costs.drains[0]["context"], "210000");
        assert_eq!(costs.recorded_late.as_deref(), Some("2026-12-01T09:00:00Z"));
        let mut comments = Vec::new();
        let mut first = blocks(K1, 4, &[("s1", &[("own 1", "new")])], &[]);
        first.costs = session_tables(K1, 4, at);
        post(&mut comments, K1, &first);
        let sessions = parse_sessions(&gather(&comments));
        assert!(sessions[0].faults.is_empty(), "{:?}", sessions[0].faults);
        // With no context line, the drains table says the session drained.
        let (end, why) = ending(&sessions[0], false, true, 200_000);
        assert_eq!(end, Ending::Drained, "{why}");
        let report = render(&comments, &facts(true));
        assert!(
            report.contains("- Summary row: 2026-12-01T08:30:00Z to 2026-12-01T08:30:00Z, 20 requests (0 over 200k, 0 written again), session agent 3.0000 USD, other agents 2.0000 USD, total 5.0000 USD; steps finished 2 (average 1.25), started 3 (average -), skill targets 0 (average -); skill -; note: gave up s4\n"),
            "{report}"
        );
        assert!(
            report.contains("- Drain: 210000 tokens at 2026-12-01T08:30:00Z\n"),
            "{report}"
        );
        assert!(
            report.contains("- Recorded late: 2026-12-01T09:00:00Z"),
            "{report}"
        );
    }

    #[test]
    fn an_epic_with_a_session_of_each_form_reports_no_fault() {
        let mut comments = Vec::new();
        post(
            &mut comments,
            K1,
            &blocks(K1, 1, &[("s1", &[("own 1", "new")])], &[]),
        );
        let mut second = blocks(K2, 2, &[("s1", &[("own 2", "session")])], &[]);
        second.costs = protocol_two(K2, 2, "2026-12-01T10:30:00Z");
        post(&mut comments, K2, &second);
        let gathered = gather(&comments);
        let sessions = parse_sessions(&gathered);
        for session in &sessions {
            assert!(session.faults.is_empty(), "{:?}", session.faults);
        }
        assert_eq!(sessions[1].number, Some(2));
        let report = render(&comments, &facts(true));
        assert!(report.contains("Faults: 0."), "{report}");
        assert!(report.contains("| owner | 1 | 10 | 2.00 |"), "{report}");
    }

    /// #9396: a checkpoint skips an empty timeline comment, so a session
    /// that checkpointed but logged nothing (one that only drains, or one
    /// that ends blocked) reads with no fault and keeps its own ending.
    #[test]
    fn a_checkpointed_session_that_logged_nothing_has_no_fault() {
        let mut comments = Vec::new();
        let mut drained = blocks(K1, 1, &[], &[]);
        drained.timeline.clear();
        drained.costs.push_str(&context_line("250000", true));
        drained.costs.push('\n');
        post(&mut comments, K1, &drained);
        let mut blocked = blocks(K2, 2, &[], &[]);
        blocked.timeline.clear();
        post(&mut comments, K2, &blocked);
        post(
            &mut comments,
            K3,
            &blocks(K3, 3, &[("s1", &[("own 1", "new")])], &[]),
        );
        let sessions = parse_sessions(&gather(&comments));
        assert_eq!(sessions.len(), 3);
        for session in &sessions {
            assert!(
                session.faults.is_empty(),
                "{}: {:?}",
                session.key,
                session.faults
            );
        }
        assert_eq!(sessions[0].timeline, Some(Vec::new()));
        assert_eq!(sessions[1].timeline, Some(Vec::new()));
        assert_eq!(
            ending(&sessions[0], false, true, 200_000).0,
            Ending::Drained
        );
        assert_eq!(
            ending(&sessions[1], false, true, 200_000).0,
            Ending::Blocked
        );
        let report = render(&comments, &facts(true));
        assert!(report.contains("Faults: 0."), "{report}");
    }

    /// #9396: only a missing timeline reads as empty when the costs read. A
    /// timeline `gather` could not read (a missing part, or a marked comment
    /// with no fenced block) stays unread, so the session stays broken and
    /// the redone section cannot tell.
    #[test]
    fn an_unreadable_timeline_with_readable_costs_stays_unread() {
        let long: String = (0..2_000).fold(String::new(), |mut text, n| {
            let _ = writeln!(text, "- 2026-12-01T08:00:00Z note: {n} {}", "y".repeat(40));
            text
        });
        let marker = compose_comments("timeline", K1, "### run\n")[0]
            .lines()
            .next()
            .expect("a marker line")
            .to_owned();
        for missing_part in [true, false] {
            let mut comments = Vec::new();
            let mut first = blocks(K1, 1, &[], &[]);
            if missing_part {
                first.timeline = format!("### run\n{long}");
                post(&mut comments, K1, &first);
                assert!(comments.iter().any(|c| c.id == format!("timeline-{K1}-2")));
                comments.retain(|comment| comment.id != format!("timeline-{K1}-1"));
            } else {
                first.timeline.clear();
                post(&mut comments, K1, &first);
                comments.push(comment("bare", true, &format!("{marker}\nno block")));
            }
            post(
                &mut comments,
                K2,
                &blocks(K2, 2, &[("s1", &[("own 1", "new")])], &[]),
            );
            let sessions = parse_sessions(&gather(&comments));
            assert_eq!(sessions[0].timeline, None, "{missing_part}");
            assert!(sessions[0].costs.is_some(), "{missing_part}");
            assert!(
                sessions[0]
                    .faults
                    .iter()
                    .any(|fault| fault.block == "timeline" && fault.unreadable),
                "{missing_part}: {:?}",
                sessions[0].faults
            );
            assert_eq!(
                ending(&sessions[0], false, true, 200_000).0,
                Ending::Broken,
                "{missing_part}"
            );
            let report = render(&comments, &facts(true));
            assert!(
                report.contains(&format!(
                    "- After S1 (broken): cannot tell, its timeline is missing or unreadable (`timeline:{K1}`)."
                )),
                "{report}"
            );
            assert!(
                !report.contains("None: no step got a new owner"),
                "{report}"
            );
        }
    }

    /// #9183 acceptance 8: a protocol-2 costs comment with the panel's
    /// `cli:` rows reads without fault, and the report gives each call's
    /// role its own line beside the agents and counts its panel reviews.
    #[test]
    fn panel_cli_rows_read_without_fault_and_count_by_their_own_role() {
        use crate::implement_epic::cost::cli::{USAGE_HEADER, parse_usage, price_usage};
        use crate::implement_epic::cost::prices::PriceTable;
        let at = "2026-12-01T10:30:00Z";
        let usage = format!(
            "{USAGE_HEADER}\ns1\treview\t1\tcodex\t1\tgpt-6.3-astra\t6\t4\t0\t3\t0\t9\t{at}\t{at}\tok\t0\tsubscription\ns1\tcheck\t2\topus\t1\tclaude-opus-5-5\t1000000\t0\t0\t0\t0\t9\t{at}\t{at}\tfailed\t0\tmetered\n"
        );
        let rows = parse_usage("u", &usage).expect("usage");
        let cli = price_usage(&rows, &PriceTable::shipped().expect("prices")).expect("priced");
        let mut costs = protocol_two(K2, 2, at);
        let agents_end = costs.find("\n\n").expect("the agents part ends");
        let extra = render_agents(K2, 2, &cli, None);
        let extra = extra.lines().skip(2).fold(String::new(), |mut text, line| {
            let _ = writeln!(text, "{line}");
            text
        });
        costs.insert_str(agents_end + 1, &extra);
        let (parsed, bad) = parse_costs(&costs).expect("protocol 2 with cli rows");
        assert!(bad.is_empty(), "{bad:?}");
        let keys: Vec<&str> = parsed.rows.iter().map(|row| row.key.as_str()).collect();
        assert!(keys.contains(&"cli:s1:review:1:codex:1:ok"), "{keys:?}");
        assert!(keys.contains(&"cli:s1:check:2:opus:1:failed"), "{keys:?}");
        let mut comments = Vec::new();
        let mut second = blocks(K2, 2, &[("s1", &[("own 2", "session")])], &[]);
        second.costs = costs;
        post(&mut comments, K2, &second);
        let sessions = parse_sessions(&gather(&comments));
        assert!(sessions[0].faults.is_empty(), "{:?}", sessions[0].faults);
        assert_eq!(sessions[0].number, Some(2));
        let report = render(&comments, &facts(true));
        assert!(report.contains("Faults: 0."), "{report}");
        assert!(report.contains("| check-opus | 1 | 1 | 4.00 |"), "{report}");
        assert!(
            report.contains("| review-codex | 1 | 1 | 0.00 |"),
            "{report}"
        );
        assert!(report.contains("| check-opus | 4.00 | 4.00 |"), "{report}");
        assert!(
            report.contains("| review-codex | 0.00 | 0.00 |"),
            "{report}"
        );
        assert!(!report.contains("panel call"), "{report}");
        // The Codex review counts as the step's one reviewer; the Opus
        // check does not.
        assert!(
            report.contains("| s1 | 2 | disputed | 1 | 0 | 0 | 1 | `costs:"),
            "{report}"
        );
    }

    #[test]
    fn a_timeline_with_round_records_reads_without_fault() {
        let records: &[(&str, &str)] = &[
            ("own 1", "new"),
            (
                "note",
                "findings 1: 1 codex,cursor fix blocking accepted; 2 cursor drop - agreed-1",
            ),
            ("note", "findings 2: none codex,cursor"),
            ("note", "panel 4: 3 fix not-blocking tie"),
            (
                "note",
                "checked 3: 1 fixed settled; 2 - open; 5 new cursor blocking",
            ),
        ];
        let mut comments = Vec::new();
        post(&mut comments, K1, &blocks(K1, 1, &[("s1", records)], &[]));
        let sessions = parse_sessions(&gather(&comments));
        assert!(sessions[0].faults.is_empty(), "{:?}", sessions[0].faults);
        let timeline = sessions[0].timeline.as_ref().expect("timeline");
        for entry in timeline {
            assert!(entry.form().is_ok(), "{entry:?}");
        }
        assert_eq!(
            timeline
                .iter()
                .filter(|entry| matches!(
                    entry.form(),
                    Ok(Some(
                        crate::implement_epic::timeline::Text::Findings(_)
                            | crate::implement_epic::timeline::Text::Panel(_)
                            | crate::implement_epic::timeline::Text::Checked(_)
                    ))
                ))
                .count(),
            4
        );
        let report = render(&comments, &facts(true));
        assert!(report.contains("Faults: 0."), "{report}");
    }

    #[test]
    fn endings_follow_the_evidence() {
        let gathered = gather(&three_sessions());
        let sessions = parse_sessions(&gathered);
        let ends: Vec<Ending> = sessions
            .iter()
            .enumerate()
            .map(|(index, session)| ending(session, index == 2, false, 200_000).0)
            .collect();
        assert_eq!(ends, [Ending::Drained, Ending::Broken, Ending::Done]);
        assert_eq!(ending(&sessions[2], true, true, 200_000).0, Ending::Blocked);
        assert_eq!(ending(&sessions[2], false, true, 80_000).0, Ending::Drained);
        assert_eq!(sessions[0].number, Some(1));
    }

    #[test]
    fn the_report_finds_recurring_anomalies_and_redone_work() {
        let gathered = gather(&three_sessions());
        let sessions = parse_sessions(&gathered);
        let epic = facts(false);
        let report = Audit {
            epic: &epic,
            sessions: &sessions,
            unattributed: &[],
            ignored: &[],
            driver_context: 200_000,
        }
        .render();
        let recurring = report
            .split("### Recurring anomalies")
            .nth(1)
            .expect("recurring section");
        assert!(
            recurring.contains(&format!(
                "| checkpoint write failed 2 times | 2 | S1 | `anomalies:{K1}#A1`, `anomalies:{K2}#A1` |"
            )),
            "{report}"
        );
        assert!(
            report.contains("Seen in a single session (not a trend)"),
            "{report}"
        );
        assert!(report.contains("| a lone surprise | S3 | 1 |"), "{report}");
        let redone = report
            .split("### Work redone after a drain or a broken session")
            .nth(1)
            .expect("redone section");
        assert!(
            redone.contains(&format!(
                "| s1 | S1 (drained) | {K2} | own 2: session | `timeline:{K1}`, `timeline:{K2}` |"
            )),
            "{report}"
        );
        assert!(
            redone.contains("| s1 | 20261201T100000Z (broken) |"),
            "{report}"
        );
        assert!(
            report.contains("| s1 | S1, 20261201T100000Z, S3 | done |"),
            "{report}"
        );
        assert!(report.contains("| s2 | 1 | 0 | 1 |"), "{report}");
        assert!(report.contains("| s1 | 0 | 1 | 0 |"), "{report}");
        assert!(
            report.contains(&format!("### `{K2}` (session number unknown)")),
            "{report}"
        );
        assert!(
            report.contains("| s1 | 2 | disputed | 1 | 0 | 0 | 2 |"),
            "{report}"
        );
        assert!(report.contains("disputed: finding 2"), "{report}");
        assert!(report.contains("| S1 | ok |"), "{report}");
        assert!(report.contains("| S3 | not recorded |"), "{report}");
        assert!(report.contains("- Ended: drained (the session agent reached 210000 tokens)"));
        assert!(report.contains("| reviewer | 2 | 20 | 2.00 |"), "{report}");
        assert!(
            report.contains("| Kind | S1 | 20261201T100000Z | S3 | Total |"),
            "{report}"
        );
        assert!(
            report.contains("| issue | 6.00 | 0.00 | 6.00 | 12.00 |"),
            "{report}"
        );
    }

    fn render(comments: &[Comment], epic: &EpicFacts) -> String {
        let gathered = gather(comments);
        let sessions = parse_sessions(&gathered);
        Audit {
            epic,
            sessions: &sessions,
            unattributed: &[],
            ignored: &gathered.ignored_ids(),
            driver_context: 200_000,
        }
        .render()
    }

    #[test]
    fn sessions_that_share_a_number_keep_distinct_labels() {
        // A second /implement-epic invocation numbers its sessions from 1 again.
        let mut comments = Vec::new();
        post(
            &mut comments,
            K1,
            &blocks(K1, 1, &[("s1", &[("own 1", "new")])], &[]),
        );
        post(
            &mut comments,
            K3,
            &blocks(K3, 1, &[("s1", &[("own 2", "session")])], &[]),
        );
        let report = render(&comments, &facts(true));
        assert!(
            report.contains(&format!("| Role | S1 ({K1}) | S1 ({K3}) | Total |")),
            "{report}"
        );
    }

    #[test]
    fn a_step_named_like_a_session_number_keeps_session_cost_as_run() {
        let mut comments = Vec::new();
        post(&mut comments, K1, &blocks(K1, 2, &[], &[]));
        let mut epic = facts(true);
        epic.state = Some(StateTable::new(vec![Step::new(
            "2",
            StepKind::Reformat,
            Some("a/app#9"),
        )]));
        let report = render(&comments, &epic);
        assert!(report.contains("| run | 3.50 | 3.50 |"), "{report}");
        assert!(!report.contains("| reformat |"), "{report}");
    }

    #[test]
    fn redone_work_skips_landed_steps_and_admits_missing_evidence() {
        let mut comments = Vec::new();
        let mut first = blocks(
            K1,
            1,
            &[
                ("s1", &[("own 1", "new"), ("merged", "a/app#4 abc")]),
                ("s2", &[("wait", "question q1")]),
            ],
            &[],
        );
        first.costs.push_str(&context_line("250000", true));
        first.costs.push('\n');
        post(&mut comments, K1, &first);
        post(
            &mut comments,
            K2,
            &blocks(
                K2,
                2,
                &[("s1", &[("own 2", "red")]), ("s2", &[("own 1", "new")])],
                &[],
            ),
        );
        let report = render(&comments, &facts(true));
        let redone = report
            .split("### Work redone after a drain or a broken session")
            .nth(1)
            .and_then(|rest| rest.split("### Steps seen").next())
            .expect("redone section");
        assert!(!redone.contains("| s1 |"), "{report}");
        assert!(
            redone.contains("| s2 | S1 (drained) | S2 | own 1: new |"),
            "{report}"
        );
        assert!(
            report.contains("- Steps advanced: s1 (merged)\n"),
            "{report}"
        );

        // A broken session with no timeline: the section cannot tell.
        let mut comments = Vec::new();
        let mut broken = blocks(K1, 1, &[("s1", &[("own 1", "new")])], &[]);
        broken.costs = "not a header\n".to_owned();
        post(&mut comments, K1, &broken);
        comments.retain(|comment| !comment.id.starts_with("timeline-"));
        post(
            &mut comments,
            K2,
            &blocks(K2, 2, &[("s1", &[("own 2", "session")])], &[]),
        );
        let report = render(&comments, &facts(true));
        assert!(
            report.contains(&format!(
                "- After {K1} (broken): cannot tell, its timeline is missing or unreadable (`timeline:{K1}`)."
            )),
            "{report}"
        );
        assert!(
            !report.contains("None: no step got a new owner"),
            "{report}"
        );
    }

    #[test]
    fn only_ignored_comments_are_not_nothing_to_audit() {
        let forged = compose_comments("timeline", K1, "### run\n");
        let report = render(&[comment("x", false, &forged[0])], &facts(true));
        assert!(report.contains("No readable session"), "{report}");
        assert!(!report.contains("Nothing to audit"), "{report}");
    }

    #[test]
    fn an_epic_with_no_sessions_has_nothing_to_audit() {
        let gathered = gather(&[comment("x", true, "hello")]);
        let sessions = parse_sessions(&gathered);
        assert_eq!(sessions.len(), 0);
        let epic = facts(true);
        let report = Audit {
            epic: &epic,
            sessions: &sessions,
            unattributed: &gathered.faults,
            ignored: &gathered.ignored_ids(),
            driver_context: 200_000,
        }
        .render();
        assert!(report.contains("Nothing to audit"), "{report}");
    }

    #[test]
    fn anomalies_normalize_numbers_and_case() {
        assert_eq!(
            normalize_anomaly("Checkpoint  write FAILED 12 times"),
            "checkpoint write failed # times"
        );
    }

    fn known() -> BTreeSet<String> {
        let gathered = gather(&three_sessions());
        let sessions = parse_sessions(&gathered);
        evidence(&facts(false), &sessions)
            .into_iter()
            .map(|item| item.id)
            .collect()
    }

    #[test]
    fn proposals_cite_known_session_comments() {
        let known = known();
        assert!(known.contains(&format!("anomalies:{K2}#A1")));
        assert!(known.contains("state"));
        let good = format!(
            "# Proposals\n\n## P1. Retry checkpoint writes\n\nProblem: writes fail.\nSources: `anomalies:{K1}#A1`, `anomalies:{K2}#A1`\nChange: `crates/larch-cli/src/implement_epic_commands/checkpoint.rs`\nEffect: fewer failures.\nScope: trend\n\n## P2. Explain the surprise\n\nProblem: once.\nSources: `anomalies:{K3}#A1`, `state`\nChange: `skills/implement-epic/references/session.md`\nEffect: clarity.\nScope: single session\n"
        );
        assert_eq!(proposals::check(&good, &known), Ok(2));
        assert_eq!(proposals::check(NO_PROPOSALS, &known), Ok(0));
        assert!(proposals::check("", &known).is_err());
    }

    #[test]
    fn a_change_names_a_path_of_the_skill_whole() {
        let known = known();
        let check = |change: &str| {
            let text = format!(
                "## P1. One\n\nProblem: x\nSources: `anomalies:{K1}#A1`\nChange: {change}\nEffect: y\nScope: single session\n"
            );
            proposals::check(&text, &known)
        };
        for change in [
            "docs/implement-epic.md:12",
            "`docs/implement-epic.md:12-20`.",
            "the contract (docs/implement-epic.md).",
            "\"docs/implement-epic.md#limits\", and its test",
            "crates/larch-cli/src/implement_epic_commands.rs",
            "crates/larch-cli/src/implement_epic_commands.rs::read",
            "docs/implement-epic.md:L12",
            "docs/implement-epic.md's table",
            "docs/implement-epic.md’s table",
            "`skills/implement-epic/`",
        ] {
            assert_eq!(check(change), Ok(1), "{change}");
        }
        for change in [
            "crates/larch-cli/src/implement_epic_commands_old.rs",
            "docs/implement-epic.md.bak",
            "`docs/implement-epic.md.bak:12`",
        ] {
            let faults = check(change).expect_err(change);
            assert!(faults[0].contains("names no path"), "{faults:?}");
        }
    }

    #[test]
    fn proposals_without_citations_or_with_a_wrong_scope_are_refused() {
        let known = known();
        let bad = format!(
            "## P1. No sources\n\nProblem: x\nSources: `state`\nChange: `skills/implement-epic/SKILL.md`\nEffect: y\nScope: trend\n\n## P3. Wrong scope\n\nProblem: x\nSources: `timeline:{K1}`, `timeline:20991231T000000Z`\nChange: README.md\nEffect: y\nScope: trend\n\n```text\n## P9. inside a fence is not a proposal\n```\n"
        );
        let faults = proposals::check(&bad, &known).expect_err("refused");
        let all = faults.join("\n");
        assert!(all.contains("P1 cites no session comment"), "{all}");
        assert!(all.contains("expected `## P2.`"), "{all}");
        assert!(
            all.contains("`timeline:20991231T000000Z`, which is not in the evidence"),
            "{all}"
        );
        assert!(
            all.contains("its scope is `single session`, not `trend`"),
            "{all}"
        );
        assert!(all.contains("P2's change names no path"), "{all}");
        assert!(!all.contains("P9"), "{all}");
    }
}
