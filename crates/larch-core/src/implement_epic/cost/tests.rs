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
        let current = parse_transcript(&text.replace("claude-opus-5-5", "claude-opus-5-6"))
            .expect("parse")
            .requests
            .iter()
            .map(|r| r.cost().expect("priced"))
            .sum::<u128>();
        assert_eq!(cents(current), cents(total), "Opus 5.6 costs what 5.5 does");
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

    #[test]
    fn protocol_two_charges_a_work_agent_to_its_work() {
        for (description, item, role) in [
            ("q6 review", "@q6", "review"),
            ("q6 rewrite 2", "@q6", "rewrite"),
            ("q6 own", "q6", "own"),
            ("7b own 2", "7b", "own"),
            ("session 4", "4", "session"),
        ] {
            assert_eq!(
                classify_v2(description, &[]),
                (item.to_owned(), role.to_owned()),
                "{description}"
            );
        }
        // A step named `q6` keeps its reviewer `q6 review[ n]`; a work role
        // no step's agent takes is still the work's.
        let steps = ["q6".to_owned()];
        for (description, item, role) in [
            ("q6 review", "q6", "review"),
            ("q6 review 2", "q6", "review"),
            ("q6 rewrite", "@q6", "rewrite"),
            ("q7 review", "@q7", "review"),
        ] {
            assert_eq!(
                classify_v2(description, &steps),
                (item.to_owned(), role.to_owned()),
                "{description}"
            );
        }
        // Protocol 1 is unchanged: `q6 review` is a step's reviewer.
        assert_eq!(
            classify("q6 review"),
            ("q6".to_owned(), "review".to_owned())
        );
    }

    fn file(id: &str, description: &str, tool_use: Option<&str>, lines: &[String]) -> AgentFile {
        AgentFile {
            id: id.to_owned(),
            description: description.to_owned(),
            tool_use: tool_use.map(str::to_owned),
            transcript: lines.join("\n"),
            ..AgentFile::default()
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
                ..TripInputs::default()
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
                ..TripInputs::default()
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

/// Protocol 2's agent rows (#9151): requests counted once, the 1-hour split,
/// context bands, rewrites, ids, starts, notices, and 4-place dollars.
#[cfg(test)]
mod agent_rows_tests {
    use super::super::*;
    use serde_json::json;

    fn v2(text: &str) -> Transcript {
        parse_transcript_as(text, 2).expect("parse")
    }

    fn table() -> Pricing {
        Pricing::Table(PriceTable::shipped().expect("shipped prices"))
    }

    fn line(ids: &Value, model: &str, usage: &Value) -> String {
        let mut entry = json!({
            "type": "assistant",
            "timestamp": "2026-01-02T03:04:05.678Z",
            "message": {"model": model, "usage": usage, "content": []}
        });
        for (key, at) in [("id", "/message"), ("requestId", ""), ("uuid", "")] {
            if let Some(value) = ids.get(key) {
                let target = entry.pointer_mut(at).expect("target");
                target[key] = value.clone();
            }
        }
        entry.to_string()
    }

    fn context(tokens: u64) -> Value {
        json!({"input_tokens": tokens, "output_tokens": 1})
    }

    #[test]
    fn a_request_counts_once_by_its_id() {
        let usage = context(10);
        let repeated = line(&json!({"id": "m1"}), "claude-opus-5-5", &usage);
        let text = [repeated.clone(), repeated.clone(), repeated].join("\n");
        assert_eq!(v2(&text).requests.len(), 1, "one message id");
        for ids in [json!({"requestId": "r1"}), json!({"uuid": "u1"})] {
            let one = line(&ids, "claude-opus-5-5", &usage);
            let text = [one.clone(), one, "{\"type\": \"assist".to_owned()].join("\n");
            let read = v2(&text);
            assert_eq!(read.requests.len(), 1, "{ids}");
        }
        // Protocol 1 never falls back to the uuid.
        let uuid_only = line(&json!({"uuid": "u1"}), "claude-opus-5-5", &usage);
        assert_eq!(
            parse_transcript(&uuid_only).expect("parse").requests.len(),
            0
        );
    }

    #[test]
    fn a_synthetic_line_is_no_request() {
        let text = line(&json!({"id": "s"}), "<synthetic>", &context(0));
        assert_eq!(v2(&text).requests.len(), 0);
        let rows = price_agents(
            &[AgentFile {
                id: "agent-x".to_owned(),
                description: "a own".to_owned(),
                tool_use: None,
                transcript: text,
                ..AgentFile::default()
            }],
            &table(),
        )
        .expect("a synthetic line is never unpriced");
        assert_eq!(rows[0].requests, 0);
    }

    #[test]
    fn protocol_one_skips_a_synthetic_line_and_still_fails_an_unknown_model() {
        let placeholder = line(
            &json!({"id": "s"}),
            "<synthetic>",
            &json!({"input_tokens": 0, "output_tokens": 0}),
        );
        let read = parse_transcript(&placeholder).expect("parse");
        assert_eq!(read.requests.len(), 0, "a synthetic line is no request");
        let rows = price_agents(
            &[AgentFile {
                id: "agent-x".to_owned(),
                description: "a own".to_owned(),
                tool_use: None,
                transcript: placeholder,
                ..AgentFile::default()
            }],
            &Pricing::Compiled,
        )
        .expect("a synthetic line is never unpriced");
        assert_eq!(rows[0].requests, 0);
        // A real model with no price still stops the session as unpriced.
        let unknown = line(&json!({"id": "u"}), "claude-unknown-9", &context(1));
        let error = price_agents(
            &[AgentFile {
                id: "agent-y".to_owned(),
                description: "a own".to_owned(),
                tool_use: None,
                transcript: unknown,
                ..AgentFile::default()
            }],
            &Pricing::Compiled,
        )
        .expect_err("an unknown model is unpriced");
        assert!(
            error.contains("unpriced model `claude-unknown-9`"),
            "{error}"
        );
    }

    #[test]
    fn the_one_hour_write_is_what_the_five_minute_write_leaves() {
        let split = json!({
            "input_tokens": 0,
            "cache_creation_input_tokens": 30_000,
            "cache_creation": {"ephemeral_5m_input_tokens": 10_000, "ephemeral_1h_input_tokens": 0}
        });
        let request = &v2(&line(&json!({"id": "m"}), "claude-opus-5-5", &split)).requests[0];
        assert_eq!((request.write_5m, request.write_1h), (10_000, 20_000));
        let flat = json!({"cache_creation_input_tokens": 30_000});
        let request = &v2(&line(&json!({"id": "m"}), "claude-opus-5-5", &flat)).requests[0];
        assert_eq!((request.write_5m, request.write_1h), (30_000, 0));
        assert_eq!(request.context(), 30_000);
    }

    fn agent(lines: &[String]) -> AgentRow {
        let file = AgentFile {
            id: "agent-a1".to_owned(),
            description: "s1 own".to_owned(),
            tool_use: None,
            transcript: lines.join("\n"),
            ..AgentFile::default()
        };
        price_agents(&[file], &table()).expect("rows").remove(0)
    }

    #[test]
    fn requests_fall_in_context_bands() {
        let sizes = [
            149_999, 150_000, 199_999, 200_000, 200_001, 249_999, 250_000,
        ];
        let lines: Vec<String> = sizes
            .iter()
            .enumerate()
            .map(|(n, tokens)| {
                line(
                    &json!({"id": format!("m{n}")}),
                    "claude-opus-5-5",
                    &context(*tokens),
                )
            })
            .collect();
        let row = agent(&lines);
        assert_eq!(row.bands, [1, 2, 3, 1]);
        assert_eq!(row.over, 3, "200,001, 249,999 and 250,000");
        assert_eq!(row.opening, Some(149_999));
        assert_eq!(row.models.iter().collect::<Vec<_>>(), ["claude-opus-5-5"]);
    }

    fn rewrite_pair(written: u64) -> AgentRow {
        let first = line(&json!({"id": "a"}), "claude-opus-5-5", &context(100_000));
        let second = line(
            &json!({"id": "b"}),
            "claude-opus-5-5",
            &json!({"input_tokens": 0, "cache_read_input_tokens": 40_000, "cache_creation_input_tokens": written}),
        );
        agent(&[first, second])
    }

    #[test]
    fn a_rewrite_records_when_and_how_much() {
        let row = rewrite_pair(25_000);
        assert_eq!((row.rewrites, row.rewritten), (1, 25_000));
        let rendered = render_agents("K", 1, &[row], None);
        let cells = cells_of(&rendered);
        assert_eq!(cells["written_at"], "2026-01-02T03:04:05Z/25000");
        assert_eq!(cells["first"], "2026-01-02T03:04:05Z");
        assert_eq!(cells["rewritten"], "25000");
        let row = rewrite_pair(19_999);
        assert_eq!((row.rewrites, row.rewritten), (0, 0));
        assert_eq!(
            cells_of(&render_agents("K", 1, &[row], None))["written_at"],
            "-"
        );
    }

    #[test]
    fn first_is_the_first_requests_time_even_when_it_has_none() {
        let mut untimed: Value =
            serde_json::from_str(&line(&json!({"id": "a"}), "claude-opus-5-5", &context(1)))
                .expect("json");
        untimed.as_object_mut().expect("object").remove("timestamp");
        let timed = line(&json!({"id": "b"}), "claude-opus-5-5", &context(2));
        let row = agent(&[untimed.to_string(), timed]);
        let cells = cells_of(&render_agents("K", 1, &[row], None));
        assert_eq!(cells["first"], "-");
        assert_eq!(cells["last"], "2026-01-02T03:04:05Z");
    }

    /// The first row of a rendered agents table by column name.
    fn cells_of(rendered: &str) -> BTreeMap<String, String> {
        let mut lines = rendered.lines();
        assert_eq!(lines.next(), Some("table agents"));
        assert_eq!(lines.next(), Some(AGENTS_HEADER));
        let row = lines.next().expect("a row");
        AGENTS_HEADER
            .split('\t')
            .zip(row.split('\t'))
            .map(|(name, cell)| (name.to_owned(), cell.to_owned()))
            .collect()
    }

    #[test]
    fn ids_are_percent_encoded() {
        assert_eq!(encode_id("msg_01!x"), "msg_01%21x");
        assert_eq!(encode_id("-"), "%2D");
        assert_eq!(encode_id("a-b.c_d~e"), "a-b.c_d~e");
        assert_eq!(encode_id("é"), "%C3%A9");
        let row = agent(&[line(
            &json!({"id": "msg_01!x"}),
            "claude-opus-5-5",
            &context(1),
        )]);
        let cells = cells_of(&render_agents("K", 1, &[row], None));
        assert_eq!(
            (cells["first_id"].as_str(), cells["last_id"].as_str()),
            ("msg_01%21x", "msg_01%21x")
        );
        assert_eq!(cells["agent"], "a1", "the id of agent-a1.jsonl");
        let empty = cells_of(&render_agents("K", 1, &[AgentRow::default()], None));
        for name in [
            "model",
            "first",
            "last",
            "opening",
            "written_at",
            "first_id",
            "last_id",
        ] {
            assert_eq!(empty[name], "-", "{name}");
        }
    }

    fn user(content: &str, meta: bool, origin: Option<&str>) -> String {
        let mut entry = json!({"type": "user", "parentUuid": "p", "message": {"content": content}});
        if meta {
            entry["isMeta"] = json!(true);
        }
        if let Some(kind) = origin {
            entry["origin"] = json!({"kind": kind});
        }
        entry.to_string()
    }

    const WAIT: &str = concat!(
        "<task",
        "-notification>\n<status>completed</status>\n<summary>Agent \"x\" is waiting on its own background work</summary>\n</task",
        "-notification>"
    );
    const DONE: &str = concat!(
        "<task",
        "-notification>\n<summary>Agent \"x\" finished</summary>\n</task",
        "-notification>"
    );

    #[test]
    fn starts_and_notices_count_by_what_a_line_means() {
        let mut compact = json!({"type": "user", "isCompactSummary": true, "message": {"content": "This session is being continued"}});
        let text = [
            user("go", false, None),
            user("resume", true, Some("coordinator")),
            user("again", true, Some("coordinator")),
            user(DONE, false, Some(NOTICE_KIND)),
            user("<system-reminder>x</system-reminder>", true, None),
            compact.take().to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "ok"}]}}).to_string(),
            user("a peer", true, Some("peer")),
        ]
        .join("\n");
        assert_eq!(v2(&text).starts, 3);
        assert_eq!(v2(&text).notices, 0);
        assert_eq!(v2(&user("hi", false, Some("human"))).starts, 1);
        // Both forms the harness writes: a user line and a queued attachment.
        let attachment = |prompt: &str| {
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": prompt, "origin": {"kind": NOTICE_KIND}}})
                .to_string()
        };
        let notices = [
            user(WAIT, true, Some(NOTICE_KIND)),
            attachment(WAIT),
            attachment(DONE),
            user(WAIT, false, Some("peer")),
        ]
        .join("\n");
        let read = v2(&notices);
        assert_eq!((read.notices, read.starts), (2, 0));
    }

    #[test]
    fn dollars_have_four_places_and_rows_sum_to_the_total() {
        assert_eq!(dollars4(42_050_000_000), "0.0421");
        assert_eq!(dollars4(42_049_999_999), "0.0420");
        assert_eq!(dollars4(0), "0.0000");
        assert_eq!(dollars4(12_345_678_900_000_000), "12345.6789");
        assert_eq!(parse_dollars4("0.0421"), Some(421));
        assert_eq!(parse_dollars4("3.00"), Some(30_000));
        assert_eq!(parse_dollars4("0.00001"), None);
        // 60 rows each 0.00005 short of rounding up: the sum stays within a cent.
        let costs: Vec<u128> = (0..60).map(|n| 4_949_999_999 + n * 100_000_000).collect();
        let exact: u128 = costs.iter().sum();
        let rounded: u64 = costs
            .iter()
            .map(|cost| parse_dollars4(&dollars4(*cost)).expect("4 places"))
            .sum();
        let difference = (u128::from(rounded) * 100_000_000).abs_diff(exact);
        assert!(difference < 10_000_000_000, "{difference}");
    }

    #[test]
    fn protocol_one_keeps_version_58s_counts() {
        let text = [
            json!({"type": "user", "parentUuid": null, "message": {"content": "go"}}).to_string(),
            user("resume", true, Some("coordinator")),
            json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": DONE}})
                .to_string(),
        ]
        .join("\n");
        let read = parse_transcript(&text).expect("parse");
        assert_eq!((read.starts, read.notices), (1, 1));
        let read = v2(&text);
        assert_eq!((read.starts, read.notices), (2, 0));
    }

    /// An agent row of `description` whose last request read `tokens`.
    fn read_row(
        id: &str,
        description: &str,
        first: &str,
        parent: Option<&str>,
        tokens: u64,
    ) -> AgentRow {
        AgentRow {
            id: format!("agent-{id}"),
            description: description.to_owned(),
            parent: parent.map(|parent| format!("agent-{parent}")),
            requests: 7,
            first: first.to_owned(),
            last_context: tokens,
            ..AgentRow::default()
        }
    }

    const TIERS: ContextTiers = ContextTiers {
        fixer: 150_000,
        hand_back: 250_000,
    };

    #[test]
    fn an_owner_reads_three_tiers_and_any_other_agent_two() {
        for (tokens, verdict) in [
            (149_999, "go-on"),
            (150_000, "fixer"),
            (249_999, "fixer"),
            (250_000, "hand-back"),
        ] {
            let rows = [read_row("a", "s4 own 2", "t1", None, tokens)];
            assert_eq!(
                measure_tiered(&rows, "s4 own 2", TIERS, 150_000, &[]),
                Some(format!("{verdict} {tokens} 7"))
            );
            assert_eq!(tier(tokens, TIERS).as_str(), verdict);
        }
        // A fixer keeps today's two verdicts against `CONTEXT`.
        let rows = [read_row("f", "s4 fix 2", "t1", None, 160_000)];
        assert_eq!(
            measure_tiered(&rows, "s4 fix 2", TIERS, 150_000, &[]).as_deref(),
            Some("hand-back 160000 7")
        );
        assert_eq!(measure_tiered(&rows, "s4 own", TIERS, 1, &[]), None);
        // A work agent (#9184) reads against the hand-back limit alone: no
        // fixer tier, whatever `CONTEXT` is.
        for (tokens, verdict) in [(160_000, "go-on"), (250_000, "hand-back")] {
            let rows = [read_row("w", "q6 review 2", "t1", None, tokens)];
            assert_eq!(
                measure_tiered(&rows, "q6 review 2", TIERS, 150_000, &[]),
                Some(format!("{verdict} {tokens} 7"))
            );
        }
        // Step `q6`'s reviewer `q6 review 2` is read against `CONTEXT`, as
        // any other step agent is, never as the work's.
        let rows = [read_row("r", "q6 review 2", "t1", None, 160_000)];
        assert_eq!(
            measure_tiered(&rows, "q6 review 2", TIERS, 150_000, &["q6".to_owned()]).as_deref(),
            Some("hand-back 160000 7")
        );
        assert_eq!(owner_step("s4 own"), Some("s4"));
        assert_eq!(owner_step("s4 own 12"), Some("s4"));
        for other in [
            "s4 own x",
            "s4 own 2 3",
            "s4  own",
            "s4 fix",
            "session 2",
            "own",
        ] {
            assert_eq!(owner_step(other), None, "{other}");
        }
    }

    #[test]
    fn a_step_owner_is_the_newest_one_the_session_agent_started() {
        let rows = [
            read_row(
                "old",
                "s4 own",
                "2026-01-01T00:00:00Z",
                Some("earlier"),
                90_000,
            ),
            read_row(
                "new",
                "s4 own 2",
                "2026-01-02T00:00:00Z",
                Some("session"),
                260_000,
            ),
            read_row("fix", "s4 fix", "2026-01-03T00:00:00Z", Some("session"), 10),
            read_row(
                "other",
                "s5 own",
                "2026-01-04T00:00:00Z",
                Some("session"),
                10,
            ),
        ];
        let reading = owner_reading(&rows, "s4", None, TIERS).expect("owner");
        assert_eq!(reading.to_string(), "context hand-back 260000 7: s4 own 2");
        let reading = owner_reading(&rows[..1], "s4", None, TIERS).expect("owner");
        assert_eq!(reading.to_string(), "context go-on 90000 7: s4 own");
        // With the session agent's id recorded, an earlier session's owner is never read.
        assert_eq!(
            owner_reading(&rows[..1], "s4", Some("session"), TIERS),
            None
        );
        assert_eq!(
            owner_reading(&rows, "s4", Some("earlier"), TIERS).map(|reading| reading.description),
            Some("s4 own".to_owned())
        );
        assert_eq!(owner_reading(&rows, "s9", None, TIERS), None);
    }
}

