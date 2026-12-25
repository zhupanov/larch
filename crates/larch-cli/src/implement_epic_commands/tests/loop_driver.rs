//! The loop driver's cost row (#9158): under protocol 2 each session's
//! costs comment prices the loop driver over that session's interval
//! alone, from the loop's beginning on; protocol 1 prices the whole main
//! transcript as before. On both fake forges.
#[cfg(test)]
mod loop_driver_tests {
    use super::super::{World, block_on, lines, names};
    use crate::audit_epic_run_commands::audited::audited;
    use crate::implement_epic_commands::{
        RecordSessionArgs, Run, TripwireArgs,
        binding::Pace,
        bindings::{bindings_dir, read_binding, write_binding},
        checkpoint::checkpoint_with,
        ledger::{LEDGER, RUN_TSV, render_pairs},
        loop_driver::{LoopRow, recorded_late},
        record_session::record_session,
        watching::{EXIT_UNPRICED, tripwire_verb, watch_once},
    };
    use larch_core::implement_epic::{
        bindings::{Binding, render_binding},
        cost::{
            AGENTS_HEADER, Pricing, ROWS_HEADER, SESSION_HEADER,
            driver::{DRIVER_TSV, NO_TRANSCRIPT, parse_cuts},
            prices::PriceTable,
        },
        forge::{FailureKind, ForgeKind},
        ledger::{LedgerRow, render_ledger},
        settings::Settings,
        table::{StateTable, Step, StepKind},
    };
    use serde_json::json;
    use std::{fs, path::PathBuf};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const TRANSCRIPT: &str = "0b6fd1c2";
    const HAIKU: &str = "claude-haiku-5-5";
    /// Session ids of one loop: the first is the loop's id.
    const IDS: [&str; 3] = [
        "20260101T000100Z-0001",
        "20260101T001000Z-0002",
        "20260101T002000Z-0003",
    ];
    /// When each session launched.
    const LAUNCHED: [&str; 3] = [
        "2026-01-01T00:01:00.000Z",
        "2026-01-01T00:10:00.000Z",
        "2026-01-01T00:20:00.000Z",
    ];

    fn second(time: &str) -> i64 {
        time.parse::<jiff::Timestamp>().expect("a time").as_second()
    }

    fn prompt(text: &str, time: &str) -> String {
        json!({"type": "user", "timestamp": time, "message": {"content": text}}).to_string()
    }

    fn request(id: &str, model: &str, time: &str) -> String {
        json!({
            "type": "assistant",
            "timestamp": time,
            "message": {
                "id": id,
                "model": model,
                "content": [],
                "usage": {"input_tokens": 1000, "output_tokens": 1000},
            },
        })
        .to_string()
    }

    /// The loop driver's transcript: a conversation before the loop on an
    /// unpriced model, the operator's `/implement-epic` prompt just before
    /// the first launch, a prompt 300 ms after it, and a request a minute
    /// into each of the given minutes.
    fn driver_lines(minutes: &[u32]) -> Vec<String> {
        let mut lines = vec![
            prompt("hello", "2026-01-01T00:00:00.000Z"),
            request("old", "claude-mystery-1", "2026-01-01T00:00:10.000Z"),
            prompt("/implement-epic", "2026-01-01T00:00:59.900Z"),
            prompt("after the launch", "2026-01-01T00:01:00.300Z"),
        ];
        lines.extend(minutes.iter().map(|minute| {
            request(
                &format!("d{minute}"),
                HAIKU,
                &format!("2026-01-01T00:{minute:02}:30Z"),
            )
        }));
        lines
    }

    /// A protocol-2 loop of `epic` with `sessions` sessions in its ledger,
    /// a run per session, and a binding for each session in `bound`.
    struct Fixture {
        world: World,
        epic: String,
        transcript: PathBuf,
        dir: PathBuf,
        runs: Vec<Run>,
    }

