#[cfg(test)]
mod driver_tests {
    use super::super::*;
    use crate::implement_epic::cost::{Amount, prices::PriceTable};
    use serde_json::json;

    const HAIKU: &str = "claude-haiku-5-5";

    fn table() -> Pricing {
        Pricing::Table(PriceTable::shipped().expect("shipped prices"))
    }

    fn at(time: &str) -> i64 {
        millis(time).expect("a time")
    }

    fn prompt(text: &str, time: &str) -> String {
        json!({"type": "user", "timestamp": time, "message": {"content": text}}).to_string()
    }

    fn request(id: &str, model: &str, time: Option<&str>) -> String {
        let mut entry = json!({
            "type": "assistant",
            "message": {
                "id": id,
                "model": model,
                "content": [],
                "usage": {"input_tokens": 1000, "output_tokens": 1000},
            },
        });
        if let Some(time) = time {
            entry["timestamp"] = json!(time);
        }
        entry.to_string()
    }

    fn ids(row: &Interval) -> (usize, String, String) {
        (
            row.row.requests,
            row.row.first_id.clone(),
            row.row.last_id.clone(),
        )
    }

    /// Acceptance 3: a prompt 300 ms after the launch, in the same second,
    /// is not the loop's beginning; the one before the launch is.
    #[test]
    fn the_loop_begins_at_the_last_prompt_at_or_before_its_launch() {
        let text = [
            prompt("earlier", "2026-01-01T00:00:01.000Z"),
            prompt("/implement-epic", "2026-01-01T00:00:05.100Z"),
            json!({"type": "user", "timestamp": "2026-01-01T00:00:05.150Z", "isMeta": true, "message": {"content": "a reminder"}}).to_string(),
            json!({"type": "user", "timestamp": "2026-01-01T00:00:05.180Z", "message": {"content": [{"type": "tool_result", "content": "ok"}]}}).to_string(),
            prompt("after the launch", "2026-01-01T00:00:05.500Z"),
        ]
        .join("\n");
        let launched = at("2026-01-01T00:00:05.200Z");
        assert_eq!(
            beginning(&text, launched),
            Some((1, at("2026-01-01T00:00:05.100Z")))
        );
        assert_eq!(
            beginning(&text, at("2026-01-01T00:00:05.100Z")).map(|(i, _)| i),
            Some(1)
        );
        assert_eq!(beginning(&text, at("2026-01-01T00:00:00Z")), None);
    }

    /// Acceptance 1: requests before the loop's beginning are never read,
    /// so an unpriced model there fails nothing; with no prompt before the
    /// launch, nothing is skipped.
    #[test]
    fn the_conversation_before_the_loop_is_never_priced() {
        let text = [
            prompt("hello", "2026-01-01T00:00:00Z"),
            request("old", "claude-mystery-1", Some("2026-01-01T00:00:01Z")),
            prompt("/implement-epic", "2026-01-01T00:00:02Z"),
            request("d1", HAIKU, Some("2026-01-01T00:00:03Z")),
        ]
        .join("\n");
        let launched = Some(at("2026-01-01T00:00:02.500Z"));
        let first = span(&[], "L", "S1", at("2026-01-01T00:10:00Z"));
        let row = interval(&text, launched, &first, &table()).expect("priced");
        assert_eq!(ids(&row), (1, "d1".to_owned(), "d1".to_owned()));
        assert_eq!(row.row.role, "loop");
        assert_eq!(row.row.item, "-");
        assert_eq!(row.row.starts, 1, "the opening prompt counts");
        assert_eq!(row.from, Some(at("2026-01-01T00:00:02Z")));
        let error = interval(&text, None, &first, &table()).expect_err("all read");
        assert!(error.contains("claude-mystery-1"), "{error}");
    }