#[cfg(test)]
mod session_tests {
    use super::super::*;

    fn priced(description: &str, cost: u128, requests: usize, first: &str, last: &str) -> AgentRow {
        AgentRow {
            id: format!("agent-{description}"),
            description: description.to_owned(),
            requests,
            over: 1,
            rewrites: 2,
            first: first.to_owned(),
            last: last.to_owned(),
            cost: cost.into(),
            ..AgentRow::default()
        }
    }

    fn point(time: &str) -> CheckpointLine {
        CheckpointLine {
            time: time.to_owned(),
            requests: 1,
            context: 2,
            dollars: "0.0000".to_owned(),
            finished: 0,
        }
    }

    #[test]
    fn session_row_sums_its_agents() {
        let unit = 1_000_000_000_000 / 10_000;
        let rows = [
            priced(
                "session 3",
                5 * unit,
                4,
                "2026-12-15T10:00:01.5Z",
                "2026-12-15T10:30:00Z",
            ),
            priced(
                "own 9152",
                7 * unit,
                3,
                "2026-12-15T10:05:00Z",
                "2026-12-15T10:40:00Z",
            ),
            priced(
                "own 9153",
                11 * unit,
                2,
                "2026-12-15T09:59:00Z",
                "2026-12-15T10:20:00Z",
            ),
        ];
        let driver = priced(
            "loop",
            3 * unit,
            9,
            "2026-12-15T09:00:00Z",
            "2026-12-15T11:00:00Z",
        );
        let trip = vec![
            "finished 2 1.50".to_owned(),
            "started 3 -".to_owned(),
            "skills 0 0.00".to_owned(),
        ];
        let figures = StepFigures::from_trip(&trip);
        let text = render_session(
            "K",
            3,
            &rows,
            Driver::Priced(Some(&driver)),
            "session 3",
            Skills {
                session: "58.2.0",
                loop_driver: "58.1.0",
            },
            &figures,
            "gave up s4",
            true,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], SESSION_TABLE);
        assert_eq!(lines[1], SESSION_HEADER);
        assert_eq!(
            lines[2],
            "K.3\t2026-12-15T09:59:00Z\t2026-12-15T10:40:00Z\t58.2.0\t9\t3\t6\t0.0005\t0.0018\t0.0023\t2\t1.50\t3\t-\t0\t0.00\tgave up s4"
        );
        assert_eq!(
            lines[3],
            "K\t2026-12-15T09:00:00Z\t2026-12-15T11:00:00Z\t58.1.0\t9\t1\t2\t0.0003\t0.0000\t0.0003\t-\t-\t-\t-\t-\t-\tloop driver"
        );
        // An unpriced loop driver reads `-`, never zero, and says why.
        let text = render_session(
            "K",
            3,
            &rows,
            Driver::Unpriced(driver::NO_TRANSCRIPT),
            "session 3",
            Skills {
                session: "58.2.0",
                loop_driver: "58.1.0",
            },
            &figures,
            "-",
            true,
        );
        assert_eq!(
            text.lines().nth(3),
            Some(
                "K\t-\t-\t58.1.0\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\tloop driver: no transcript bound"
            )
        );
    }

    #[test]
    fn thinning_follows_line_time() {
        let times = ["10:00", "10:04", "10:11", "10:15", "10:30", "10:31"];
        let lines: Vec<CheckpointLine> = times
            .iter()
            .map(|time| point(&format!("2026-12-15T{time}:00Z")))
            .collect();
        let mut kept = Vec::new();
        for line in &lines {
            kept.push(line.clone());
            kept = thin(&kept);
        }
        let times: Vec<&str> = kept.iter().map(|line| &line.time[11..16]).collect();
        assert_eq!(times, ["10:00", "10:11", "10:30", "10:31"]);
        assert_eq!(thin(&lines), kept);
        let mut same = point("2026-12-15T10:00:00Z");
        same.requests = 9;
        assert_eq!(thin(&[point("2026-12-15T10:00:00Z"), same.clone()]), [same]);
    }

    #[test]
    fn notes_are_one_plain_line() {
        assert!(check_note("a|b").is_err());
        assert!(check_note("a\tb").is_err());
        assert!(check_note("a\nb").is_err());
        assert!(check_note("gave up s4").is_ok());
    }

    #[test]
    fn drains_need_a_full_record() {
        assert_eq!(render_drains("K.1", "\n"), None);
        assert_eq!(render_drains("K.1", ""), None);
        assert_eq!(
            render_drains("K.1", "2026-12-15T10:00:00Z\t210000\n").as_deref(),
            Some("table drains\nsession\ttime\tcontext\nK.1\t2026-12-15T10:00:00Z\t210000\n")
        );
    }

    #[test]
    fn checkpoint_lines_round_trip() {
        let line = point("2026-12-15T10:00:00Z");
        assert_eq!(CheckpointLine::parse(&line.render()), Some(line));
        assert_eq!(
            render_checkpoints("K.1", &[point("2026-12-15T10:00:00Z")]),
            "table checkpoints\nsession\ttime\trequests\tcontext\tdollars\tfinished\nK.1\t2026-12-15T10:00:00Z\t1\t2\t0.0000\t0\n"
        );
    }

    #[test]
    fn recorded_late_lines_round_trip() {
        let line = recorded_late_line("2026-12-15T10:00:00Z");
        assert_eq!(line, "recorded-late 2026-12-15T10:00:00Z");
        assert_eq!(
            parse_recorded_late_line(&line).as_deref(),
            Some("2026-12-15T10:00:00Z")
        );
        assert_eq!(parse_recorded_late_line("recorded-late soon"), None);
    }
}

