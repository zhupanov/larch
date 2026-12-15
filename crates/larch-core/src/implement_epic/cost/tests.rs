#[cfg(test)]
mod cost_tests {
    use super::super::*;
    use serde_json::json;

    fn assistant(id: &str, model: &str, time: &str, usage: &Value) -> String {
        json!({
            "type": "assistant",
            "timestamp": time,
            "requestId": format!("req-{id}"),
            "message": {"id": id, "model": model, "usage": usage, "content": []}
        })
        .to_string()
    }

    fn usage(input: u64, read: u64, w5: u64, w1: u64, output: u64) -> Value {
        json!({
            "input_tokens": input,
            "cache_read_input_tokens": read,
            "cache_creation_input_tokens": w5 + w1,
            "cache_creation": {"ephemeral_5m_input_tokens": w5, "ephemeral_1h_input_tokens": w1},
            "output_tokens": output,
            "service_tier": "standard"
        })
    }

    fn agent_call(tool_use: &str) -> String {
        json!({
            "type": "assistant",
            "message": {"content": [{"type": "tool_use", "name": "Agent", "id": tool_use}]}
        })
        .to_string()
    }

    fn prompt(text: &str, first: bool) -> String {
        let parent = if first { Value::Null } else { json!("p") };
        json!({"type": "user", "parentUuid": parent, "message": {"content": text}}).to_string()
    }

    #[test]
    fn requests_count_once_and_price_by_tier() {
        let one = usage(1_000_000, 0, 0, 0, 0);
        let text = [
            prompt("go", true),
            assistant("m1", "claude-opus-5-5", "t1", &one),
            assistant("m1", "claude-opus-5-5", "t1", &one),
            "not json".to_owned(),
            assistant(
                "m2",
                "claude-opus-5-5[1m]",
                "t2",
                &usage(0, 1_000_000, 1_000_000, 1_000_000, 1_000_000),
            ),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": "a background event"}}).to_string(),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "origin": {"kind": "peer"}, "prompt": "a hand-back"}}).to_string(),
        ]
        .join("\n");
        let transcript = parse_transcript(&text).expect("parse");
        assert_eq!(transcript.requests.len(), 2, "one request per message id");
        assert_eq!(transcript.notices, 1);
        assert_eq!(transcript.starts, 1);
        let total: u128 = transcript
            .requests
            .iter()
            .map(|r| r.cost().expect("priced"))
            .sum();
        assert_eq!(cents(total), 400 + 20 + 500 + 800 + 2_000);
    }

    #[test]
    fn unpriced_models_and_odd_tiers_fail() {
        let request = Request {
            model: "gpt-9".to_owned(),
            ..Request::default()
        };
        assert!(request.cost().is_err());
        let mut priority = usage(1, 0, 0, 0, 1);
        priority["service_tier"] = json!("priority");
        assert!(parse_transcript(&assistant("m", "claude-opus-5-5", "t", &priority)).is_err());
        let mut fast = usage(1, 0, 0, 0, 1);
        fast["speed"] = json!("fast");
        assert!(parse_transcript(&assistant("m", "claude-opus-5-5", "t", &fast)).is_err());
        let legacy = json!({"input_tokens": 0, "cache_creation_input_tokens": 1_000_000, "output_tokens": 0});
        let transcript =
            parse_transcript(&assistant("m", "claude-sonnet-5-5", "t", &legacy)).expect("legacy");
        assert_eq!(transcript.requests[0].write_5m, 1_000_000);
    }

    #[test]
    fn haiku_one_hour_writes_carry_the_long_context_surcharge() {
        let small = Request {
            model: "claude-haiku-5-5".to_owned(),
            write_1h: 1_000_000,
            ..Request::default()
        };
        assert_eq!(
            cents(small.cost().expect("priced")),
            100,
            "over 100k context: x5"
        );
        let tiny = Request {
            model: "claude-haiku-5-5".to_owned(),
            write_1h: 50_000,
            ..Request::default()
        };
        assert_eq!(tiny.cost().expect("priced"), 50_000 * 200_000);
    }

    #[test]
    fn descriptions_classify_into_items_and_roles() {
        assert_eq!(classify("7b own 2"), ("7b".to_owned(), "own".to_owned()));
        assert_eq!(classify("7b fix 3"), ("7b".to_owned(), "fix".to_owned()));
        assert_eq!(
            classify("7b review"),
            ("7b".to_owned(), "review".to_owned())
        );
        assert_eq!(
            classify("session 4"),
            ("4".to_owned(), "session".to_owned())
        );
        assert_eq!(
            classify("7b review now"),
            ("-".to_owned(), "other".to_owned())
        );
        assert_eq!(
            classify("explore the repo"),
            ("-".to_owned(), "other".to_owned())
        );
    }

    fn file(id: &str, description: &str, tool_use: Option<&str>, lines: &[String]) -> AgentFile {
        AgentFile {
            id: id.to_owned(),
            description: description.to_owned(),
            tool_use: tool_use.map(str::to_owned),
            transcript: lines.join("\n"),
        }
    }

