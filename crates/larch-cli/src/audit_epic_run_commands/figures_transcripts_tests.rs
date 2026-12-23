//! The tables of *The driver* that come from the transcripts (#9232), over a
//! loop driver's conversation of two sessions, a third on another machine,
//! and the sessions the conversation shows were started.

#[cfg(test)]
mod audit_epic_run_transcript_figures_tests {
    use super::super::{
        figures_tests::audit_epic_run_figures_tests::{
            DRIVER, Fixture, args, cells, of_sessions, on_each_forge, printed, unread,
        },
        read_tests::audit_epic_run_read_tests::{
            World,
            drivers::driver_transcript_tests::{
                PRIVATE, bash, call, compaction, keep, line, result, said, sent, text,
            },
        },
    };
    use larch_core::implement_epic::{bindings::Binding, forge::ForgeKind};
    use serde_json::{Value, json};
    use std::{fmt::Write as _, fs, path::PathBuf};

    const FIXTURE: Fixture = [
        include_str!("fixtures/figures/transcripts.epic.txt"),
        // From *Between sessions* on: the tables before it need no transcript.
        include_str!("fixtures/figures/transcripts.figures.md.golden.txt"),
        "",
    ];

    /// The first loop's two sessions, and the second loop's.
    const ONE: &str = "20260102T080000Z-00a1";
    const THREE: &str = "20260102T110000Z-00c3";
    const OTHER: &str = "20260102T140000Z-00d4";

    const FROM_TRANSCRIPTS: [&str; 7] = [
        "Context by source",
        "Compactions",
        "Opening and drain",
        "The loop driver's model",
        "The loop driver's requests by prompt",
        "The operator's messages",
        "Skill versions",
    ];

    /// Request `id` to `model`, whose context is `context` tokens.
    fn asked(time: &str, id: &str, model: &str, context: u64, block: &Value) -> Value {
        let mut line = sent(time, id, context, block);
        line["message"]["model"] = json!(model);
        line
    }

    fn sonnet(time: &str, id: &str, block: &Value) -> Value {
        asked(time, id, "claude-sonnet-5-6", 100_000, block)
    }

    fn from_human(time: &str) -> Value {
        said(time, &json!({"kind": "human"}), PRIVATE)
    }

    fn start(id: &str, number: u32) -> Value {
        let input = json!({
            "description": format!("session {number}"),
            "prompt": "Read /tmp/loops/app-1-9f3a/brief.md.",
        });
        call(id, "Agent", &input)
    }

    fn larch(id: &str, verb: &str) -> Value {
        bash(id, &format!("larch implement-epic {verb}"))
    }

    fn question(id: &str) -> Value {
        call(id, "AskUserQuestion", &json!({"questions": [PRIVATE]}))
    }

    fn handback(time: &str, from: &str) -> Value {
        said(
            time,
            &json!({"kind": "peer", "from": from, "handback": true}),
            "ended",
        )
    }

    /// The loop driver's transcript: session 1, session 2, which no record
    /// has, and session 3.
    fn conversation() -> Vec<Value> {
        let peer = json!({"kind": "peer", "from": "eeee"});
        let notice = json!({"kind": concat!("task", "-notification")});
        vec![
            sonnet("08:00:00", "req_l1", &larch("t1", "loop-start")),
            result("08:00:20", "t1", "started"),
            sonnet("08:00:30", "req_l2", &start("t2", 1)),
            result("08:00:31", "t2", "Async agent launched successfully."),
            from_human("08:10:00"),
            sonnet("08:10:05", "req_l3", &question("t3")),
            result("08:10:30", "t3", PRIVATE),
            from_human("08:10:31"),
            sonnet("08:10:40", "req_l4", &larch("t4", "loop-answer")),
            sonnet("08:10:41", "req_l4", &question("t5")),
            sonnet(
                "08:10:42",
                "req_l4",
                &call("t6", "SendMessage", &json!({"message": PRIVATE})),
            ),
            result("08:21:00", "t5", PRIVATE),
            sonnet("08:21:05", "req_l5", &larch("t7", "loop-hold")),
            said("08:30:00", &peer, "raise q1"),
            asked("08:30:05", "req_l6", "long-100", 150_000, &text("Relayed.")),
            said("08:40:00", &notice, "a task ended"),
            asked("08:40:05", "req_l7", "nova-1", 100_000, &text("Noted.")),
            handback("10:00:05", "aaaa"),
            sonnet("10:00:10", "req_l8", &larch("t8", "loop-end")),
            // Between the sessions' intervals.
            from_human("10:20:00"),
            // Another message in the same second.
            from_human("10:20:00"),
            sonnet("10:20:05", "req_l9", &start("t9", 2)),
            from_human("11:00:00"),
            sonnet("11:00:05", "req_l11", &larch("t10", "loop-start")),
            sonnet("11:00:20", "req_l11", &start("t11", 3)),
            handback("12:00:05", "cccc"),
            sonnet("12:00:10", "req_l12", &larch("t12", "loop-end")),
        ]
    }