#[cfg(test)]
mod tripwire_tests {
    use super::super::*;

    fn owned(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    #[test]
    fn the_loop_line_follows_spend_and_moves_no_average() {
        let mut lines = owned(&["spend 10.00", "finished 0 -", "tripwire 20.00 ok"]);
        add_loop_line(&mut lines, Amount::Known(50));
        assert_eq!(lines[0], "spend 10.00");
        assert!(lines[1].starts_with("loop "), "{lines:?}");
        assert_eq!(lines[2], "finished 0 -");
    }

    #[test]
    fn a_trip_is_kept_as_one_line() {
        let lines = owned(&[
            "spend 75.00",
            "finished 3 25.00",
            "tripwire 20.00 tripped finished 25.00",
        ]);
        assert_eq!(
            kept_trip_line(&lines).as_deref(),
            Some("tripped 20.00 finished 25.00")
        );
        assert_eq!(kept_trip_line(&owned(&["tripwire 20.00 ok"])), None);
        assert_eq!(
            unpriced_trip_line("no price for x\nmore"),
            "tripped - unpriced: no price for x"
        );
    }

    #[test]
    fn rejudge_reads_the_averages_at_a_new_limit() {
        let lines = owned(&[
            "spend 75.00",
            "finished 3 25.00",
            "started 3 25.00",
            "skills 0 0.00",
            "tripwire 20.00 tripped finished 25.00",
        ]);
        let trip = rejudge(&lines, 4_000).expect("averages");
        assert!(!trip.tripped);
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 40.00 ok")
        );
        assert_eq!(trip.lines.len(), 5);
        let trip = rejudge(&lines, 2_400).expect("averages");
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 24.00 tripped finished 25.00")
        );
        assert!(rejudge(&owned(&["tripwire - unpriced x"]), 100).is_none());
    }

    fn row(id: &str, item: &str, role: &str, dollars: u128) -> AgentRow {
        AgentRow {
            id: id.to_owned(),
            item: item.to_owned(),
            role: role.to_owned(),
            cost: Amount::Known(dollars * 1_000_000_000_000),
            ..AgentRow::default()
        }
    }

    fn carried(key: &str, agent: &str, item: &str, role: &str, dollars: u128) -> CarriedRow {
        CarriedRow {
            key: key.to_owned(),
            agent: agent.to_owned(),
            item: item.to_owned(),
            role: role.to_owned(),
            first: "-".to_owned(),
            last: "-".to_owned(),
            first_id: "-".to_owned(),
            last_id: "-".to_owned(),
            cost: Amount::Known(dollars * 1_000_000_000_000),
        }
    }

    fn read_carried(rows: &[CarriedRow]) -> Vec<CarriedRow> {
        let read = parse_carried(&render_carried(rows));
        read.into_iter().map(|row| row.expect("a row")).collect()
    }

    /// A panel CLI call carried from an earlier session, started at `first`.
    fn call(key: &str, item: &str, first: &str, dollars: u128) -> CarriedRow {
        CarriedRow {
            first: first.to_owned(),
            last: first.to_owned(),
            ..carried(key, "-", item, "review-codex", dollars)
        }
    }

    #[test]
    fn each_step_is_limited_by_its_own_cost() {
        let rows = vec![
            row("agent-root", "1", "session", 90),
            row("agent-a", "a", "own", 5),
            row("agent-b", "b", "own", 4),
            row("agent-k", "k", "skill", 2),
            row("agent-x", "-", "other", 7),
        ];
        let inputs = TripInputs {
            started: owned(&["a", "b", "c", "d"]),
            finished: owned(&["e", "f"]),
            skill_targets: 1,
            ..TripInputs::default()
        };
        // Steps e and f were done in an earlier session, e over the limit:
        // this session spent nothing on them, so neither is judged.
        let mut steps = StepInputs {
            steps: owned(&["a", "b", "e", "f"]),
            carried: vec![
                carried("k0.1", "old-e", "e", "fix", 25),
                carried("k0.1", "old-f", "f", "check", 3),
                carried("k0.1", "a", "a", "own", 5),
                carried("k0.1", "old-root", "1", "session", 50),
            ],
            partial: false,
        };
        let trip = step_tripwire(&rows, &inputs, &steps, 2_000, 3);
        assert_eq!(
            trip.lines,
            [
                "spend 108.00",
                "session 90.00",
                "finished 2 -",
                "started 4 26.50",
                "skills 1 0.66",
                "steps 2 a 5.00",
                "tripwire 20.00 ok",
            ]
        );
        assert!(!trip.tripped);
        steps
            .carried
            .push(carried("k0.1", "old-b", "b", "review", 17));
        let trip = step_tripwire(&rows, &inputs, &steps, 2_000, 3);
        assert!(trip.tripped);
        assert_eq!(trip.lines[5], "steps 2 b 21.00");
        assert_eq!(trip.lines[6], "tripwire 20.00 tripped b 21.00");
        // A carry made only in part is shown on the steps line.
        steps.partial = true;
        let trip = step_tripwire(&rows, &inputs, &steps, 2_000, 3);
        assert_eq!(trip.lines[5], "steps 2 b ≥ 21.00 partial");
        let none = step_tripwire(&[], &TripInputs::default(), &StepInputs::default(), 100, 3);
        assert_eq!(none.lines[5], "steps 0 - -");
        assert_eq!(none.lines[6], "tripwire 1.00 ok");
    }

    /// #9354: a reviewer's own check call and its substitute call (`--for`,
    /// a check's only) in one round share a `cli:` key; their start times
    /// keep both, so the second call's cost decides the verdict.
    #[test]
    fn calls_that_share_a_key_count_apart_by_their_start() {
        let rows = vec![row("agent-a", "a", "own", 5)];
        let key = "cli:a:check:1:codex:1:ok";
        let check = |first: &str, dollars: u128| CarriedRow {
            role: "check-codex".to_owned(),
            ..call(key, "a", first, dollars)
        };
        let mut steps = StepInputs {
            steps: owned(&["a"]),
            carried: vec![check("2026-01-01T00:01:00Z", 6)],
            partial: false,
        };
        let trip = step_tripwire(&rows, &TripInputs::default(), &steps, 2_000, 3);
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 20.00 ok")
        );
        steps.carried.push(check("2026-01-01T00:01:07Z", 10));
        let read = read_carried(&steps.carried);
        assert_eq!(read.len(), 2, "{read:?}");
        steps.carried = read;
        let trip = step_tripwire(&rows, &TripInputs::default(), &steps, 2_000, 3);
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 20.00 tripped a 21.00")
        );
        // The same call carried twice, or held live too, counts once.
        let mut live = row("-", "a", "check-codex", 6);
        live.cli_key = Some(key.to_owned());
        live.first = "2026-01-01T00:01:00.250Z".to_owned();
        live.last = live.first.clone();
        let rows = vec![row("agent-a", "a", "own", 5), live];
        let trip = step_tripwire(&rows, &TripInputs::default(), &steps, 2_000, 3);
        assert_eq!(trip.lines[5], "steps 1 a 21.00");
    }

    /// #9354 after #9184: a work outside the steps (`@<qref>`) is judged
    /// by its own total across sessions, as a step is, and named.
    #[test]
    fn a_works_own_cost_is_limited_like_a_steps() {
        let mut live = row("-", "@q6", "review-codex", 6);
        live.cli_key = Some("cli:@q6:review:2:codex:1:ok".to_owned());
        live.first = "2026-01-01T00:02:00Z".to_owned();
        live.last = live.first.clone();
        let rows = vec![
            row("agent-a", "a", "own", 5),
            row("agent-w", "@q6", "review", 4),
            live,
        ];
        let mut steps = StepInputs {
            steps: owned(&["a"]),
            carried: vec![
                call(
                    "cli:@q6:review:1:codex:1:ok",
                    "@q6",
                    "2026-01-01T00:01:00Z",
                    7,
                ),
                // Work @q7 passed the limit in an earlier session only.
                carried("k0.1", "old-w", "@q7", "rewrite", 30),
            ],
            partial: false,
        };
        let trip = step_tripwire(&rows, &TripInputs::default(), &steps, 2_000, 3);
        assert_eq!(trip.lines[5], "steps 2 @q6 17.00");
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 20.00 ok")
        );
        assert!(!trip.tripped);
        steps
            .carried
            .push(carried("k0.1", "old-w6", "@q6", "rewrite", 4));
        let trip = step_tripwire(&rows, &TripInputs::default(), &steps, 2_000, 3);
        assert!(trip.tripped);
        assert_eq!(trip.lines[5], "steps 2 @q6 21.00");
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 20.00 tripped @q6 21.00")
        );
        assert_eq!(
            kept_trip_line(&trip.lines).as_deref(),
            Some("tripped 20.00 @q6 21.00")
        );
        let again = rejudge(&trip.lines, 2_200).expect("figures");
        assert!(!again.tripped);
    }

    #[test]
    fn carried_rows_round_trip_once_each() {
        let first = call("cli:a:review:1:codex:1:ok", "a", "2026-01-01T00:01:00Z", 1);
        let rows = vec![
            first.clone(),
            first,
            carried("k.1", "x", "a", "own", 2),
            carried("k.2", "x", "a", "own", 2),
            carried("k.1", "-", "b", "own", 3),
            carried("k.2", "-", "b", "own", 3),
        ];
        let read = read_carried(&rows);
        assert_eq!(read.len(), 4, "{read:?}");
        assert_eq!(read[0].cost, Amount::Known(1_000_000_000_000));
        assert_eq!(read[0].first, "2026-01-01T00:01:00Z");
        assert_eq!(parse_carried("key\tother\n"), [None]);
        assert!(may_count("a", "own"));
        assert!(!may_count("-", "other"));
        assert!(!may_count("1", "session"));
        assert!(!may_count("-", "loop"));
    }

    #[test]
    fn rejudge_reads_the_costliest_step_at_a_new_limit() {
        let lines = owned(&[
            "spend 75.00",
            "session 10.00",
            "finished 3 25.00",
            "started 3 25.00",
            "skills 0 0.00",
            "steps 3 s2 21.00",
            "tripwire 20.00 tripped s2 21.00",
        ]);
        let trip = rejudge(&lines, 2_200).expect("figures");
        assert!(!trip.tripped);
        assert_eq!(trip.lines.len(), 7);
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 22.00 ok")
        );
        let trip = rejudge(&lines, 2_000).expect("figures");
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 20.00 tripped s2 21.00")
        );
        let none = owned(&["skills 0 0.00", "steps 0 - -", "tripwire 1.00 ok"]);
        assert!(!rejudge(&none, 100).expect("figures").tripped);
        let partial = owned(&[
            "skills 0 0.00",
            "steps 1 s2 21.00 partial",
            "tripwire 30.00 ok",
        ]);
        let trip = rejudge(&partial, 2_000).expect("figures");
        assert_eq!(trip.lines[1], "steps 1 s2 21.00 partial");
        assert_eq!(trip.lines[2], "tripwire 20.00 tripped s2 21.00");
    }
}