    impl Fixture {
        fn new(kind: ForgeKind, sessions: usize, bound: &[usize]) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.app);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let transcript = world.claude_session(TRANSCRIPT);
            let mut fixture = Self {
                epic: n.epic.to_owned(),
                transcript,
                dir: world.scratch().join("implement-epic/loop-a"),
                runs: Vec::new(),
                world,
            };
            fixture.add_loop(
                &fixture.epic.clone(),
                &fixture.dir.clone(),
                sessions,
                bound,
                0,
            );
            fixture
        }

        /// Add a loop of `epic` in `dir` whose sessions' ids and launches
        /// are `IDS` and `LAUNCHED` from `offset` hours on.
        fn add_loop(
            &mut self,
            epic: &str,
            dir: &PathBuf,
            sessions: usize,
            bound: &[usize],
            offset: u32,
        ) {
            fs::create_dir_all(dir).expect("loop dir");
            let id = |n: usize| IDS[n].replacen("T00", &format!("T{offset:02}"), 1);
            let launched = |n: usize| LAUNCHED[n].replacen("T00", &format!("T{offset:02}"), 1);
            let rows: Vec<LedgerRow> = (0..sessions)
                .map(|n| LedgerRow {
                    session: u32::try_from(n + 1).expect("small"),
                    id: id(n),
                    loop_id: id(0),
                    launched: launched(n),
                    continuation: "epic".to_owned(),
                    verdict: "-".to_owned(),
                    why: "-".to_owned(),
                })
                .collect();
            fs::write(dir.join(LEDGER), render_ledger(&rows)).expect("ledger");
            for n in 0..sessions {
                let number = u32::try_from(n + 1).expect("small");
                let run_dir = dir.with_file_name(format!("run-{}", id(n)));
                fs::create_dir_all(run_dir.join("steps")).expect("run dir");
                let run = Run { dir: run_dir };
                run.write("epic", &format!("{epic}\n")).expect("epic");
                run.write("session", &format!("{number} {}\n", id(n)))
                    .expect("session");
                run.write("protocol", "2\n").expect("protocol");
                run.write(
                    RUN_TSV,
                    &render_pairs(&[
                        ("epic", epic.to_owned()),
                        ("session", number.to_string()),
                        ("id", id(n)),
                        ("loop", dir.display().to_string()),
                        ("loop_id", id(0)),
                        ("protocol", "2".to_owned()),
                    ]),
                )
                .expect("run.tsv");
                let table = StateTable::new(vec![Step::new("s1", StepKind::Issue, None)]);
                run.save_table(&table).expect("table");
                if bound.contains(&n) {
                    write_binding(&Binding {
                        epic: epic.to_owned(),
                        loop_dir: dir.display().to_string(),
                        session: id(n),
                        number,
                        transcript: self.transcript.display().to_string(),
                        transcript_id: TRANSCRIPT.to_owned(),
                        loop_id: Some(id(0)),
                        launched: Some(launched(n)),
                        agents: Vec::new(),
                    })
                    .expect("binding");
                }
                self.runs.push(run);
            }
        }

        fn write_driver(&self, lines: &[String]) {
            fs::write(&self.transcript, lines.join("\n") + "\n").expect("driver");
        }

        /// Session `n`'s agent, with one request at `time`.
        fn session_agent(&self, n: usize, time: &str) {
            let subagents = self.transcript.with_extension("").join("subagents");
            fs::write(
                subagents.join(format!("agent-s{n}.jsonl")),
                request(&format!("m{n}"), HAIKU, time) + "\n",
            )
            .expect("agent");
            fs::write(
                subagents.join(format!("agent-s{n}.meta.json")),
                json!({"description": format!("session {}", n + 1)}).to_string(),
            )
            .expect("meta");
        }

        /// Checkpoint session `n` (0-based) at `time`: its exit and lines.
        fn checkpoint(&self, n: usize, time: &str) -> (u8, Vec<String>) {
            let outcome = block_on(checkpoint_with(
                self.world.dyn_forge(),
                &Pace::fake(second(time)),
                &self.runs[n],
                None,
                false,
                false,
                None,
            ))
            .expect("checkpoint");
            (outcome.code, outcome.lines)
        }

        fn checkpointed(&self, n: usize, time: &str) {
            let (code, printed) = self.checkpoint(n, time);
            assert_eq!(code, 0, "{printed:?}");
        }

        fn costs(&self, epic: &str, key: &str) -> String {
            self.world.forge.state().issues[epic]
                .comments
                .iter()
                .find(|comment| {
                    comment
                        .body
                        .contains(&format!("implement-epic:costs:{key} "))
                })
                .map_or_else(
                    || panic!("no costs comment of {key}"),
                    |comment| comment.body.clone(),
                )
        }

        fn cuts(&self) -> String {
            fs::read_to_string(self.dir.join(DRIVER_TSV)).unwrap_or_default()
        }
    }

    /// The loop row of `key`'s agents table, cell by column name.
    fn loop_cell(costs: &str, key: &str, name: &str) -> Option<String> {
        let column = AGENTS_HEADER
            .split('\t')
            .position(|column| column == name)?;
        costs
            .split("table agents\n")
            .nth(1)?
            .lines()
            .take_while(|line| !line.is_empty())
            .find(|line| line.split('\t').next() == Some(key))
            .and_then(|line| line.split('\t').nth(column).map(str::to_owned))
    }

    /// The loop driver's `table session` row of `key`.
    fn session_row(costs: &str, key: &str) -> String {
        costs
            .split(&format!("table session\n{SESSION_HEADER}\n"))
            .nth(1)
            .and_then(|rest| {
                rest.lines()
                    .find(|line| line.split('\t').next() == Some(key))
            })
            .expect("the loop driver's row")
            .to_owned()
    }

    fn interval(costs: &str) -> Option<String> {
        costs
            .lines()
            .find(|line| line.starts_with("driver-interval "))
            .map(str::to_owned)
    }

    fn requests(costs: &str, key: &str) -> u32 {
        loop_cell(costs, key, "requests").map_or(0, |cell| cell.parse().expect("a count"))
    }

    /// Acceptances 1, 3 and 8: the conversation before the loop (an
    /// unpriced model) is never priced, the loop begins at the prompt before
    /// the launch, not the one 300 ms after it; a session with no binding
    /// has a `-` loop row with its note, and neither checkpoint fails.
    #[test]
    fn the_loop_row_begins_at_the_loops_prompt_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 2, &[0]);
            fixture.write_driver(&driver_lines(&[2, 3]));
            fixture.checkpointed(0, "2026-01-01T00:05:00Z");
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert_eq!(requests(&costs, IDS[0]), 2, "{costs}");
            assert_eq!(loop_cell(&costs, IDS[0], "agent").as_deref(), Some("loop"));
            assert_eq!(loop_cell(&costs, IDS[0], "role").as_deref(), Some("loop"));
            assert_eq!(loop_cell(&costs, IDS[0], "item").as_deref(), Some("-"));
            assert_eq!(loop_cell(&costs, IDS[0], "first_id").as_deref(), Some("d2"));
            assert_eq!(loop_cell(&costs, IDS[0], "starts").as_deref(), Some("2"));
            assert_eq!(
                interval(&costs).as_deref(),
                Some(
                    format!(
                        "driver-interval {} 2026-01-01T00:00:59.900Z 2026-01-01T00:05:00.000Z",
                        IDS[0]
                    )
                    .as_str()
                ),
                "{costs}"
            );
            let row = session_row(&costs, IDS[0]);
            assert!(row.ends_with("\tloop driver"), "{row}");
            assert!(!costs.contains("mystery"), "{costs}");

            // Session 2's own agents are found by its run's record alone.
            fixture.runs[1]
                .write("transcript", &format!("{}\n", fixture.transcript.display()))
                .expect("transcript record");
            fixture.checkpointed(1, "2026-01-01T00:15:00Z");
            let costs = fixture.costs(&fixture.epic, IDS[1]);
            assert_eq!(loop_cell(&costs, IDS[1], "requests"), None, "{costs}");
            assert_eq!(interval(&costs), None, "{costs}");
            assert_eq!(
                session_row(&costs, IDS[1]),
                format!(
                    "{}\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\t-\tloop driver: no transcript bound",
                    IDS[1]
                )
            );
            assert_eq!(parse_cuts(&fixture.cuts()).expect("cuts").len(), 1);
            let audit = audited(
                &fixture.world.forge,
                &fixture.epic,
                &fixture.world.scratch().join("audit"),
            )
            .expect("audit");
            assert_eq!(audit.faults("costs"), Vec::<String>::new());
        }
    }

    /// Acceptance 2: three sessions, each checkpointed twice; the loop rows
    /// are disjoint, sum to every request from the loop's beginning, and
    /// their intervals touch.
    #[test]
    fn three_sessions_count_each_driver_request_once_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 3, &[0, 1, 2]);
            fixture.write_driver(&driver_lines(&[2, 5, 11, 13, 21, 24]));
            for (n, minutes) in [(0, [3, 9]), (1, [12, 19]), (2, [22, 30])] {
                for minute in minutes {
                    fixture.checkpointed(n, &format!("2026-01-01T00:{minute:02}:00Z"));
                }
            }
            let counts: Vec<u32> = IDS
                .iter()
                .map(|id| requests(&fixture.costs(&fixture.epic, id), id))
                .collect();
            assert_eq!(counts, [2, 2, 2]);
            let ids: Vec<(String, String)> = IDS
                .iter()
                .map(|id| {
                    let costs = fixture.costs(&fixture.epic, id);
                    (
                        loop_cell(&costs, id, "first_id").expect("first"),
                        loop_cell(&costs, id, "last_id").expect("last"),
                    )
                })
                .collect();
            assert_eq!(
                ids,
                [("d2", "d5"), ("d11", "d13"), ("d21", "d24")]
                    .map(|(a, b)| (a.to_owned(), b.to_owned()))
            );
            let intervals: Vec<Vec<String>> = IDS
                .iter()
                .map(|id| {
                    interval(&fixture.costs(&fixture.epic, id))
                        .expect("interval")
                        .split(' ')
                        .map(str::to_owned)
                        .collect()
                })
                .collect();
            assert_eq!(intervals[0][2], "2026-01-01T00:00:59.900Z");
            assert_eq!(intervals[1][2], intervals[0][3]);
            assert_eq!(intervals[2][2], intervals[1][3]);
            assert_eq!(intervals[2][3], "2026-01-01T00:30:00.000Z");
            assert_eq!(parse_cuts(&fixture.cuts()).expect("cuts").len(), 3);
        }
    }

    /// Acceptance 4: a session that broke with no checkpoint leaves its
    /// driver requests to the next session's row.
    #[test]
    fn a_broken_sessions_requests_fall_to_the_next_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 2, &[0, 1]);
            fixture.write_driver(&driver_lines(&[2, 11]));
            fixture.checkpointed(1, "2026-01-01T00:15:00Z");
            let costs = fixture.costs(&fixture.epic, IDS[1]);
            assert_eq!(requests(&costs, IDS[1]), 2, "{costs}");
            assert_eq!(loop_cell(&costs, IDS[1], "first_id").as_deref(), Some("d2"));
        }
    }

    fn record_late(fixture: &Fixture, n: usize) -> Vec<String> {
        lines(record_session(&RecordSessionArgs {
            epic: fixture.epic.clone(),
            session: u32::try_from(n + 1).expect("small"),
            run: Some(fixture.runs[n].dir.clone()),
            key: None,
            transcript: None,
            note: "recorded late".to_owned(),
        }))
    }

    /// The loop row of the first loop's session 1 recorded late at 02:00,
    /// after every launch: the clock `record_late` runs on stands in 1970.
    fn late_row(fixture: &Fixture) -> LoopRow {
        late_row_at(fixture, 0, "2026-01-01T02:00:00Z")
    }

    /// The loop row of run `n`'s session recorded late at `time`.
    fn late_row_at(fixture: &Fixture, n: usize, time: &str) -> LoopRow {
        let run = &fixture.runs[n];
        let (number, key) = run.session();
        recorded_late(
            Some(run),
            &run.epic(),
            number,
            &key,
            &fixture.transcript,
            &Pricing::Table(PriceTable::shipped().expect("prices")),
            second(time) * 1000,
        )
        .expect("priced")
    }

    /// Acceptance 5: a session recorded late after the next session
    /// checkpointed has a `-` loop row naming it; recorded before, it
    /// counts its span and the next session's row starts after it.
    #[test]
    fn a_late_record_counts_its_span_only_before_the_next_cut_on_both_forges() {
        for kind in KINDS {
            // After: session 2's row already counts session 1's requests.
            let fixture = Fixture::new(kind, 2, &[0, 1]);
            fixture.write_driver(&driver_lines(&[2, 11]));
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            fixture.checkpointed(1, "2026-01-01T00:15:00Z");
            record_late(&fixture, 0);
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert_eq!(loop_cell(&costs, IDS[0], "requests"), None, "{costs}");
            assert!(
                session_row(&costs, IDS[0])
                    .ends_with(&format!("\tloop driver: counted in session {}", IDS[1])),
                "{costs}"
            );
            assert_eq!(requests(&fixture.costs(&fixture.epic, IDS[1]), IDS[1]), 2);
            assert_eq!(parse_cuts(&fixture.cuts()).expect("cuts").len(), 1);

            // Before: session 1 counts up to session 2's launch.
            let fixture = Fixture::new(kind, 2, &[0, 1]);
            fixture.write_driver(&driver_lines(&[2, 11]));
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            record_late(&fixture, 0);
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert_eq!(requests(&costs, IDS[0]), 1, "{costs}");
            assert_eq!(
                interval(&costs).as_deref(),
                Some(
                    format!(
                        "driver-interval {} 2026-01-01T00:00:59.900Z 2026-01-01T00:09:59.999Z",
                        IDS[0]
                    )
                    .as_str()
                )
            );
            fixture.checkpointed(1, "2026-01-01T00:15:00Z");
            let costs = fixture.costs(&fixture.epic, IDS[1]);
            assert_eq!(requests(&costs, IDS[1]), 1, "{costs}");
            assert_eq!(
                loop_cell(&costs, IDS[1], "first_id").as_deref(),
                Some("d11")
            );
        }
    }

    /// A session that checkpointed, recorded late after the next session's
    /// cut, keeps what its last checkpoint counted: the two loop rows still
    /// hold every request once, and `driver.tsv` stays as it was.
    #[test]
    fn a_late_record_after_its_own_cut_keeps_its_span_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 2, &[0, 1]);
            fixture.write_driver(&driver_lines(&[2, 11]));
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            fixture.checkpointed(0, "2026-01-01T00:05:00Z");
            let checkpointed = interval(&fixture.costs(&fixture.epic, IDS[0]));
            fixture.checkpointed(1, "2026-01-01T00:15:00Z");
            let cuts = fixture.cuts();
            record_late(&fixture, 0);
            let first = fixture.costs(&fixture.epic, IDS[0]);
            let second = fixture.costs(&fixture.epic, IDS[1]);
            assert_eq!(requests(&first, IDS[0]), 1, "{first}");
            assert_eq!(loop_cell(&first, IDS[0], "first_id").as_deref(), Some("d2"));
            assert_eq!(interval(&first), checkpointed, "{first}");
            assert!(first.contains("recorded-late "), "{first}");
            assert_eq!(requests(&second, IDS[1]), 1, "{second}");
            assert_eq!(
                loop_cell(&second, IDS[1], "first_id").as_deref(),
                Some("d11")
            );
            assert_eq!(fixture.cuts(), cuts);
        }
    }

    /// Acceptance 6: a checkpoint whose costs comment write fails leaves
    /// `driver.tsv` unchanged, and the next checkpoint covers both spans.
    #[test]
    fn a_failed_comment_write_records_no_cut_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 2, &[0, 1]);
            fixture.write_driver(&driver_lines(&[2, 5, 11]));
            fixture.checkpointed(0, "2026-01-01T00:03:00Z");
            let before = fixture.cuts();
            fixture
                .world
                .forge
                .script_refusal("edit_comment", FailureKind::Other, "edit failed");
            let (code, printed) = fixture.checkpoint(0, "2026-01-01T00:08:00Z");
            assert_eq!(code, 0, "{printed:?}");
            assert!(
                printed
                    .iter()
                    .any(|line| line.starts_with("comment costs refused")),
                "{printed:?}"
            );
            assert_eq!(fixture.cuts(), before);
            fixture.checkpointed(1, "2026-01-01T00:15:00Z");
            let costs = fixture.costs(&fixture.epic, IDS[1]);
            assert_eq!(requests(&costs, IDS[1]), 2, "{costs}");
            assert_eq!(loop_cell(&costs, IDS[1], "first_id").as_deref(), Some("d5"));
        }
    }

    /// Acceptance 7: two loops (two epics) in one transcript: each loop's
    /// first row starts at its own beginning.
    #[test]
    fn two_loops_in_one_transcript_begin_apart_on_both_forges() {
        for kind in KINDS {
            let mut fixture = Fixture::new(kind, 1, &[0]);
            let other = match kind {
                ForgeKind::GitHub => "a/app#9",
                ForgeKind::GitLab => "g&9",
            };
            fixture
                .world
                .forge
                .add_issue(other, "[EPIC] Ship more", "Plan.\n");
            let dir = fixture.world.scratch().join("implement-epic/loop-b");
            fixture.add_loop(other, &dir, 1, &[0], 1);
            let mut driver = driver_lines(&[2]);
            driver.push(prompt("/implement-epic again", "2026-01-01T01:00:59.000Z"));
            driver.push(request("e2", HAIKU, "2026-01-01T01:02:30Z"));
            fixture.write_driver(&driver);
            fixture.checkpointed(0, "2026-01-01T00:05:00Z");
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            let first = fixture.costs(&fixture.epic, IDS[0]);
            assert_eq!(requests(&first, IDS[0]), 1, "{first}");
            let key = IDS[0].replacen("T00", "T01", 1);
            let second = fixture.costs(other, &key);
            assert_eq!(requests(&second, &key), 1, "{second}");
            assert_eq!(loop_cell(&second, &key, "first_id").as_deref(), Some("e2"));
            assert!(
                interval(&second).is_some_and(|line| line.contains(" 2026-01-01T01:00:59.000Z ")),
                "{second}"
            );
        }
    }

    /// A loop's last session recorded late, after another loop ran in the
    /// same transcript, counts up to just before that loop's beginning, not
    /// up to now, and leaves out the later loop's requests with no time.
    #[test]
    fn a_late_record_stops_before_a_later_loop_on_both_forges() {
        for kind in KINDS {
            let mut fixture = Fixture::new(kind, 1, &[0]);
            let other = match kind {
                ForgeKind::GitHub => "a/app#9",
                ForgeKind::GitLab => "g&9",
            };
            fixture
                .world
                .forge
                .add_issue(other, "[EPIC] Ship more", "Plan.\n");
            let dir = fixture.world.scratch().join("implement-epic/loop-b");
            fixture.add_loop(other, &dir, 1, &[0], 1);
            let mut driver = driver_lines(&[2]);
            driver.push(prompt("/implement-epic again", "2026-01-01T01:00:59.000Z"));
            driver.push(request("e2", HAIKU, "2026-01-01T01:02:30Z"));
            let mut untimed: serde_json::Value =
                serde_json::from_str(&request("u2", HAIKU, "")).expect("json");
            untimed.as_object_mut().expect("object").remove("timestamp");
            driver.push(untimed.to_string());
            fixture.write_driver(&driver);
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            let row = late_row(&fixture);
            let agents = row.row().expect("a loop row");
            assert_eq!(agents.requests, 1, "{row:?}");
            assert_eq!(agents.last_id, "d2");
            assert_eq!(
                row.line(),
                Some(
                    format!(
                        "driver-interval {} 2026-01-01T00:00:59.900Z 2026-01-01T01:00:58.999Z",
                        IDS[0]
                    )
                    .as_str()
                )
            );
        }
    }

    /// The key of session `n` of a loop added one hour later.
    fn later_key(n: usize) -> String {
        IDS[n].replacen("T00", "T01", 1)
    }

    /// A loop of one session, then a loop of another epic of two an hour
    /// later, in one transcript with no prompt between their launches:
    /// the later loop's runs follow the earlier's in `runs`.
    fn chained_loops(kind: ForgeKind) -> (Fixture, &'static str) {
        chained_after(kind, 1, &[0])
    }

    /// [`chained_loops`] whose earlier loop has `sessions` sessions, those
    /// in `bound` with a binding.
    fn chained_after(kind: ForgeKind, sessions: usize, bound: &[usize]) -> (Fixture, &'static str) {
        let mut fixture = Fixture::new(kind, sessions, bound);
        let other = match kind {
            ForgeKind::GitHub => "a/app#9",
            ForgeKind::GitLab => "g&9",
        };
        fixture
            .world
            .forge
            .add_issue(other, "[EPIC] Ship more", "Plan.\n");
        let dir = fixture.world.scratch().join("implement-epic/loop-b");
        fixture.add_loop(other, &dir, 2, &[0, 1], 1);
        let mut driver = driver_lines(&[2, 7]);
        // The later loop would begin at this prompt.
        driver.retain(|line| !line.contains("after the launch"));
        driver.push(request("e2", HAIKU, "2026-01-01T01:02:30Z"));
        driver.push(request("e12", HAIKU, "2026-01-01T01:12:30Z"));
        fixture.write_driver(&driver);
        (fixture, other)
    }

    /// The `from` and `to` of a costs comment's interval.
    fn ends(costs: &str) -> (String, String) {
        let line = interval(costs).expect("interval");
        let cells: Vec<&str> = line.split(' ').collect();
        (cells[2].to_owned(), cells[3].to_owned())
    }

    /// #9463: two loops in one transcript with no prompt between their
    /// launches: the later loop begins at the earlier one's last cut, at
    /// every checkpoint, so the rows hold each request once and touch.
    #[test]
    fn a_second_loop_begins_at_the_firsts_last_cut_on_both_forges() {
        for kind in KINDS {
            let (fixture, other) = chained_loops(kind);
            fixture.checkpointed(0, "2026-01-01T00:05:00Z");
            fixture.checkpointed(1, "2026-01-01T01:02:00Z");
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            fixture.checkpointed(2, "2026-01-01T01:15:00Z");
            let costs = [
                fixture.costs(&fixture.epic, IDS[0]),
                fixture.costs(other, &later_key(0)),
                fixture.costs(other, &later_key(1)),
            ];
            let keys = [IDS[0].to_owned(), later_key(0), later_key(1)];
            let cells = |name: &str| {
                costs
                    .iter()
                    .zip(&keys)
                    .map(|(costs, key)| loop_cell(costs, key, name).expect("a cell"))
                    .collect::<Vec<_>>()
            };
            assert_eq!(cells("requests"), ["1", "2", "1"]);
            assert_eq!(cells("first_id"), ["d2", "d7", "e12"]);
            assert_eq!(cells("last_id"), ["d2", "e2", "e12"]);
            assert_eq!(ends(&costs[0]).0, "2026-01-01T00:00:59.900Z");
            assert_eq!(ends(&costs[1]).0, ends(&costs[0]).1);
            assert_eq!(ends(&costs[2]).0, ends(&costs[1]).1);
        }
    }

    /// #9463: an earlier loop's session recorded late, with no prompt before
    /// the later loop: once that loop has a cut, the session's own cut
    /// stands, or with none its requests are the later loop's; before, it
    /// counts up to the later loop's launch, where that loop then begins.
    #[test]
    fn a_late_record_before_a_chained_loop_counts_once_on_both_forges() {
        for kind in KINDS {
            // It has a cut, and so does the later loop.
            let (fixture, _) = chained_loops(kind);
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            fixture.checkpointed(0, "2026-01-01T00:05:00Z");
            let before = ends(&fixture.costs(&fixture.epic, IDS[0]));
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            let cuts = fixture.cuts();
            record_late(&fixture, 0);
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert_eq!(requests(&costs, IDS[0]), 1, "{costs}");
            assert_eq!(ends(&costs), before);
            assert_eq!(fixture.cuts(), cuts);

            // It has none, and the later loop's row counts its requests.
            let (fixture, other) = chained_loops(kind);
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            record_late(&fixture, 0);
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert!(
                session_row(&costs, IDS[0]).ends_with(&format!(
                    "\tloop driver: counted in session {}",
                    later_key(0)
                )),
                "{costs}"
            );
            assert_eq!(fixture.cuts(), "");
            let costs = fixture.costs(other, &later_key(0));
            assert_eq!(requests(&costs, &later_key(0)), 3, "{costs}");

            // Neither has one.
            let (fixture, other) = chained_loops(kind);
            let row = late_row(&fixture);
            assert_eq!(row.row().expect("a loop row").requests, 2, "{row:?}");
            row.record().expect("cut");
            let (_, to) = ends(row.line().expect("a line"));
            assert_eq!(to, "2026-01-01T01:00:59.999Z");
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            let costs = fixture.costs(other, &later_key(0));
            assert_eq!(requests(&costs, &later_key(0)), 1, "{costs}");
            assert_eq!(ends(&costs).0, to);
        }
    }

    /// #9463: an operator's prompt inside an earlier loop's last session,
    /// then no prompt before the later loop: the later loop begins at the
    /// earlier's last cut, past that prompt, and a session with no cut
    /// recorded late counts only up to where the later loop began.
    #[test]
    fn a_prompt_inside_the_first_loop_splits_no_request_on_both_forges() {
        for kind in KINDS {
            for cut in [true, false] {
                let (fixture, other) = chained_loops(kind);
                let mut driver = driver_lines(&[2]);
                driver.push(prompt("how is it going?", "2026-01-01T00:04:00Z"));
                driver.push(request("d7", HAIKU, "2026-01-01T00:07:30Z"));
                driver.push(request("e2", HAIKU, "2026-01-01T01:02:30Z"));
                fixture.write_driver(&driver);
                if cut {
                    fixture.checkpointed(0, "2026-01-01T00:08:00Z");
                }
                fixture.checkpointed(1, "2026-01-01T01:05:00Z");
                let first = late_row(&fixture);
                let second = fixture.costs(other, &later_key(0));
                let counts = (
                    first.row().expect("a loop row").requests,
                    requests(&second, &later_key(0)),
                );
                assert_eq!(
                    counts,
                    if cut { (2, 1) } else { (1, 2) },
                    "{first:?}{second}"
                );
                let from = if cut {
                    "2026-01-01T00:08:00.000Z"
                } else {
                    "2026-01-01T00:04:00.000Z"
                };
                assert_eq!(ends(&second).0, from);
            }
        }
    }

    /// Two loops of two sessions each, A and B, launched in turn in one
    /// transcript, an hour apart (A1, B1, A2, B2), with a request in each
    /// one's hour and `prompts` between them. Their runs, and the keys
    /// given, are in the order A1, A2, B1, B2.
    fn interleaved_loops(kind: ForgeKind, prompts: &[&str]) -> (Fixture, [String; 4]) {
        let (fixture, _) = chained_after(kind, 2, &[0, 1]);
        for (dir, key, launched, moved) in [
            ("loop-a", IDS[1].to_owned(), "T00:10", "T02:10"),
            ("loop-b", later_key(1), "T01:10", "T03:10"),
        ] {
            let ledger = fixture.dir.with_file_name(dir).join(LEDGER);
            for path in [ledger, bindings_dir().expect("bindings").join(&key)] {
                let text = fs::read_to_string(&path).expect("read");
                assert!(text.contains(launched), "{text}");
                fs::write(&path, text.replace(launched, moved)).expect("write");
            }
        }
        let mut timed: Vec<(String, String)> = [
            ("a1", "2026-01-01T00:02:30Z"),
            ("b1", "2026-01-01T01:02:30Z"),
            ("a2", "2026-01-01T02:12:30Z"),
            ("b2", "2026-01-01T03:12:30Z"),
        ]
        .map(|(id, time)| (time.to_owned(), request(id, HAIKU, time)))
        .to_vec();
        timed.extend(
            prompts
                .iter()
                .map(|time| ((*time).to_owned(), prompt("go on", time))),
        );
        timed.sort();
        let mut driver = vec![prompt("/implement-epic", "2026-01-01T00:00:59.900Z")];
        driver.extend(timed.into_iter().map(|(_, line)| line));
        fixture.write_driver(&driver);
        let keys = [
            IDS[0].to_owned(),
            IDS[1].to_owned(),
            later_key(0),
            later_key(1),
        ];
        (fixture, keys)
    }

    /// #9463: the sessions of two loops in turn in one transcript: each row
    /// starts at the last cut of the sessions before it, whichever loop's,
    /// and recorded late again it stays as its checkpoint counted it.
    #[test]
    fn interleaved_loops_count_each_request_once_on_both_forges() {
        for kind in KINDS {
            let (fixture, keys) = interleaved_loops(kind, &[]);
            let order = [0, 2, 1, 3];
            for (n, time) in order.into_iter().zip([
                "2026-01-01T00:05:00Z",
                "2026-01-01T01:05:00Z",
                "2026-01-01T02:15:00Z",
                "2026-01-01T03:15:00Z",
            ]) {
                fixture.checkpointed(n, time);
            }
            let mut last = "2026-01-01T00:00:59.900Z".to_owned();
            for (n, id) in order.into_iter().zip(["a1", "b1", "a2", "b2"]) {
                let costs = fixture.costs(&fixture.runs[n].epic(), &keys[n]);
                assert_eq!(requests(&costs, &keys[n]), 1, "{costs}");
                assert_eq!(loop_cell(&costs, &keys[n], "first_id").as_deref(), Some(id));
                let (from, to) = ends(&costs);
                assert_eq!(from, last, "{costs}");
                last = to;
                if n != 3 {
                    let late = late_row_at(&fixture, n, "2026-01-01T05:00:00Z");
                    assert_eq!(late.line(), interval(&costs).as_deref());
                    assert_eq!(late.row().expect("a loop row").requests, 1, "{late:?}");
                }
            }
        }
    }

    /// #9463: A1 recorded late, with B1 of another loop and then A2 of its
    /// own launched after it: it stops where B1 begins, and its requests are
    /// B1's once B1's cut starts where they do.
    #[test]
    fn a_late_record_before_interleaved_loops_counts_once_on_both_forges() {
        for kind in KINDS {
            // Neither later session has a cut.
            let (fixture, _) = interleaved_loops(kind, &[]);
            let row = late_row_at(&fixture, 0, "2026-01-01T05:00:00Z");
            assert_eq!(row.row().expect("a loop row").requests, 1, "{row:?}");
            assert_eq!(
                ends(row.line().expect("a line")).1,
                "2026-01-01T01:00:59.999Z"
            );

            // Both have one, and B1's starts where A1's requests do.
            fixture.checkpointed(2, "2026-01-01T01:05:00Z");
            fixture.checkpointed(1, "2026-01-01T02:15:00Z");
            let row = late_row_at(&fixture, 0, "2026-01-01T05:00:00Z");
            assert!(
                matches!(&row, LoopRow::Unpriced(note)
                    if *note == format!("loop driver: counted in session {}", later_key(0))),
                "{row:?}"
            );

            // Both have one, but B1's starts at a later prompt: no row
            // counts A1's requests yet.
            let (fixture, keys) = interleaved_loops(kind, &["2026-01-01T00:59:00Z"]);
            fixture.checkpointed(2, "2026-01-01T01:05:00Z");
            fixture.checkpointed(1, "2026-01-01T02:15:00Z");
            let row = late_row_at(&fixture, 0, "2026-01-01T05:00:00Z");
            assert_eq!(row.row().expect("a loop row").last_id, "a1", "{row:?}");
            assert_eq!(
                ends(row.line().expect("a line")),
                (
                    "2026-01-01T00:00:59.900Z".to_owned(),
                    "2026-01-01T00:58:59.999Z".to_owned()
                )
            );
            row.record().expect("cut");
            let costs = fixture.costs(&fixture.epic, &keys[1]);
            assert_eq!(requests(&costs, &keys[1]), 1, "{costs}");
            assert_eq!(
                loop_cell(&costs, &keys[1], "first_id").as_deref(),
                Some("a2")
            );
        }
    }

    /// #9463: a late record that leaves a cut for a session with no binding
    /// writes the binding, so a later loop in the transcript finds the cut.
    /// A file there for another epic, or malformed, stays as it is, and the
    /// session is unpriced with no cut: the later loop counts its requests.
    #[test]
    fn a_late_record_binds_its_session_for_a_later_loop_on_both_forges() {
        for kind in KINDS {
            let (fixture, other) = chained_after(kind, 1, &[]);
            let row = late_row_at(&fixture, 0, "2026-01-01T00:30:00Z");
            assert_eq!(row.row().expect("a loop row").requests, 2, "{row:?}");
            let bound = || read_binding(IDS[0], &fixture.epic).expect("read");
            assert_eq!(bound(), None);
            row.record().expect("cut");
            let binding = bound().expect("binding");
            assert_eq!(binding.loop_dir, fixture.dir.display().to_string());
            assert_eq!(binding.number, 1);
            assert_eq!(binding.transcript, fixture.transcript.display().to_string());
            assert_eq!(binding.transcript_id, TRANSCRIPT);
            assert_eq!(binding.loop_id.as_deref(), Some(IDS[0]));
            assert_eq!(binding.launched.as_deref(), Some(LAUNCHED[0]));
            fixture.checkpointed(1, "2026-01-01T01:05:00Z");
            let costs = fixture.costs(other, &later_key(0));
            assert_eq!(requests(&costs, &later_key(0)), 1, "{costs}");
            assert_eq!(ends(&costs).0, ends(row.line().expect("a line")).1);

            let foreign = render_binding(&Binding {
                epic: other.to_owned(),
                ..binding
            });
            for text in [foreign.as_str(), "no binding\n"] {
                let (fixture, other) = chained_after(kind, 1, &[]);
                let file = bindings_dir().expect("bindings").join(IDS[0]);
                fs::write(&file, text).expect("binding");
                let row = late_row_at(&fixture, 0, "2026-01-01T00:30:00Z");
                assert!(
                    matches!(&row, LoopRow::Unpriced(note) if note == NO_TRANSCRIPT),
                    "{row:?}"
                );
                row.record().expect("no cut");
                assert_eq!(fixture.cuts(), "");
                assert_eq!(fs::read_to_string(&file).expect("read"), text);
                fixture.checkpointed(1, "2026-01-01T01:05:00Z");
                let costs = fixture.costs(other, &later_key(0));
                // `d2`, `d7`, and its own `e2`, each in this row alone.
                assert_eq!(requests(&costs, &later_key(0)), 3, "{costs}");
            }
        }
    }

    /// #9463: a session recorded late with no prompt between its launch and
    /// a later loop's leaves out the requests with no time that loop's cut
    /// lists, though no line bounds them.
    #[test]
    fn a_late_record_leaves_out_a_later_loops_untimed_requests_on_both_forges() {
        for kind in KINDS {
            let (fixture, other) = chained_after(kind, 2, &[0, 1]);
            let mut driver = driver_lines(&[2, 7]);
            driver.push(prompt("go on", "2026-01-01T00:08:00Z"));
            driver.push(request("d11", HAIKU, "2026-01-01T00:11:30Z"));
            let mut untimed: serde_json::Value =
                serde_json::from_str(&request("u2", HAIKU, "")).expect("json");
            untimed.as_object_mut().expect("object").remove("timestamp");
            fixture.write_driver(&driver);
            fixture.checkpointed(0, "2026-01-01T00:05:00Z");
            driver.push(untimed.to_string());
            fixture.write_driver(&driver);
            fixture.checkpointed(2, "2026-01-01T01:05:00Z");
            let costs = fixture.costs(other, &later_key(0));
            assert_eq!(requests(&costs, &later_key(0)), 2, "{costs}");
            let row = late_row_at(&fixture, 1, "2026-01-01T02:00:00Z");
            let agents = row.row().expect("a loop row");
            assert_eq!(agents.requests, 1, "{row:?}");
            assert_eq!(agents.last_id, "d7");
        }
    }

    /// Acceptance 9: protocol 1 prices the whole main transcript as the
    /// loop driver, writes no interval line and no `driver.tsv`.
    #[test]
    fn protocol_one_prices_the_whole_driver_transcript_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 1, &[0]);
            let run = &fixture.runs[0];
            run.write("protocol", "1\n").expect("protocol");
            run.save_table(&StateTable::new(vec![Step::new(
                "s1",
                StepKind::Issue,
                None,
            )]))
            .expect("table");
            fixture.write_driver(&[
                prompt("hello", "2026-01-01T00:00:00Z"),
                request("d1", HAIKU, "2026-01-01T00:00:10Z"),
                prompt("/implement-epic", "2026-01-01T00:00:59.900Z"),
                request("d2", HAIKU, "2026-01-01T00:02:30Z"),
            ]);
            let outcome = block_on(checkpoint_with(
                fixture.world.dyn_forge(),
                &Pace::fake(second("2026-01-01T00:05:00Z")),
                run,
                Some(&fixture.transcript.with_extension("")),
                false,
                false,
                None,
            ))
            .expect("checkpoint");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert!(costs.contains(&format!("\n{ROWS_HEADER}\n")), "{costs}");
            assert!(
                costs.contains(&format!(
                    "\n{}\t-\tother\t2\t0\t1000\t2000\t2000\t0\t0\t0\t0\t0\t0\t2026-01-01T00:00:10Z\t2026-01-01T00:02:30Z\t0.00\tloop driver\n",
                    IDS[0]
                )),
                "{costs}"
            );
            assert!(!costs.contains("driver-interval"), "{costs}");
            assert!(!fixture.dir.join(DRIVER_TSV).exists());
        }
    }

    /// #9155 acceptance 6: a loop driver's row of 50 dollars is printed as
    /// `loop 50.00` after `spend`, at a checkpoint and a wait, and moves
    /// neither `spend` nor any average.
    #[test]
    fn the_loop_line_moves_no_average_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 1, &[0]);
            let mut lines = driver_lines(&[]);
            lines.push(
                json!({
                    "type": "assistant",
                    "timestamp": "2026-01-01T00:02:30Z",
                    "message": {
                        "id": "big",
                        "model": "claude-opus-5-5",
                        "content": [],
                        "usage": {"input_tokens": 0, "output_tokens": 2_500_000},
                    },
                })
                .to_string(),
            );
            fixture.write_driver(&lines);
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            let (code, printed) = fixture.checkpoint(0, "2026-01-01T00:05:00Z");
            assert_eq!(code, 0, "{printed:?}");
            let at = printed
                .iter()
                .position(|line| line.starts_with("spend "))
                .expect("spend");
            assert_eq!(printed[at], "spend 0.00", "{printed:?}");
            assert_eq!(printed[at + 1], "loop 50.00", "{printed:?}");
            assert_eq!(printed[at + 2], "session 0.00", "{printed:?}");
            assert_eq!(printed[at + 3], "finished 0 -", "{printed:?}");
            assert_eq!(printed[at + 4], "started 0 0.00", "{printed:?}");
            assert!(
                printed.contains(&"tripwire 100.00 ok".to_owned()),
                "{printed:?}"
            );
            let costs = fixture.costs(&fixture.epic, IDS[0]);
            assert!(costs.contains("\nloop 50.00\n"), "{costs}");

            let run = &fixture.runs[0];
            let waited = block_on(watch_once(
                run,
                &Pace::fake(second("2026-01-01T00:06:00Z")),
                &Settings {
                    await_seconds: 0,
                    ..Settings::default()
                },
                None,
                false,
            ))
            .expect("watch");
            assert_eq!(waited.code, 0, "{:?}", waited.lines);
            assert_eq!(
                run.read("trip-lines").lines().take(2).collect::<Vec<_>>(),
                ["spend 0.00", "loop 50.00"]
            );
        }
    }

    /// #9526: a gap in the loop driver's transcript is in the verdict of a
    /// checkpoint, a wait and `tripwire --set` alike; a model with no price
    /// stops the first two alike.
    #[test]
    fn the_loop_drivers_gap_is_in_every_verdict_on_both_forges() {
        for kind in KINDS {
            let fixture = Fixture::new(kind, 1, &[0]);
            let run = &fixture.runs[0];
            let wait = || {
                block_on(watch_once(
                    run,
                    &Pace::fake(second("2026-01-01T00:06:00Z")),
                    &Settings {
                        await_seconds: 0,
                        ..Settings::default()
                    },
                    None,
                    false,
                ))
                .expect("watch")
            };
            fixture.session_agent(0, "2026-01-01T00:03:00Z");
            let mut lines = driver_lines(&[2]);
            lines.push(
                request("d3", HAIKU, "2026-01-01T00:03:30Z")
                    .replace("\"output_tokens\":1000", "\"output_tokens\":\"x\""),
            );
            fixture.write_driver(&lines);
            let gap = "request d3's `output_tokens` is unread";
            let verdict = |limit: &str| format!("tripwire {limit} can't tell: {gap}");
            let (code, printed) = fixture.checkpoint(0, "2026-01-01T00:05:00Z");
            assert_eq!(code, 0, "{printed:?}");
            assert!(printed.contains(&verdict("100.00")), "{printed:?}");
            // Under a cent is known: no floor to show.
            assert!(printed.contains(&"loop ?".to_owned()), "{printed:?}");
            assert_eq!(
                printed
                    .iter()
                    .filter(|line| line.starts_with("missing loop "))
                    .count(),
                1,
                "{printed:?}"
            );
            assert_eq!(wait().code, 0);
            assert!(
                run.read("trip-lines").contains(&verdict("100.00")),
                "{}",
                run.read("trip-lines")
            );
            let set = tripwire_verb(&TripwireArgs {
                run: run.dir.clone(),
                set: Some("30".to_owned()),
            })
            .expect("tripwire");
            assert_eq!(set.lines.last(), Some(&verdict("30.00")), "{:?}", set.lines);

            lines.push(request("d4", "claude-mystery-1", "2026-01-01T00:04:30Z"));
            fixture.write_driver(&lines);
            let (code, printed) = fixture.checkpoint(0, "2026-01-01T00:05:30Z");
            assert_eq!(code, EXIT_UNPRICED, "{printed:?}");
            let waited = wait();
            assert_eq!(waited.code, EXIT_UNPRICED, "{:?}", waited.lines);
        }
    }
}