    fn agent_file(world: &World, id: &str) -> PathBuf {
        world
            .loop_transcript()
            .with_extension("")
            .join(format!("subagents/agent-{id}.jsonl"))
    }

    fn bind(world: &World, session: &str, number: u32, agent: &str) {
        world.bind(
            session,
            &Binding {
                session: session.to_owned(),
                number,
                agents: vec![agent.to_owned()],
                ..world.binding()
            },
        );
    }

    /// `FIXTURE`'s epic, its transcripts where the bindings say, not read yet.
    fn laid(kind: ForgeKind) -> World {
        let world = unread(kind, FIXTURE);
        for (session, number, agent) in [(ONE, 1, "aaaa"), (THREE, 3, "cccc")] {
            bind(&world, session, number, agent);
        }
        keep(&world.loop_transcript(), &conversation());
        let brief = |time| said(time, &Value::Null, "Read the brief.");
        let checkpoint = |id| larch(id, "checkpoint --run r");
        keep(
            &agent_file(&world, "aaaa"),
            &[
                brief("08:00:32"),
                sent("08:00:35", "req_s1", 30_000, &checkpoint("s1")),
                result("08:50:10", "s1", "printed"),
                from_human("08:55:00"),
                handback("09:00:00", "bbbb"),
                compaction("09:30:00"),
                line(
                    "09:30:01",
                    "user",
                    json!({"isCompactSummary": true, "message": {"content": "So far."}}),
                ),
                sent("10:00:00", "req_s2", 206_000, &text("Done.")),
            ],
        );
        let ok = format!(
            "checkpoint 2026-01-02T11:30:00Z {}\ndriver 60000 ok\n{}",
            world.epic(),
            // As many characters on each forge.
            ".".repeat(20 - world.epic().len())
        );
        keep(
            &agent_file(&world, "cccc"),
            &[
                brief("11:00:25"),
                sent("11:00:30", "req_s1", 25_000, &checkpoint("s1")),
                result("11:30:05", "s1", &ok),
                sent("12:00:00", "req_s2", 60_000, &text("Done.")),
            ],
        );
        world
    }