/// Whether a cost is known (#9526).
#[cfg(test)]
mod known_cost_tests {
    use super::super::*;
    use serde_json::json;

    const HAIKU: &str = "claude-haiku-5-5";
    const DOLLAR: u128 = 1_000_000_000_000;

    /// A request that costs `dollars` whole dollars at Opus 5.5's input price.
    fn paid(id: &str, minute: u32, dollars: u64) -> String {
        asked(id, "claude-opus-5-5", minute, dollars * 250_000)
    }

    fn asked(id: &str, model: &str, minute: u32, input: u64) -> String {
        json!({
            "type": "assistant",
            "timestamp": format!("2026-01-01T00:{minute:02}:00Z"),
            "message": {
                "id": id, "model": model, "content": [],
                "usage": {"input_tokens": input, "output_tokens": 0}
            }
        })
        .to_string()
    }

    fn file(id: &str, description: &str, parent: Option<&str>, lines: &[String]) -> AgentFile {
        AgentFile {
            id: id.to_owned(),
            description: description.to_owned(),
            parent: parent.map(str::to_owned),
            transcript: lines.join("\n"),
            ..AgentFile::default()
        }
    }

    fn read(files: &[AgentFile]) -> Vec<AgentRow> {
        read_agents_in(files, &Pricing::Compiled, &[])
    }