    fn tree() -> Vec<AgentFile> {
        let dollars = |n: u64| usage(n * 250_000, 0, 0, 0, 0);
        vec![
            file(
                "old",
                "session 1",
                None,
                &[assistant(
                    "o",
                    "claude-opus-5-5",
                    "2026-01-01T00:00:00Z",
                    &dollars(1),
                )],
            ),
            file(
                "s",
                "session 2",
                None,
                &[
                    assistant("s1", "claude-opus-5-5", "2026-01-02T00:00:00Z", &dollars(2)),
                    agent_call("tu-own"),
                    agent_call("tu-skill"),
                ],
            ),
            file(
                "own",
                "a own",
                Some("tu-own"),
                &[
                    assistant(
                        "w1",
                        "claude-opus-5-5",
                        "2026-01-02T00:01:00Z",
                        &dollars(10),
                    ),
                    agent_call("tu-rev"),
                ],
            ),
            file(
                "rev",
                "a review",
                Some("tu-rev"),
                &[assistant(
                    "r1",
                    "claude-fable-5-2",
                    "2026-01-02T00:02:00Z",
                    &dollars(5),
                )],
            ),
            file(
                "skill",
                "k skill",
                Some("tu-skill"),
                &[
                    assistant(
                        "k1",
                        "claude-opus-5-5",
                        "2026-01-02T00:03:00Z",
                        &dollars(30),
                    ),
                    agent_call("tu-sub"),
                ],
            ),
            file(
                "sub",
                "release lane 1",
                Some("tu-sub"),
                &[assistant(
                    "x1",
                    "claude-opus-5-5",
                    "2026-01-02T00:04:00Z",
                    &dollars(6),
                )],
            ),
        ]
    }

    #[test]
    fn agents_charge_to_their_steps_and_sessions() {
        let rows = price_agents(&tree(), &Pricing::Compiled).expect("rows");
        let sub = rows.iter().find(|row| row.id == "sub").expect("sub");
        assert_eq!((sub.item.as_str(), sub.role.as_str()), ("k", "skill/sub"));
        let session = session_rows(&rows, 2);
        assert_eq!(session.len(), 5, "session 1's agent is not session 2's");
        assert_eq!(session_rows(&rows, 9).len(), 0);
        let trip = tripwire(
            &session,
            &TripInputs {
                started: vec!["a".to_owned()],
                finished: vec!["a".to_owned()],
                skill_targets: 2,
                excluded: Vec::new(),
            },
            2_000,
            3,
        );
        assert_eq!(
            trip.lines,
            [
                "spend 58.00",
                "finished 1 -",
                "started 1 7.33",
                "skills 2 12.00",
                "tripwire 20.00 ok",
            ]
        );
        assert!(!trip.tripped);
        let tight = tripwire(
            &session,
            &TripInputs {
                skill_targets: 1,
                ..TripInputs::default()
            },
            1_000,
            1,
        );
        assert!(tight.tripped);
        assert_eq!(tight.lines[4], "tripwire 10.00 tripped started 22.00");
        let finished = tripwire(
            &session,
            &TripInputs {
                started: vec!["a".to_owned()],
                finished: vec!["a".to_owned()],
                skill_targets: 100,
                excluded: Vec::new(),
            },
            1_000,
            1,
        );
        assert_eq!(finished.lines[4], "tripwire 10.00 tripped finished 20.00");
        assert_eq!(
            parse_trip_line(&finished.lines[4]),
            Some(TripLine::Tripped {
                which: "finished".to_owned(),
                figure: "20.00".to_owned()
            })
        );
        assert_eq!(parse_trip_line("tripwire 20.00 ok"), Some(TripLine::Ok));
        assert_eq!(parse_trip_line("tripwire 20.00 maybe"), None);
    }

    #[test]
    fn context_lines_round_trip() {
        assert_eq!(context_line("210000", true), "context 210000 over");
        assert_eq!(
            parse_context_line("context 210000 over"),
            Some((210_000, true))
        );
        assert_eq!(parse_context_line("context 5 ok"), Some((5, false)));
        assert_eq!(parse_context_line("context x ok"), None);
        assert_eq!(parse_context_line("context 5 maybe"), None);
        assert_eq!(parse_context_line("driver 5 ok"), None);
    }

    #[test]
    fn context_is_measured_by_description() {
        let rows = price_agents(&tree(), &Pricing::Compiled).expect("rows");
        assert_eq!(
            measure(&rows, "a own", 2_000_000).as_deref(),
            Some("hand-back 2500000 1")
        );
        assert_eq!(
            measure(&rows, "a review", 10_000_000).as_deref(),
            Some("go-on 1250000 1")
        );
        assert_eq!(measure(&rows, "nobody", 1), None);
        let rendered = render_rows("2026-01-02", 2, &session_rows(&rows, 2), rows.first());
        assert!(
            rendered
                .lines()
                .nth(1)
                .expect("driver")
                .starts_with("2026-01-02\t1\tsession")
        );
        assert!(rendered.contains("loop driver"));
        assert!(
            rendered
                .lines()
                .nth(2)
                .expect("row")
                .starts_with("2026-01-02.2\t2\tsession")
        );
    }

    #[test]
    fn rewrites_count_cache_rebuilds() {
        let text = [
            assistant("a", "claude-opus-5-5", "t", &usage(10, 0, 100_000, 0, 1)),
            assistant(
                "b",
                "claude-opus-5-5",
                "t",
                &usage(10, 100_000, 5_000, 0, 1),
            ),
            assistant(
                "c",
                "claude-opus-5-5",
                "t",
                &usage(10, 10_000, 95_000, 0, 1),
            ),
        ]
        .join("\n");
        let rows = price_agents(
            &[file("x", "a implement", None, &[text])],
            &Pricing::Compiled,
        )
        .expect("rows");
        assert_eq!(rows[0].rewrites, 1);
        assert_eq!(rows[0].requests, 3);
        assert_eq!(rows[0].peak, 105_010);
    }
}