    /// Acceptance 2: three sessions, each cut twice, count every request of
    /// the loop once.
    #[test]
    fn three_sessions_cut_twice_count_each_request_once() {
        let times = [
            "2026-01-01T00:01:00Z",
            "2026-01-01T00:02:00Z",
            "2026-01-01T00:03:00Z",
            "2026-01-01T00:04:00Z",
            "2026-01-01T00:05:00Z",
            "2026-01-01T00:06:00Z",
            "2026-01-01T00:07:00Z",
        ];
        let mut lines = vec![prompt("/implement-epic", "2026-01-01T00:00:00Z")];
        lines.extend(
            times
                .iter()
                .enumerate()
                .map(|(n, time)| request(&format!("d{n}"), HAIKU, Some(time))),
        );
        let text = lines.join("\n");
        let launched = Some(at("2026-01-01T00:00:01Z"));
        let checkpoints = [
            ("S1", "2026-01-01T00:01:30Z"),
            ("S1", "2026-01-01T00:02:00Z"),
            ("S2", "2026-01-01T00:03:30Z"),
            ("S2", "2026-01-01T00:05:00Z"),
            ("S3", "2026-01-01T00:05:30Z"),
            ("S3", "2026-01-01T00:07:00Z"),
        ];
        let mut cuts = Vec::new();
        let mut rows = std::collections::BTreeMap::new();
        for (n, (id, to)) in checkpoints.iter().enumerate() {
            let to = at(to);
            let read =
                interval(&text, launched, &span(&cuts, "L", id, to), &table()).expect("priced");
            record(
                &mut cuts,
                Cut {
                    session: u32::try_from(n / 2 + 1).expect("small"),
                    id: (*id).to_owned(),
                    loop_id: "L".to_owned(),
                    from: read.from,
                    to,
                    untimed: read.untimed.clone(),
                },
            );
            rows.insert(*id, read);
        }
        assert_eq!(ids(&rows["S1"]), (2, "d0".to_owned(), "d1".to_owned()));
        assert_eq!(ids(&rows["S2"]), (3, "d2".to_owned(), "d4".to_owned()));
        assert_eq!(ids(&rows["S3"]), (2, "d5".to_owned(), "d6".to_owned()));
        let total: Amount = rows.values().map(|read| read.row.cost).sum();
        let whole = interval(
            &text,
            launched,
            &span(&[], "L", "-", at(times[6])),
            &table(),
        )
        .expect("whole");
        assert_eq!(total, whole.row.cost);
        // The intervals touch and don't overlap.
        assert_eq!(cuts[0].from, Some(at("2026-01-01T00:00:00Z")));
        assert_eq!(cuts[1].from, Some(cuts[0].to));
        assert_eq!(cuts[2].from, Some(cuts[1].to));
    }

    /// A request with no time counts in the first interval that sees it,
    /// and in no later one.
    #[test]
    fn an_untimed_request_counts_once() {
        let text = [
            prompt("/implement-epic", "2026-01-01T00:00:00Z"),
            request("d1", HAIKU, Some("2026-01-01T00:01:00Z")),
            request("u1", HAIKU, None),
        ]
        .join("\n");
        let launched = Some(at("2026-01-01T00:00:01Z"));
        let first = interval(
            &text,
            launched,
            &span(&[], "L", "S1", at("2026-01-01T00:02:00Z")),
            &table(),
        )
        .expect("first");
        assert_eq!(first.untimed, ["u1"]);
        assert_eq!(first.row.requests, 2);
        let cuts = [Cut {
            session: 1,
            id: "S1".to_owned(),
            loop_id: "L".to_owned(),
            from: first.from,
            to: at("2026-01-01T00:02:00Z"),
            untimed: first.untimed,
        }];
        let second = interval(
            &text,
            launched,
            &span(&cuts, "L", "S2", at("2026-01-01T00:03:00Z")),
            &table(),
        )
        .expect("second");
        assert_eq!(second.row.requests, 0);
        assert_eq!(second.untimed, Vec::<String>::new());
        // The session's own line does not hide its own requests.
        let again = interval(
            &text,
            launched,
            &span(&cuts, "L", "S1", at("2026-01-01T00:03:00Z")),
            &table(),
        )
        .expect("again");
        assert_eq!(again.row.requests, 2);
    }

    /// A recorded cut priced again after a later session's cut counts what
    /// it counted: its own interval, and only the untimed requests it
    /// recorded, not those a later session counted.
    #[test]
    fn a_recorded_cut_prices_again_as_it_counted() {
        let lines = [
            prompt("/implement-epic", "2026-01-01T00:00:00Z"),
            request("d1", HAIKU, Some("2026-01-01T00:01:00Z")),
            request("u1", HAIKU, None),
            request("d5", HAIKU, Some("2026-01-01T00:05:00Z")),
            request("u2", HAIKU, None),
        ];
        let launched = Some(at("2026-01-01T00:00:01Z"));
        let first = interval(
            &lines[..3].join("\n"),
            launched,
            &span(&[], "L", "S1", at("2026-01-01T00:02:00Z")),
            &table(),
        )
        .expect("first");
        let cut = |session, id: &str, from, to, untimed| Cut {
            session,
            id: id.to_owned(),
            loop_id: "L".to_owned(),
            from,
            to: at(to),
            untimed,
        };
        let own = cut(1, "S1", first.from, "2026-01-01T00:02:00Z", first.untimed);
        let text = lines.join("\n");
        let second = interval(
            &text,
            launched,
            &span(
                std::slice::from_ref(&own),
                "L",
                "S2",
                at("2026-01-01T00:06:00Z"),
            ),
            &table(),
        )
        .expect("second");
        assert_eq!(second.untimed, ["u2"]);
        let cuts = [
            own.clone(),
            cut(2, "S2", second.from, "2026-01-01T00:06:00Z", second.untimed),
        ];
        let again =
            interval(&text, launched, &recorded_span(&cuts, &own), &table()).expect("again");
        assert_eq!(ids(&again), (2, "d1".to_owned(), "u1".to_owned()));
        assert_eq!(again.from, own.from);
        assert_eq!(again.untimed, ["u1"]);
    }