    fn family() -> Vec<AgentFile> {
        vec![
            file(
                "agent-s",
                "session 1",
                Some(LOOP_AGENT),
                &[paid("msg_s", 1, 1)],
            ),
            file("agent-a", "a own", Some("s"), &[paid("msg_a", 2, 2)]),
        ]
    }

    fn sum(members: &Members) -> Amount {
        members.rows.iter().map(|row| row.cost).sum()
    }

    #[test]
    fn a_whole_session_is_known_and_one_that_has_not_started_is_empty() {
        let rows = read(&family());
        let members = session_members(&rows, 1, &[]);
        assert_eq!(sum(&members), Amount::Known(3 * DOLLAR));
        assert!(members.gaps.is_empty(), "{:?}", members.gaps);
        assert_eq!(session_members(&rows, 2, &[]), Members::default());
    }

    #[test]
    fn unread_usage_is_a_named_gap_never_zero() {
        // #9472: the only line of usage is broken.
        let broken = read(&[file("agent-a", "a own", None, &["{\"type\":".to_owned()])]);
        assert_eq!(broken[0].cost, Amount::Unknown);
        assert_eq!(show_cents(broken[0].cost), "?");
        let lines = missing_lines(&broken, &[]);
        assert_eq!(
            lines,
            ["missing a a own: 1 lines of its transcript are malformed"]
        );
        let beside = read(&[file(
            "agent-a",
            "a own",
            None,
            &[paid("msg_1", 1, 2), "{".to_owned()],
        )]);
        assert_eq!(beside[0].cost, Amount::AtLeast(2 * DOLLAR));
        let no_count =
            asked("msg_1", HAIKU, 1, 0).replace("\"input_tokens\":0", "\"input_tokens\":\"x\"");
        let row = &read(&[file("agent-a", "a own", None, &[no_count])])[0];
        assert_eq!(row.cost, Amount::Unknown);
        assert_eq!(row.gaps, ["request msg_1's `input_tokens` is unread"]);
        // Nothing asked costs a known nothing.
        let zero = read(&[file("agent-a", "a own", None, &[])]);
        assert_eq!(zero[0].cost, Amount::ZERO);
    }

    #[test]
    fn a_missing_root_leaves_its_agents_and_a_gap() {
        let rows = read(&family()[1..]);
        let recorded = ["agent-s".to_owned(), "agent-a".to_owned()];
        let members = session_members(&rows, 1, &recorded);
        assert_eq!(members.rows.len(), 1);
        assert_eq!(members.rows[0].cost, Amount::Known(2 * DOLLAR));
        assert!(
            members
                .gaps
                .contains(&"the agent `session 1` has no files".to_owned()),
            "{:?}",
            members.gaps
        );
    }

    #[test]
    fn an_agent_with_unread_metadata_is_a_gap() {
        let mut files = family();
        files[1].parent = None;
        files[1].description = String::new();
        files[1].unattributed = true;
        files[1].gaps = vec!["its metadata can't be read".to_owned()];
        // Never seen before, it may be the session's: named, not charged.
        let members = session_members(&read(&files), 1, &[]);
        assert_eq!(sum(&members), Amount::Known(DOLLAR));
        assert_eq!(members.gaps, ["agent a may be the session's"]);
        // An earlier checkpoint found it: its dollars stay.
        let members = session_members(&read(&files), 1, &["agent-a".to_owned()]);
        assert_eq!(sum(&members), Amount::AtLeast(3 * DOLLAR));
        assert_eq!(members.gaps, ["agent a's step is unread"]);
    }

    #[test]
    fn only_the_sessions_own_unpriced_agent_stops_it() {
        let mut files = family();
        let unpriced = [asked("msg_x", "claude-unknown-9", 3, 1)];
        files.push(file("agent-x", "session 2", Some(LOOP_AGENT), &unpriced));
        let members = session_members(&read(&files), 1, &[]);
        check_priced(&members.rows).expect("another session's model");
        assert_eq!(sum(&members), Amount::Known(3 * DOLLAR));
        files.push(file("agent-y", "b own", Some("s"), &unpriced));
        let error =
            check_priced(&session_members(&read(&files), 1, &[]).rows).expect_err("its own");
        assert!(
            error.contains("unpriced model `claude-unknown-9`"),
            "{error}"
        );
    }