    /// `test` on each forge, with every transcript read.
    fn with_transcripts(test: impl Fn(&World)) {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = laid(kind);
            world.read();
            assert_eq!(world.refusals(), Vec::<String>::new());
            test(&world);
        }
    }

    /// The rows under `table` as `figures.md` shows them, but the evidence.
    fn rows(shown: &str, table: &str) -> Vec<Vec<String>> {
        let (_, section) = shown
            .split_once(&format!("### {table}\n\n"))
            .unwrap_or_else(|| panic!("no {table} in {shown}"));
        let section = section.split("\n### ").next().expect("a section");
        section
            .lines()
            .filter(|line| line.starts_with("| "))
            .skip(1)
            .map(|line| {
                let mut cells: Vec<String> = line
                    .trim_matches(['|', ' '])
                    .split(" | ")
                    .map(|cell| cell.replace('`', ""))
                    .collect();
                cells.pop();
                cells
            })
            .collect()
    }

    #[test]
    fn a_loop_with_transcripts_matches_its_golden_file() {
        with_transcripts(|world| {
            let shown = printed(&args(world));
            let at = shown.find("### Between sessions").expect("the table");
            assert_eq!(&shown[at..], world.own(FIXTURE[1]), "{}", &shown[at..]);
            for name in ["figures.md", "figures.tsv"] {
                assert!(!world.file(name).contains(PRIVATE), "{name}");
            }
        });
    }

    #[test]
    fn a_row_of_dashes_still_names_its_session() {
        with_transcripts(|world| {
            printed(&args(world));
            let cells = cells(world);
            let costs = format!("costs:{OTHER}");
            for (table, row, column) in [
                ("Context by source", format!("{OTHER} / -"), "All"),
                (
                    "The loop driver's requests by prompt",
                    format!("{OTHER} / -"),
                    "Dollars",
                ),
                (
                    "The operator's messages",
                    format!("{OTHER} / -"),
                    "Requests",
                ),
            ] {
                assert_eq!(
                    cells[&[table.to_owned(), row, column.to_owned()]],
                    ["-".to_owned(), OTHER.to_owned(), costs.clone()],
                    "{table}"
                );
            }
        });
    }

    #[test]
    fn a_count_a_sentence_gives_is_a_cell_too() {
        with_transcripts(|world| {
            printed(&args(world));
            let cells = cells(world);
            for (table, what, count) in [
                (
                    "The loop driver's requests by prompt",
                    "Requests with no price",
                    "1",
                ),
                ("The operator's messages", "Turns outside the interval", "2"),
            ] {
                assert_eq!(
                    cells[&[
                        table.to_owned(),
                        "summary".to_owned(),
                        format!("{what}, {ONE}")
                    ]],
                    [count.to_owned(), ONE.to_owned(), format!("costs:{ONE}")],
                    "{table}"
                );
            }
        });
    }

    #[test]
    fn a_transcript_with_no_request_leaves_the_opening_to_the_cost_row() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = laid(kind);
            keep(
                &agent_file(&world, "cccc"),
                &[said("11:00:25", &Value::Null, "Read the brief.")],
            );
            world.read();
            let shown = printed(&args(&world));
            assert_eq!(
                rows(&shown, "Opening and drain")[1][..3],
                [THREE, "yes", "21000"]
            );
        }
    }

    #[test]
    fn a_selected_session_still_reads_the_one_before_it() {
        with_transcripts(|world| {
            let shown = printed(&of_sessions(world, THREE));
            for table in FROM_TRANSCRIPTS {
                for row in rows(&shown, table) {
                    assert_eq!(row[0], THREE, "{table}");
                }
            }
            assert_eq!(rows(&shown, "Skill versions")[0][4], "yes");
            assert_eq!(
                rows(&shown, "Between sessions")[0][6],
                "2026-01-02T10:20:00Z, 2026-01-02T10:20:00Z, 2026-01-02T11:00:00Z"
            );
            assert_eq!(
                rows(&shown, "Session numbers with no costs row"),
                [[
                    "session 2 of loop 20260102T075900Z-10ad",
                    "2026-01-02T10:20:05Z",
                    "the transcript",
                    &format!("before {THREE}"),
                ]]
            );
        });
    }

    #[test]
    fn a_read_from_before_the_tables_says_they_are_unknown() {
        with_transcripts(|world| {
            for name in [
                "contexts",
                "compactions",
                "drivers",
                "messages",
                "loop-turns",
                "loop-requests",
                "skills",
            ] {
                fs::remove_file(world.path().join(format!("{name}.tsv"))).expect("a table");
            }
            let shown = printed(&args(world));
            for (table, sentence) in [
                ("Context by source", "No contexts table: "),
                ("Compactions", "No compactions table: "),
                ("Opening and drain", "No drivers table: "),
                (
                    "The loop driver's requests by prompt",
                    "No table of the loop driver's turns or requests: ",
                ),
                (
                    "The operator's messages",
                    "No table of the loop driver's turns or requests: ",
                ),
                ("Skill versions", "No skills table: "),
            ] {
                assert!(
                    shown.contains(&format!("### {table}\n\n{sentence}")),
                    "{table}: {shown}"
                );
            }
            // The cost rows alone give the models.
            assert_eq!(rows(&shown, "The loop driver's model").len(), 3);
            for row in rows(&shown, "Between sessions") {
                assert_eq!(row[6], "unknown");
            }
        });
    }

    #[test]
    fn a_transcript_outside_the_root_gives_no_figure() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = laid(kind);
            let outside = world.path().join("home/elsewhere/feed.jsonl");
            fs::create_dir_all(outside.parent().expect("a parent")).expect("directory");
            fs::rename(world.loop_transcript(), &outside).expect("rename");
            world.bind(
                ONE,
                &Binding {
                    session: ONE.to_owned(),
                    transcript: outside.display().to_string(),
                    ..world.binding()
                },
            );
            world.read();
            assert_eq!(world.refusals().len(), 1);
            let shown = printed(&args(&world));
            for table in [
                "Context by source",
                "Compactions",
                "The loop driver's requests by prompt",
                "The operator's messages",
            ] {
                let row = &rows(&shown, table)[0];
                assert_eq!(row[0], ONE, "{table}");
                assert!(row[1..].iter().all(|cell| cell == "-"), "{table}: {row:?}");
            }
        }
    }

    /// The sessions with no costs row of `DRIVER`, when the transcript of its
    /// first session's loop driver shows it start the sessions `started`.
    fn uncosted(started: &[(&str, u32)], expected: &[[&str; 4]]) {
        on_each_forge(DRIVER, |world| {
            let mut table = "session\ttime\twhat\tnumber\n".to_owned();
            for (time, number) in started {
                writeln!(table, "20260201T080000Z-00a1\t{time}\tsession\t{number}")
                    .expect("write to a string");
            }
            fs::write(world.path().join("messages.tsv"), table).expect("messages");
            let shown = printed(&args(world));
            assert_eq!(rows(&shown, "Session numbers with no costs row"), expected);
        });
    }

    #[test]
    fn a_start_in_the_transcript_tells_a_lost_session_before_any_other_record() {
        uncosted(
            &[
                ("2026-02-01T08:00:30Z", 1),
                ("2026-02-02T08:00:30Z", 2),
                ("2026-02-03T08:00:30Z", 3),
                ("2026-02-04T12:00:00Z", 6),
                // The same call, made again.
                ("2026-02-04T12:00:30Z", 6),
                ("2026-02-05T08:00:30Z", 7),
                ("2026-02-06T08:00:30Z", 9),
                ("2026-02-06T10:00:00Z", 10),
                // A new loop's, in the same conversation.
                ("2026-02-06T11:00:00Z", 1),
            ],
            &[
                [
                    "20260202T080000Z-00b2",
                    "2026-02-02T08:00:30Z",
                    "the transcript",
                    "before 20260203T080000Z-00c3",
                ],
                [
                    "session 6 of loop 20260201T075900Z-10ad",
                    "2026-02-04T12:00:00Z",
                    "the transcript",
                    "-",
                ],
                [
                    "session 8 of loop 20260201T075900Z-10ad",
                    "-",
                    "the numbering",
                    "before 20260206T080000Z-00a9",
                ],
                [
                    "session 10 of loop 20260201T075900Z-10ad",
                    "2026-02-06T10:00:00Z",
                    "the transcript",
                    "-",
                ],
                ["session 1", "2026-02-06T11:00:00Z", "the transcript", "-"],
            ],
        );
    }

    #[test]
    fn messages_of_one_second_add_up_across_transcripts_but_not_within_one() {
        const TIME: &str = "2026-01-02T10:20:00Z";
        for (transcripts, count) in [
            ([Some("feed-1"), Some("feed-1")], 1),
            ([Some("feed-1"), Some("feed-2")], 2),
            ([Some("feed-1"), None], 1),
        ] {
            on_each_forge(FIXTURE, |world| {
                let mut table = "session\ttime\twhat\tnumber\n".to_owned();
                for (session, transcript) in [ONE, THREE].into_iter().zip(transcripts) {
                    writeln!(table, "{session}\t{TIME}\toperator\t-").expect("write to a string");
                    if let Some(id) = transcript {
                        let path = world.path().join(format!("sessions/{session}/costs.md"));
                        let costs = fs::read_to_string(&path).expect("costs");
                        let named = costs.replacen(
                            "\ndriver-interval ",
                            &format!("\ntranscript {id}\n\ndriver-interval "),
                            1,
                        );
                        assert_ne!(named, costs);
                        fs::write(&path, named).expect("costs");
                    }
                }
                fs::write(world.path().join("messages.tsv"), table).expect("messages");
                let shown = printed(&args(world));
                assert_eq!(
                    rows(&shown, "Between sessions")[0][6],
                    vec![TIME; count].join(", "),
                    "{transcripts:?}"
                );
            });
        }
    }

    /// When the sessions of `world` with no costs row started, by the
    /// transcript of `session`, which shows a start of `number` at each time.
    fn told(world: &World, session: &str, number: u32, started: &[&str]) -> Vec<String> {
        let mut table = "session\ttime\twhat\tnumber\n".to_owned();
        for time in started {
            writeln!(table, "{session}\t{time}\tsession\t{number}").expect("write to a string");
        }
        fs::write(world.path().join("messages.tsv"), table).expect("messages");
        rows(&printed(&args(world)), "Session numbers with no costs row")
            .into_iter()
            .filter(|row| row[2] == "the transcript")
            .map(|row| row[1].clone())
            .collect()
    }

    /// A session's key tells its start: a call right before is its own, unless
    /// a later call of its number is. The end of `NO_END` is unknown.
    #[test]
    fn a_session_whose_key_is_past_its_call_is_recorded() {
        const ENDED: (&str, u32) = ("20260201T080000Z-00a1", 1);
        const NO_END: (&str, u32) = ("20260204T080000Z-00e5", 5);
        for ((session, number), started, lost) in [
            (ENDED, &["2026-02-01T07:59:59Z"][..], None),
            (
                ENDED,
                &["2026-02-01T07:50:00Z", "2026-02-01T07:59:59Z"],
                Some("2026-02-01T07:50:00Z"),
            ),
            (
                ENDED,
                &["2026-02-01T07:50:00Z", "2026-02-01T08:00:30Z"],
                Some("2026-02-01T07:50:00Z"),
            ),
            (NO_END, &["2026-02-04T07:59:59Z"], None),
            (
                NO_END,
                &["2026-02-04T07:50:00Z", "2026-02-04T07:59:59Z"],
                Some("2026-02-04T07:50:00Z"),
            ),
            (
                NO_END,
                &["2026-02-04T07:50:00Z", "2026-02-04T08:00:30Z"],
                Some("2026-02-04T07:50:00Z"),
            ),
        ] {
            on_each_forge(DRIVER, |world| {
                let lost = Vec::from_iter(lost.map(str::to_owned));
                assert_eq!(told(world, session, number, started), lost, "{started:?}");
            });
        }
    }

    #[test]
    fn a_call_after_the_next_sessions_key_takes_no_call_from_a_session_with_no_end() {
        on_each_forge(DRIVER, |world| {
            let started = ["2026-02-04T07:59:59Z", "2026-02-05T08:00:30Z"];
            let told = told(world, "20260204T080000Z-00e5", 5, &started);
            assert!(!told.contains(&started[0].to_owned()), "{told:?}");
        });
    }

    /// A session with no known end has the first call from its key on, but none
    /// from the next recorded session's key on: that one started another.
    #[test]
    fn a_call_after_the_next_sessions_key_is_not_a_session_with_no_ends() {
        for (started, lost) in [
            ("2026-02-04T08:00:30Z", None),
            ("2026-02-05T07:59:59Z", None),
            ("2026-02-05T08:00:00Z", Some("2026-02-05T08:00:00Z")),
            ("2026-02-05T12:00:00Z", Some("2026-02-05T12:00:00Z")),
        ] {
            on_each_forge(DRIVER, |world| {
                let lost = Vec::from_iter(lost.map(str::to_owned));
                let told = told(world, "20260204T080000Z-00e5", 5, &[started]);
                assert_eq!(told, lost, "{started}");
            });
        }
    }
}