    /// Acceptance 7: a second loop in the same transcript begins at its own
    /// first launch's prompt, and another loop's cuts are not its own.
    #[test]
    fn a_second_loop_begins_at_its_own_prompt() {
        let text = [
            prompt("/implement-epic a#1", "2026-01-01T00:00:00Z"),
            request("a1", HAIKU, Some("2026-01-01T00:01:00Z")),
            prompt("/implement-epic b#2", "2026-01-01T01:00:00Z"),
            request("b1", HAIKU, Some("2026-01-01T01:01:00Z")),
        ]
        .join("\n");
        let cuts = [Cut {
            session: 1,
            id: "A1".to_owned(),
            loop_id: "A".to_owned(),
            from: Some(at("2026-01-01T00:00:00Z")),
            to: at("2026-01-01T00:30:00Z"),
            untimed: Vec::new(),
        }];
        let second = interval(
            &text,
            Some(at("2026-01-01T01:00:00.400Z")),
            &span(&cuts, "B", "B1", at("2026-01-01T01:30:00Z")),
            &table(),
        )
        .expect("second loop");
        assert_eq!(ids(&second), (1, "b1".to_owned(), "b1".to_owned()));
        assert_eq!(second.from, Some(at("2026-01-01T01:00:00Z")));
    }

    /// #9463: with no prompt between two loops' launches, the later loop
    /// begins at the earlier one's last cut, and counts none of the untimed
    /// requests it recorded; with a prompt after that cut, at the prompt.
    #[test]
    fn a_later_loop_begins_past_what_an_earlier_one_counted() {
        let mut lines = vec![
            prompt("/implement-epic a#1", "2026-01-01T00:00:00Z"),
            request("a1", HAIKU, Some("2026-01-01T00:01:00Z")),
            request("u1", HAIKU, None),
            request("b1", HAIKU, Some("2026-01-01T01:01:00Z")),
            request("u2", HAIKU, None),
        ];
        let earlier = [Cut {
            session: 1,
            id: "A1".to_owned(),
            loop_id: "A".to_owned(),
            from: Some(at("2026-01-01T00:00:00Z")),
            to: at("2026-01-01T00:30:00Z"),
            untimed: vec!["u1".to_owned()],
        }];
        let launched = Some(at("2026-01-01T01:00:00.400Z"));
        let to = at("2026-01-01T01:30:00Z");
        let price = |lines: &[String]| {
            interval(
                &lines.join("\n"),
                launched,
                &span(&[], "B", "B1", to).past(&earlier),
                &table(),
            )
            .expect("priced")
        };
        let chained = price(&lines);
        assert_eq!(ids(&chained), (2, "b1".to_owned(), "u2".to_owned()));
        assert_eq!(chained.from, Some(earlier[0].to));
        assert_eq!(chained.untimed, ["u2"]);

        lines.insert(3, prompt("/implement-epic b#2", "2026-01-01T01:00:00Z"));
        let prompted = price(&lines);
        assert_eq!(ids(&prompted), (2, "b1".to_owned(), "u2".to_owned()));
        assert_eq!(prompted.from, Some(at("2026-01-01T01:00:00Z")));

        // An interval the earlier loop counted whole is empty, not reversed.
        let inside = span(&[], "B", "B1", at("2026-01-01T00:10:00Z")).past(&earlier);
        assert_eq!(inside.after, Some(inside.to));
    }

