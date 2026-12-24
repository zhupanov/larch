//! The records' readers, fed by the writers `/implement-epic` uses,
//! so a reader that drifts from its writer fails here.

#[cfg(test)]
mod records_tests {
    use super::super::*;
    use crate::implement_epic::blocks::{compose_comments, compose_publication};
    use crate::implement_epic::cost::{
        AGENTS_HEADER, AgentRow, CheckpointLine, Skills, StepFigures, context_line,
        recorded_late_line, render_agents, render_checkpoints, render_drains, render_rows,
        render_session, transcript_line,
    };
    use crate::implement_epic::found::anomaly_entry;
    use crate::implement_epic::waiting::log_line;
    use std::fmt::Write as _;

    const K1: &str = "20261201T080000Z";
    const K2: &str = "20261201T100000Z";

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
            cost: (cents * 10_000_000_000).into(),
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

    /// A line cut between two parts joins to the line it was, and is read as
    /// one entry.
    #[test]
    fn a_line_cut_between_parts_joins_exactly() {
        let ticks = "`".repeat(50);
        let mut near = format!("A1. {ticks}");
        near.push_str(&"x".repeat(64_759 - near.len()));
        for text in [
            format!("{near}\n"),
            format!("A1. {}\n", "y".repeat(200_000)),
            format!("A1. {ticks}{}\nWhere: here\n", "é".repeat(50_000)),
        ] {
            let comments: Vec<Comment> =
                compose_publication("anomalies", K1, &"0".repeat(32), &text)
                    .iter()
                    .enumerate()
                    .map(|(index, body)| comment(&format!("c{index}"), true, body))
                    .collect();
            assert!(comments.len() > 1, "the line must be cut");
            let gathered = gather(&comments);
            assert!(gathered.faults.is_empty(), "{:?}", gathered.faults);
            let joined = &gathered.sessions[K1]["anomalies"].text;
            assert!(*joined == text, "{} of {}", joined.len(), text.len());
            let (entries, bad) = parse_anomalies(joined);
            assert_eq!((entries.len(), bad.len()), (1, 0));
        }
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
        let ignored: Vec<&str> = gathered
            .ignored
            .iter()
            .map(|ignored| ignored.comment.as_str())
            .collect();
        assert_eq!(ignored, ["forged", "forged-session"]);
        assert!(!gathered.sessions.contains_key(K2));
        assert!(!gathered.sessions[K1].contains_key("anomalies"));
    }

    #[test]
    fn a_block_that_cannot_be_joined_is_a_fault() {
        let long: String = (0..2_000).fold(String::new(), |mut text, n| {
            let _ = writeln!(text, "- 2026-12-01T08:00:00Z note: {n} {}", "y".repeat(40));
            text
        });
        let parts = compose_comments("timeline", K1, &format!("### run\n{long}"));
        let open = format!("<!-- implement-epic:anomalies:{K2} -->\n```text\nA1. never closed\n");
        let gathered = gather(&[comment("c2", true, &parts[1]), comment("open", true, &open)]);
        for (key, block, why) in [
            (K1, "timeline", "part 1 is missing"),
            (K2, "anomalies", "no closed fenced block"),
        ] {
            assert!(gathered.sessions[key].is_empty(), "{key}");
            assert!(
                gathered.faults.iter().any(|fault| {
                    fault.session == key
                        && fault.block == block
                        && fault.unreadable
                        && fault.why.contains(why)
                }),
                "{:?}",
                gathered.faults
            );
        }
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
        assert_eq!(costs.rows[1].cost, Amount::Known(30_000));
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
        assert_eq!(
            (old.rows[1].cost, new.rows[1].cost),
            (Amount::Known(30_000), Amount::Known(30_000))
        );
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
                true,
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
    fn the_session_tables_read_by_name() {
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
    }

    /// #9183 acceptance 8: a protocol-2 costs comment with the panel's
    /// `cli:` rows reads without fault, and each call keeps its own key.
    #[test]
    fn panel_cli_rows_read_without_fault() {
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
    }
}