    #[test]
    fn a_request_two_transcripts_hold_counts_once() {
        let mut files = family();
        files.push(file(
            "agent-f",
            "a fix",
            Some("a"),
            &[paid("msg_a", 2, 2), paid("msg_f", 3, 4)],
        ));
        let members = session_members(&read(&files), 1, &[]);
        assert_eq!(sum(&members), Amount::Known(7 * DOLLAR));
        files.push(file(
            "agent-b",
            "b own",
            Some("s"),
            &[paid("msg_f", 3, 4), paid("msg_b", 4, 1)],
        ));
        let members = session_members(&read(&files), 1, &[]);
        assert_eq!(
            sum(&members),
            Amount::AtLeast(8 * DOLLAR),
            "whose it is, is in doubt"
        );
        // Neither step's cost holds it: a's is the $2, b's the $1.
        let mut steps = earlier(Amount::ZERO);
        steps.carried.clear();
        steps.steps.push("b".to_owned());
        let totals = step_totals(&members.rows, &steps);
        assert_eq!(totals["a"], Amount::AtLeast(2 * DOLLAR));
        assert_eq!(totals["b"], Amount::AtLeast(DOLLAR));
        let input: u64 = members.rows.iter().map(|row| row.input).sum();
        assert_eq!(input, 8 * 250_000, "its tokens count once too");
        for step in ["a fix", "b own"] {
            let line = format!(
                "missing {} {step}: another step's agent holds some of its requests",
                &step[..1]
            );
            let lines = missing_lines(&members.rows, &members.gaps);
            assert!(lines.contains(&line), "{lines:?}");
        }
        // A shared request of $25 trips neither step.
        let both = [paid("msg_x", 3, 25)];
        let mut files = family();
        files.push(file("agent-f", "a fix", Some("s"), &both));
        files.push(file("agent-b", "b own", Some("s"), &both));
        let members = session_members(&read(&files), 1, &[]);
        let trip = step_tripwire(&members.rows, &TripInputs::default(), &steps, 2_000, 3);
        assert!(!trip.tripped, "{:?}", trip.lines);
        assert_eq!(trip.lines[0], "spend ≥ 28.00");
    }

    #[test]
    fn a_request_with_no_usage_is_a_gap() {
        let bare = |id: &str, model: &str| {
            json!({
                "type": "assistant",
                "timestamp": "2026-01-01T00:01:00Z",
                "message": {"id": id, "model": model, "content": []}
            })
            .to_string()
        };
        let one = |lines: &[String]| read(&[file("agent-a", "a own", None, lines)]).remove(0);
        let row = one(&[bare("msg_1", HAIKU)]);
        assert_eq!(row.cost, Amount::Unknown);
        assert_eq!(row.gaps, ["request msg_1 has no usage"]);
        assert_eq!(one(&[bare("msg_1", "<synthetic>")]).cost, Amount::ZERO);
        let told = one(&[bare("msg_1", HAIKU), paid("msg_1", 1, 2)]);
        assert_eq!(told.cost, Amount::Known(2 * DOLLAR), "its next line has it");
    }

    #[test]
    fn an_unread_cache_split_is_priced_at_the_least_it_can_cost() {
        let split_as = |split: serde_json::Value, prices: &str| {
            let line = json!({
                "type": "assistant",
                "timestamp": "2026-01-01T00:01:00Z",
                "message": {
                    "id": "msg_1", "model": "claude-opus-5-5", "content": [],
                    "usage": {
                        "input_tokens": 0, "output_tokens": 0,
                        "cache_creation_input_tokens": 3_000_000,
                        "cache_creation": split
                    }
                }
            });
            let pricing = Pricing::Table(PriceTable::parse(prices).expect("prices"));
            read_agents_in(
                &[file("agent-a", "a own", None, &[line.to_string()])],
                &pricing,
                &[],
            )
        };
        let counts = |five: serde_json::Value| json!({"ephemeral_5m_input_tokens": five, "ephemeral_1h_input_tokens": 0});
        // Five-minute writes at the dearer rate: $8 to $5.
        let reversed = "# read 2026-01-01\nmodel\tmode\tinput\toutput\tcache_read\tcache_write_5m\tcache_write_1h\tover\tfactor\nclaude-opus-5-5\tmetered\t5\t25\t0.5\t8\t5\t-\t-\n";
        for unread in [json!("x"), json!(null)] {
            for split in [
                counts(unread.clone()),
                json!({"ephemeral_1h_input_tokens": unread}),
            ] {
                let rows = split_as(split.clone(), reversed);
                assert_eq!(rows[0].cost, Amount::AtLeast(15 * DOLLAR), "{split}");
            }
        }
        let known = split_as(counts(json!(3_000_000)), reversed);
        assert_eq!(known[0].cost, Amount::Known(24 * DOLLAR));
        let split = |five| split_as(counts(five), super::super::prices::SHIPPED);
        let mut steps = earlier(Amount::ZERO);
        steps.carried.clear();
        let known = split(json!(3_000_000))[0].cost;
        assert!(known.is_known());
        let rows = split(json!("x"));
        assert_eq!(rows[0].cost, known.lacking());
        let judge = |limit| step_tripwire(&rows, &TripInputs::default(), &steps, limit, 3);
        let floor = cents(known.floor().expect("a floor"));
        let under = judge(floor);
        assert!(!under.tripped, "{:?}", under.lines);
        let verdict = under.lines.last().expect("a verdict");
        assert!(verdict.contains(" can't tell: "), "{verdict}");
        assert!(judge(floor - 1).tripped);
    }

    #[test]
    fn an_agent_whose_starter_cant_be_found_is_named_or_kept() {
        let mut files = family();
        files[1].parent = None;
        files[1].tool_use = Some("t_lost".to_owned());
        let rows = read(&files);
        let members = session_members(&rows, 1, &[]);
        assert_eq!(sum(&members), Amount::Known(DOLLAR));
        assert_eq!(members.gaps, ["agent a may be the session's"]);
        // A binding that recorded it keeps it.
        let members = session_members(&rows, 1, &["agent-s".to_owned(), "a".to_owned()]);
        assert_eq!(sum(&members), Amount::Known(3 * DOLLAR));
        assert_eq!(members.gaps, Vec::<String>::new());
        files[1].tool_use = None;
        files[1].parent = Some("gone".to_owned());
        let members = session_members(&read(&files), 1, &[]);
        assert_eq!(members.gaps, ["agent a may be the session's"]);
    }

    /// The rows a costs comment recorded, read back.
    fn recorded(rows: &[AgentRow]) -> Vec<crate::implement_epic::records::CostRow> {
        let text = render_agents("20260101T000000Z", 1, rows, None);
        let (costs, bad) = crate::implement_epic::records::parse_costs(&text).expect("costs");
        assert_eq!(bad, Vec::<String>::new());
        costs.rows
    }

    #[test]
    fn a_later_pricing_keeps_what_an_earlier_one_recorded() {
        let first = session_members(&read(&family()), 1, &[]);
        let earlier = recorded(&first.rows);
        let kept = |files: &[AgentFile]| session_kept(&read(files), 1, &[], &earlier, false);
        assert_eq!(kept(&family()), first, "nothing lost");
        // The owner's files are gone, then all of them.
        let members = kept(&family()[..1]);
        assert_eq!(sum(&members), Amount::AtLeast(3 * DOLLAR));
        let owner = &members.rows[1];
        assert_eq!((owner.item.as_str(), owner.role.as_str()), ("a", "own"));
        assert_eq!(members.gaps, Vec::<String>::new(), "its row names the loss");
        let members = kept(&[]);
        assert_eq!(sum(&members), Amount::AtLeast(3 * DOLLAR));
        assert_eq!(members.gaps, ["the agent `session 1` has no files"]);
        // Its transcript ends sooner, on a whole line.
        let mut files = family();
        files[1].transcript = paid("msg_a", 2, 1);
        let members = kept(&files);
        assert_eq!(sum(&members), Amount::AtLeast(3 * DOLLAR));
        assert_eq!(members.rows[1].input, 500_000);
        // Its metadata is unread: its step stays.
        let mut files = family();
        files[1].parent = None;
        files[1].description = "agent-a".to_owned();
        files[1].unattributed = true;
        files[1].gaps = vec!["its metadata is unread".to_owned()];
        let members = kept(&files);
        assert_eq!(members.rows[1].item, "a");
        assert_eq!(members.rows[1].cost, Amount::AtLeast(2 * DOLLAR));
        assert_eq!(members.gaps, Vec::<String>::new());
    }