    /// Protocol 2's agent pricing reads only the main transcript's Agent
    /// calls; protocol 1 still prices it whole.
    #[test]
    fn protocol_two_agent_pricing_reads_the_loop_files_agent_calls_alone() {
        let call = json!({
            "type": "assistant",
            "message": {"content": [{"type": "tool_use", "name": "Agent", "id": "t1"}]}
        })
        .to_string();
        let files = [
            AgentFile {
                id: LOOP_AGENT.to_owned(),
                description: DESCRIPTION.to_owned(),
                tool_use: None,
                transcript: [
                    request("old", "claude-mystery-1", Some("2026-01-01T00:00:01Z")),
                    call,
                ]
                .join("\n"),
                ..AgentFile::default()
            },
            AgentFile {
                id: "agent-s1".to_owned(),
                description: "session 1".to_owned(),
                tool_use: Some("t1".to_owned()),
                transcript: request("m1", HAIKU, Some("2026-01-01T00:01:00Z")),
                ..AgentFile::default()
            },
        ];
        let rows = super::super::super::price_agents(&files, &table()).expect("priced");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].parent.as_deref(), Some(LOOP_AGENT));
        assert!(super::super::super::price_agents(&files, &Pricing::Compiled).is_err());
    }

    #[test]
    fn cuts_and_interval_lines_round_trip() {
        let cuts = vec![
            Cut {
                session: 1,
                id: "20260101T000000Z-00aa".to_owned(),
                loop_id: "20260101T000000Z-00aa".to_owned(),
                from: None,
                to: at("2026-01-01T00:02:00.123Z"),
                untimed: vec!["a,b c".to_owned(), "-".to_owned()],
            },
            Cut {
                session: 2,
                id: "20260101T000500Z-00bb".to_owned(),
                loop_id: "20260101T000000Z-00aa".to_owned(),
                from: Some(at("2026-01-01T00:02:00.123Z")),
                to: at("2026-01-01T00:09:00Z"),
                untimed: Vec::new(),
            },
        ];
        let text = render_cuts(&cuts);
        assert!(text.starts_with(&format!("{DRIVER_HEADER}\n")));
        assert!(
            text.contains("\t-\t2026-01-01T00:02:00.123Z\ta%2Cb%20c,%2D\n"),
            "{text}"
        );
        assert_eq!(parse_cuts(&text), Ok(cuts.clone()));
        assert_eq!(parse_cuts(""), Ok(Vec::new()));
        assert!(parse_cuts("session\n").is_err());
        assert!(parse_cuts(&format!("{DRIVER_HEADER}\n1\tx\n")).is_err());
        let mut recorded = cuts.clone();
        let mut later = cuts[1].clone();
        later.to = at("2026-01-01T00:10:00Z");
        record(&mut recorded, later.clone());
        assert_eq!(recorded, [cuts[0].clone(), later]);

        let line = interval_line(
            "L1",
            Some(at("2026-01-01T00:00:00Z")),
            at("2026-01-01T00:02:00.5Z"),
        );
        assert_eq!(
            line,
            "driver-interval L1 2026-01-01T00:00:00.000Z 2026-01-01T00:02:00.500Z"
        );
        assert_eq!(
            parse_interval_line(&line),
            Some(IntervalLine {
                loop_id: "L1".to_owned(),
                from: Some("2026-01-01T00:00:00.000Z".to_owned()),
                to: "2026-01-01T00:02:00.500Z".to_owned(),
            })
        );
        assert_eq!(
            parse_interval_line("driver-interval L1 - 2026-01-01T00:00:00.000Z")
                .map(|line| line.from),
            Some(None)
        );
        assert_eq!(parse_interval_line("driver-interval L1 - x"), None);
    }

    /// #9526: a gap is the interval's when its time, or the times around it,
    /// may fall inside.
    #[test]
    fn a_gap_is_named_by_the_intervals_it_may_fall_in() {
        let text = [
            request("d1", HAIKU, Some("2026-01-01T00:01:00Z"))
                .replace("\"output_tokens\":1000", "\"output_tokens\":\"x\""),
            request("d2", HAIKU, Some("2026-01-01T00:02:00Z")),
            "{\"type\":".to_owned(),
            request("d3", HAIKU, Some("2026-01-01T00:04:00Z")),
            request("d4", HAIKU, Some("2026-01-01T00:06:00Z")),
        ]
        .join("\n");
        let gaps = |after: Option<&str>, to: &str| {
            let span = Span {
                after: after.map(at),
                to: at(to),
                ..Span::default()
            };
            let row = interval(&text, None, &span, &table()).expect("priced").row;
            assert_eq!(row.cost.is_known(), row.gaps.is_empty());
            row.gaps
        };
        let count = "request d1's `output_tokens` is unread";
        let line = "1 lines of its transcript are malformed";
        assert_eq!(gaps(None, "2026-01-01T00:01:30Z"), [count]);
        let one = Some("2026-01-01T00:01:30Z");
        assert_eq!(gaps(one, "2026-01-01T00:05:00Z"), [line]);
        // The line lies between 00:02 and 00:04: either side may hold it.
        assert_eq!(gaps(one, "2026-01-01T00:03:00Z"), [line]);
        let three = Some("2026-01-01T00:03:00Z");
        assert_eq!(gaps(three, "2026-01-01T00:05:00Z"), [line]);
        let five = Some("2026-01-01T00:05:00Z");
        assert_eq!(gaps(five, "2026-01-01T00:07:00Z"), Vec::<String>::new());
    }
}