    #[test]
    fn a_kept_shared_request_is_added_to_no_step() {
        let mut files = family();
        let both = [paid("msg_x", 3, 4)];
        files.push(file("agent-f", "a fix", Some("s"), &both));
        let alone = recorded(&session_members(&read(&files), 1, &[]).rows);
        files.push(file("agent-b", "b own", Some("s"), &both));
        // It was the fixer's alone as it was first recorded.
        let members = session_kept(&read(&files), 1, &[], &alone, false);
        assert_eq!(sum(&members), Amount::AtLeast(7 * DOLLAR));
        let shared = recorded(&members.rows);
        let again = session_kept(&read(&files), 1, &[], &shared, false);
        assert_eq!(sum(&again), Amount::AtLeast(7 * DOLLAR));
        let none = session_kept(&[], 1, &[], &shared, false);
        assert_eq!(sum(&none), Amount::AtLeast(7 * DOLLAR));
        assert_eq!(none.gaps, ["the agent `session 1` has no files"]);
    }

    /// The transcripts of `files` but `lost`, after all of them were recorded.
    fn without(files: &[AgentFile], lost: &str) -> Members {
        let whole = recorded(&session_members(&read(files), 1, &[]).rows);
        let left: Vec<AgentFile> = files
            .iter()
            .filter(|file| file.id != lost)
            .cloned()
            .collect();
        let kept = session_kept(&read(&left), 1, &[], &whole, false);
        // And again, from what that recorded.
        let again = session_kept(&read(&left), 1, &[], &recorded(&kept.rows), false);
        assert_eq!(sum(&again), sum(&kept));
        kept
    }

    #[test]
    fn a_disputed_request_stays_disputed_when_one_holder_is_lost() {
        let both = [paid("msg_x", 3, 25)];
        let mut files = family();
        files.push(file("agent-f", "a fix", Some("s"), &both));
        files.push(file(
            "agent-b",
            "b own",
            Some("s"),
            &[both[0].clone(), paid("msg_b", 4, 1)],
        ));
        let mut steps = earlier(Amount::ZERO);
        steps.carried.clear();
        steps.steps.push("b".to_owned());
        for lost in ["agent-b", "agent-f"] {
            let kept = without(&files, lost);
            assert_eq!(sum(&kept), Amount::AtLeast(29 * DOLLAR), "{lost}");
            let totals = step_totals(&kept.rows, &steps);
            assert_eq!(totals["a"], Amount::AtLeast(2 * DOLLAR), "{lost}");
            assert_eq!(totals["b"], Amount::AtLeast(DOLLAR), "{lost}");
            let trip = step_tripwire(&kept.rows, &TripInputs::default(), &steps, 2_000, 3);
            assert!(!trip.tripped, "{:?}", trip.lines);
        }
        // Once both are known to be of one step, it is that step's.
        let whole = recorded(&session_members(&read(&files), 1, &[]).rows);
        files[3] = file(
            "agent-b",
            "a fix 2",
            Some("s"),
            &[both[0].clone(), paid("msg_b", 4, 1)],
        );
        let settled = session_kept(&read(&files), 1, &[], &whole, false);
        assert_eq!(sum(&settled), Amount::Known(29 * DOLLAR));
    }

    #[test]
    fn another_duplicate_does_not_settle_a_disputed_request() {
        // One disputed request, all of them named; then three, two named.
        for count in [1_u32, 3] {
            let held = |name: &str, dollars| -> Vec<String> {
                (0..count)
                    .map(|n| paid(&format!("msg_{name}{n}"), 3, dollars))
                    .collect()
            };
            let (disputed, other) = (held("x", 25), held("y", 1));
            let mut files = family();
            files.push(file("agent-f", "a fix", Some("s"), &disputed));
            files.push(file("agent-b", "b own", Some("s"), &disputed));
            files.push(file("agent-c", "c own", Some("s"), &other));
            files.push(file("agent-d", "c fix", Some("s"), &other));
            let whole = recorded(&session_members(&read(&files), 1, &[]).rows);
            files[3].transcript = String::new();
            let kept = session_kept(&read(&files), 1, &[], &whole, false);
            let spent = 3 + 26 * u128::from(count);
            assert_eq!(sum(&kept), Amount::AtLeast(spent * DOLLAR), "{count}");
            let mut steps = earlier(Amount::ZERO);
            steps.carried.clear();
            steps.steps.extend(["b".to_owned(), "c".to_owned()]);
            let totals = step_totals(&kept.rows, &steps);
            assert_eq!(totals["a"], Amount::AtLeast(2 * DOLLAR), "{count}");
            let trip = step_tripwire(&kept.rows, &TripInputs::default(), &steps, 2_000, 3);
            assert!(!trip.tripped, "{:?}", trip.lines);
        }
    }

    #[test]
    fn a_lost_agent_takes_no_other_request_of_its_time() {
        let mut files = family();
        files.push(file("agent-f", "a fix", Some("s"), &[paid("msg_x", 3, 1)]));
        let whole = recorded(&session_members(&read(&files), 1, &[]).rows);
        files[2] = file("agent-b", "b own", Some("s"), &[paid("msg_y", 3, 25)]);
        let kept = session_kept(&read(&files), 1, &[], &whole, false);
        let mut steps = earlier(Amount::ZERO);
        steps.carried.clear();
        steps.steps.push("b".to_owned());
        let totals = step_totals(&kept.rows, &steps);
        assert_eq!(totals["a"], Amount::AtLeast(3 * DOLLAR));
        assert_eq!(totals["b"], Amount::Known(25 * DOLLAR));
        let trip = step_tripwire(&kept.rows, &TripInputs::default(), &steps, 2_000, 3);
        assert!(trip.tripped, "{:?}", trip.lines);
    }

    #[test]
    fn a_request_two_agents_still_dispute_survives_a_third_holder() {
        let shared = paid("msg_x", 3, 25);
        for own in [1, 3] {
            let mut lines = vec![shared.clone()];
            lines.extend((0..own).map(|n| paid(&format!("msg_b{n}"), 4 + n, 1)));
            let mut files = family();
            files.push(file(
                "agent-f",
                "a fix",
                Some("s"),
                std::slice::from_ref(&shared),
            ));
            files.push(file("agent-b", "b own", Some("s"), &lines));
            files.push(file(
                "agent-c",
                "c own",
                Some("s"),
                std::slice::from_ref(&shared),
            ));
            let whole = Amount::AtLeast(u128::from(28 + own) * DOLLAR);
            for lost in ["agent-f", "agent-b", "agent-c"] {
                assert_eq!(sum(&without(&files, lost)), whole, "{lost} {own}");
            }
        }
    }

    #[test]
    fn a_record_names_what_its_cost_holds_and_how_its_transcript_begins() {
        // The first and the last request are disputed, the $4 one is its own.
        let ends = [paid("msg_x", 3, 25), paid("msg_y", 5, 25)];
        let mine = paid("msg_m", 4, 4);
        let all = [ends[0].clone(), mine.clone(), ends[1].clone()];
        let mut files = family();
        files.push(file("agent-f", "a fix", Some("s"), &all));
        files.push(file("agent-b", "b own", Some("s"), &ends));
        files.push(file("agent-c", "c own", Some("s"), &ends));
        let whole = recorded(&session_members(&read(&files), 1, &[]).rows);
        let row = whole.iter().find(|row| row.column("agent") == "f");
        let cell = |name| row.expect("a row").column(name);
        // Another session's agent that begins alike is still found by these.
        assert_eq!((cell("first_id"), cell("last_id")), ("msg_x", "msg_y"));
        assert_eq!(cell("held_ids"), "msg_m,msg_m");
        // Its files are lost, and another agent holds its own request.
        files[2] = file("agent-g", "a fix 2", Some("s"), &[mine]);
        let kept = session_kept(&read(&files), 1, &[], &whole, false);
        assert_eq!(sum(&kept), Amount::AtLeast(57 * DOLLAR));
        let again = session_kept(&read(&files), 1, &[], &recorded(&kept.rows), false);
        assert_eq!(sum(&again), sum(&kept));
    }

    #[test]
    fn a_request_kept_with_a_lost_agent_is_not_counted_with_another() {
        let shared = paid("msg_x", 3, 12);
        let middle = [paid("msg_1", 2, 1), shared.clone(), paid("msg_2", 5, 1)];
        for (first, own) in [(vec![shared.clone()], 0), (middle.to_vec(), 2)] {
            let mut files = family();
            files.push(file("agent-f", "a fix", Some("s"), &first));
            // It grew by $5 since, which stays its own.
            files.push(file(
                "agent-g",
                "a fix 2",
                Some("s"),
                &[shared.clone(), paid("msg_g", 4, 5)],
            ));
            let whole = Amount::Known((3 + 12 + own + 5) * DOLLAR);
            assert_eq!(sum(&session_members(&read(&files), 1, &[])), whole);
            let kept = without(&files, "agent-f");
            assert_eq!(sum(&kept), whole.lacking(), "{own}");
            // Cut short, it is the same.
            let recorded = recorded(&session_members(&read(&files), 1, &[]).rows);
            files[2] = file("agent-f", "a fix", Some("s"), &[]);
            let cut = session_kept(&read(&files), 1, &[], &recorded, false);
            assert_eq!(sum(&cut), whole.lacking(), "{own}");
        }
    }

    #[test]
    fn a_lost_root_leaves_the_session_agents_cost_unknown() {
        let rows = read(&family()[1..]);
        let inputs = TripInputs {
            missing: vec!["the agent `session 1` has no files".to_owned()],
            ..TripInputs::default()
        };
        let trip = step_tripwire(&rows, &inputs, &StepInputs::default(), 2_000, 3);
        assert_eq!(trip.lines[1], "session ?");
        assert_eq!(session_spent(&rows, |_| false, true), Amount::ZERO);
    }

    #[test]
    fn the_loops_gap_is_the_verdicts_and_no_steps() {
        let rows = [live(Amount::Known(5 * DOLLAR))];
        let inputs = TripInputs {
            loop_missing: vec!["1 lines of its transcript are malformed".to_owned()],
            ..TripInputs::default()
        };
        let mut steps = earlier(Amount::ZERO);
        steps.carried.clear();
        let mut trip = step_tripwire(&rows, &inputs, &steps, 2_000, 3);
        add_loop_line(&mut trip.lines, Amount::Unknown);
        assert!(trip.lines.contains(&"steps 1 a 5.00".to_owned()));
        assert_eq!(
            trip.lines.last().map(String::as_str),
            Some("tripwire 20.00 can't tell: 1 lines of its transcript are malformed")
        );
        assert_eq!(rejudge(&trip.lines, 2_000), Some(trip));
    }

    fn live(cost: Amount) -> AgentRow {
        AgentRow {
            id: "agent-a".to_owned(),
            description: "a own".to_owned(),
            item: "a".to_owned(),
            role: "own".to_owned(),
            cost,
            ..AgentRow::default()
        }
    }

    fn earlier(cost: Amount) -> StepInputs {
        StepInputs {
            steps: vec!["a".to_owned()],
            carried: vec![CarriedRow {
                key: "k.1".to_owned(),
                agent: "old".to_owned(),
                item: "a".to_owned(),
                role: "own".to_owned(),
                first: "-".to_owned(),
                last: "-".to_owned(),
                first_id: "-".to_owned(),
                last_id: "-".to_owned(),
                cost,
            }],
            partial: false,
        }
    }

    #[test]
    fn a_partial_step_trips_by_its_bound_else_it_cant_tell() {
        let rows = [live(Amount::Known(5 * DOLLAR))];
        let judge =
            |steps: &StepInputs| step_tripwire(&rows, &TripInputs::default(), steps, 2_000, 3);
        let mut steps = earlier(Amount::AtLeast(16 * DOLLAR));
        steps.carried = parse_carried(&render_carried(&steps.carried))
            .into_iter()
            .map(|row| row.expect("a row"))
            .collect();
        let over = judge(&steps);
        assert!(over.tripped);
        assert!(
            over.lines.contains(&"steps 1 a ≥ 21.00".to_owned()),
            "{:?}",
            over.lines
        );
        assert_eq!(
            over.lines.last().map(String::as_str),
            Some("tripwire 20.00 tripped a 21.00")
        );
        for (cost, shown) in [
            (Amount::AtLeast(4 * DOLLAR), "steps 1 a ≥ 9.00"),
            (Amount::Unknown, "steps 1 a ≥ 5.00"),
        ] {
            let under = judge(&earlier(cost));
            assert!(!under.tripped);
            assert!(under.lines.contains(&shown.to_owned()), "{:?}", under.lines);
            let verdict = "tripwire 20.00 can't tell: a: part of its earlier cost";
            assert_eq!(under.lines.last().map(String::as_str), Some(verdict));
            assert!(matches!(
                parse_trip_line(verdict),
                Some(TripLine::CantTell { .. })
            ));
            // Its stored lines judged again keep the bound and the gap.
            assert_eq!(rejudge(&under.lines, 2_000), Some(under.clone()));
            assert!(rejudge(&under.lines, 400).expect("figures").tripped);
        }
        // A bound with no line of what it lacks is still never `ok`.
        let bare: Vec<String> = ["skills 0 0.00", "steps 1 a ≥ 9.00", "tripwire 20.00 ok"]
            .map(str::to_owned)
            .to_vec();
        let again = rejudge(&bare, 2_000).expect("figures");
        assert_eq!(
            again.lines.last().map(String::as_str),
            Some("tripwire 20.00 can't tell: part of its figures")
        );
    }

    #[test]
    fn a_lost_row_keeps_its_earlier_known_cost() {
        let mut steps = earlier(Amount::Known(9 * DOLLAR));
        steps.carried[0].agent = "a".to_owned();
        let rows = [live(Amount::AtLeast(5 * DOLLAR))];
        assert_eq!(step_totals(&rows, &steps)["a"], Amount::AtLeast(9 * DOLLAR));
        // A shorter reading, whole as it looks, clears nothing.
        let rows = [live(Amount::Known(5 * DOLLAR))];
        assert_eq!(step_totals(&rows, &steps)["a"], Amount::AtLeast(9 * DOLLAR));
        let rows = [live(Amount::Known(10 * DOLLAR))];
        assert_eq!(step_totals(&rows, &steps)["a"], Amount::Known(10 * DOLLAR));
    }

    #[test]
    fn one_request_under_two_sessions_counts_once_in_a_steps_total() {
        let mut row = live(Amount::Known(5 * DOLLAR));
        row.first_id = "msg_1".to_owned();
        row.last_id = "msg_9".to_owned();
        let mut steps = earlier(Amount::Known(5 * DOLLAR));
        let total = |steps: &StepInputs| step_totals(std::slice::from_ref(&row), steps)["a"];
        assert_eq!(
            total(&steps),
            Amount::Known(10 * DOLLAR),
            "nothing in common"
        );
        steps.carried[0].first_id = "msg_1".to_owned();
        steps.carried[0].last_id = "msg_9".to_owned();
        assert_eq!(total(&steps), Amount::Known(5 * DOLLAR));
        steps.carried = parse_carried(&render_carried(&steps.carried))
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(total(&steps), Amount::Known(5 * DOLLAR), "through the file");
        let old = "key\tagent\titem\trole\tfirst\tlast\tcost\nk.1\told\ta\town\t-\t-\t5.0000\n";
        steps.carried = parse_carried(old).into_iter().flatten().collect();
        assert_eq!(total(&steps), Amount::Known(10 * DOLLAR), "an older file");
    }
}
