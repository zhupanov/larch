//! The operator's tripwire limit under protocol 2 (#9155), on both fake
//! forges: the kept first trip, `tripwire --set` and its refusals, a wait
//! while winding down, a wait's pricing times, the reformat fallback rule,
//! and protocol 1's version 58 behavior.
#[cfg(test)]
mod tripwire_v2_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        Outcome, Run, StartRunArgs, TripwireArgs, WaitingAddArgs,
        bindings::{env, from_process, set_test_var},
        checkpoint::{carry_costs, checkpoint, start_run},
        cost_table::table_lines,
        ledger::{RUN_TSV, render_pairs},
        steps::waiting_add,
        watching::{EXIT_TRIPWIRE, EXIT_UNPRICED, PRICINGS, keep_trip, tripwire_verb, watch_once},
    };
    use larch_core::implement_epic::{
        cost::{CARRIED_PARTIAL_FILE, cli},
        forge::{Comment, FailureKind, ForgeKind},
        settings::Settings,
        table::{StateTable, Step, StepKind},
    };
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{Arc, Barrier},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const STEPS: [&str; 3] = ["s1", "s2", "s3"];
    const TRIPWIRE: &str = "LARCH_IMPLEMENT_EPIC_TRIPWIRE";
    /// Output tokens of Opus that cost 25 dollars.
    const DOLLARS_25: u64 = 1_250_000;

    /// A protocol-`protocol` session of three issue steps, started and
    /// finished, each owner costing `output` Opus output tokens. Under
    /// protocol 2 its `TRIPWIRE` is 20 dollars.
    struct Session {
        world: World,
        transcripts: PathBuf,
        epic: &'static str,
    }

    impl Session {
        fn new(kind: ForgeKind, protocol: Option<u8>, output: u64) -> Self {
            Self::with_steps(kind, protocol, output, &[StepKind::Issue; 3])
        }

        fn with_steps(
            kind: ForgeKind,
            protocol: Option<u8>,
            output: u64,
            kinds: &[StepKind],
        ) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.app);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            if let Some(protocol) = protocol {
                world
                    .run
                    .write("protocol", &format!("{protocol}\n"))
                    .expect("protocol");
                set_test_var(TRIPWIRE, "20");
            }
            let steps = STEPS
                .iter()
                .zip(kinds)
                .map(|(name, kind)| Step::new(name, *kind, None))
                .collect();
            world
                .run
                .save_table(&StateTable::new(steps))
                .expect("table");
            world.run.write("started", "s1\ns2\ns3\n").expect("started");
            world
                .run
                .write("finished", "s1\ns2\ns3\n")
                .expect("finished");
            let transcripts = world.scratch().join("transcripts");
            let subagents = transcripts.join("subagents");
            fs::create_dir_all(&subagents).expect("subagents");
            let calls: Vec<serde_json::Value> = STEPS
                .iter()
                .map(|step| json!({"type": "tool_use", "name": "Agent", "id": format!("t-{step}")}))
                .collect();
            fs::write(
                subagents.join("agent-root.jsonl"),
                json!({"type": "assistant", "message": {"content": calls}}).to_string() + "\n",
            )
            .expect("session agent");
            fs::write(
                subagents.join("agent-root.meta.json"),
                json!({"description": "session 1"}).to_string(),
            )
            .expect("meta");
            let session = Self {
                world,
                transcripts,
                epic: n.epic,
            };
            for step in STEPS {
                session.owner(step, output);
            }
            session
        }

        fn run(&self) -> &Run {
            &self.world.run
        }

        /// Step `step`'s owner, with one Opus request of `output` tokens.
        fn owner(&self, step: &str, output: u64) {
            owner_in(&self.transcripts, step, step, output);
        }

        /// The session agent, with one Opus request of `output` tokens
        /// besides its Agent calls.
        fn session_agent(&self, output: u64) {
            let calls: Vec<serde_json::Value> = STEPS
                .iter()
                .map(|step| json!({"type": "tool_use", "name": "Agent", "id": format!("t-{step}")}))
                .collect();
            let request = json!({
                "type": "assistant",
                "timestamp": "2026-01-01T00:02:00Z",
                "message": {
                    "id": "m-root",
                    "model": "claude-opus-5-5",
                    "content": calls,
                    "usage": {"input_tokens": 0, "output_tokens": output},
                },
            });
            fs::write(
                self.transcripts.join("subagents/agent-root.jsonl"),
                format!("{request}\n"),
            )
            .expect("session agent");
        }

        /// An agent of a model no price file names.
        fn unpriced_agent(&self, on: bool) {
            let path = self.transcripts.join("subagents/agent-x.jsonl");
            let meta = path.with_extension("meta.json");
            if !on {
                fs::remove_file(path).expect("remove");
                fs::remove_file(meta).expect("remove");
                return;
            }
            // The session's own agent: another one's stops nothing (#9526).
            let started = json!({"description": "other", "parentAgentId": "root"});
            fs::write(meta, started.to_string()).expect("meta");
            let request = json!({
                "type": "assistant",
                "timestamp": "2026-01-01T00:01:00Z",
                "message": {
                    "id": "mx",
                    "model": "claude-mystery-1",
                    "content": [],
                    "usage": {"input_tokens": 1, "output_tokens": 1},
                },
            });
            fs::write(path, format!("{request}\n")).expect("agent");
        }

        fn checkpoint(&self) -> Outcome {
            block_on(checkpoint(
                self.world.dyn_forge(),
                self.run(),
                Some(&self.transcripts),
                false,
                false,
            ))
            .expect("checkpoint")
        }

        fn wait(&self, settings: &Settings, winding_down: bool) -> Outcome {
            block_on(watch_once(
                self.run(),
                &self.world.pace,
                settings,
                Some(&self.transcripts),
                winding_down,
            ))
            .expect("watch")
        }

        /// Make the run one of a loop in the scratch directory: its loop dir.
        fn in_loop(&self) -> PathBuf {
            let dir = self.world.scratch().join("loop dir");
            fs::create_dir_all(&dir).expect("loop dir");
            self.run()
                .write(
                    RUN_TSV,
                    &render_pairs(&[
                        ("epic", self.epic.to_owned()),
                        ("session", "1".to_owned()),
                        ("loop", dir.display().to_string()),
                        ("loop_id", "20260101T000000Z".to_owned()),
                    ]),
                )
                .expect("run.tsv");
            dir
        }

        fn set(&self, amount: Option<&str>) -> Outcome {
            tripwire_verb(&TripwireArgs {
                run: self.run().dir.clone(),
                set: amount.map(str::to_owned),
            })
            .expect("tripwire")
        }

        fn kept(&self) -> Option<String> {
            fs::read_to_string(self.run().dir.join("tripped"))
                .ok()
                // The trip's own line; what its pricing lacked follows it.
                .map(|text| format!("{}\n", text.lines().next().unwrap_or("")))
        }

        fn last_lines(&self) -> String {
            self.run().read("trip-lines")
        }

        /// The epic's latest costs comment.
        fn costs(&self) -> String {
            self.world.forge.state().issues[self.epic]
                .comments
                .iter()
                .rev()
                .find(|comment| comment.body.contains("implement-epic:costs:"))
                .map(|comment| comment.body.clone())
                .expect("costs comment")
        }
    }

    /// Step `step`'s owner in `transcripts`, agent `agent`, with one Opus
    /// request of `output` tokens.
    fn owner_in(transcripts: &Path, agent: &str, step: &str, output: u64) {
        let subagents = transcripts.join("subagents");
        let request = json!({
            "type": "assistant",
            "timestamp": "2026-01-01T00:01:00Z",
            "message": {
                "id": format!("m-{agent}"),
                "model": "claude-opus-5-5",
                "content": [],
                "usage": {"input_tokens": 0, "output_tokens": output},
            },
        });
        fs::write(
            subagents.join(format!("agent-{agent}.jsonl")),
            format!("{request}\n"),
        )
        .expect("owner");
        fs::write(
            subagents.join(format!("agent-{agent}.meta.json")),
            json!({"description": format!("{step} own"), "toolUseId": format!("t-{step}")})
                .to_string(),
        )
        .expect("meta");
    }

    fn settings(await_seconds: u64) -> Settings {
        Settings {
            await_seconds,
            await_poll: 5,
            watch_seconds: 60,
            ..Run::settings().expect("settings")
        }
    }

    fn has(outcome: &Outcome, line: &str) -> bool {
        outcome.lines.iter().any(|printed| printed == line)
    }

    fn last(outcome: &Outcome) -> Option<&str> {
        outcome.lines.last().map(String::as_str)
    }

    /// #9845: with `TRIPWIRE` unset (blank is unset) a step at 100 dollars
    /// passes and one above trips, at a checkpoint and a wait; a lower and a
    /// higher setting win over the default, and the run's own limit over both.
    #[test]
    fn the_default_limit_is_a_hundred_dollars_and_every_setting_wins_over_it() {
        for kind in KINDS {
            let session = Session::new(kind, Some(2), DOLLARS_25 * 4);
            let judged = |setting: &str, line: &str| {
                set_test_var(TRIPWIRE, setting);
                let code = if line.ends_with(" ok") {
                    0
                } else {
                    EXIT_TRIPWIRE
                };
                let _ = fs::remove_file(session.run().dir.join("tripped"));
                // Each verdict is read before the next pricing overwrites it.
                let saved = |priced: &Outcome| {
                    assert_eq!(priced.code, code, "{setting}: {:?}", priced.lines);
                    assert!(
                        session.last_lines().contains(&format!("\n{line}\n")),
                        "{setting}: {}",
                        session.last_lines()
                    );
                    fs::remove_file(session.run().dir.join("trip-lines")).expect("trip-lines");
                };
                saved(&session.wait(&settings(150), false));
                saved(&session.checkpoint());
            };
            judged("", "tripwire 100.00 ok");
            judged("99.99", "tripwire 99.99 tripped s1 100.00");
            session.owner("s1", DOLLARS_25 * 4 + 500);
            judged("", "tripwire 100.00 tripped s1 100.01");
            judged("100.01", "tripwire 100.01 ok");
            session.run().write("tripwire", "150.00\n").expect("limit");
            judged("", "tripwire 150.00 ok");
            judged("50", "tripwire 150.00 ok");
            session.run().write("tripwire", "30.00\n").expect("limit");
            judged("", "tripwire 30.00 tripped s1 100.01");
            judged("200", "tripwire 30.00 tripped s1 100.01");
        }
    }

    /// The first trip kept; a later wait over it by another figure and an
    /// unpriced checkpoint leave it.
    fn trip_then_trip_again(session: &Session) {
        let tripped = session.checkpoint();
        assert_eq!(tripped.code, EXIT_TRIPWIRE, "{:?}", tripped.lines);
        assert!(has(&tripped, "finished 3 25.00"), "{:?}", tripped.lines);
        assert!(has(&tripped, "steps 3 s1 25.00"), "{:?}", tripped.lines);
        assert!(has(&tripped, "tripwire 20.00 tripped s1 25.00"));
        let first = Some("tripped 20.00 s1 25.00\n".to_owned());
        assert_eq!(session.kept(), first);
        for step in STEPS {
            session.owner(step, DOLLARS_25 / 5 * 6);
        }
        let waited = session.wait(&settings(150), false);
        assert_eq!(waited.code, EXIT_TRIPWIRE, "{:?}", waited.lines);
        assert!(has(&waited, "tripwire 20.00 tripped s1 30.00"));
        assert_eq!(session.kept(), first);
        session.unpriced_agent(true);
        assert_eq!(session.checkpoint().code, EXIT_UNPRICED);
        assert_eq!(session.kept(), first);
        session.unpriced_agent(false);
    }

    /// `--set 40` keeps the limit for the loop, judges the last lines again
    /// and removes the record.
    fn set_forty(session: &Session) {
        let dir = session.in_loop();
        let set = session.set(Some("40"));
        assert_eq!(set.code, 0, "{:?}", set.lines);
        assert_eq!(
            set.lines[0],
            format!("limit 40.00 set {}", dir.join("tripwire").display())
        );
        assert_eq!(last(&set), Some("tripwire 40.00 ok"));
        assert!(has(&set, "finished 3 30.00"), "{:?}", set.lines);
        assert_eq!(session.kept(), None);
        assert_eq!(
            fs::read_to_string(dir.join("tripwire")).ok().as_deref(),
            Some("40.00\n")
        );
        assert_eq!(session.run().read("tripwire"), "40.00\n");
        let read = session.set(None);
        assert_eq!(read.code, 0);
        assert_eq!(last(&read), Some("tripwire 40.00 ok"));
    }

    /// Acceptance 1, 2, 3 and 13: the first trip is kept whole until
    /// `--set 40`; the next checkpoint and its costs comment run at 40; a
    /// limit under the averages trips again.
    #[test]
    fn the_first_trip_is_kept_until_the_operator_sets_a_limit() {
        for kind in KINDS {
            let session = Session::new(kind, Some(2), DOLLARS_25);
            trip_then_trip_again(&session);
            set_forty(&session);
            let next = session.checkpoint();
            assert_eq!(next.code, 0, "{:?}", next.lines);
            assert!(has(&next, "tripwire 40.00 ok"));
            let costs = session.costs();
            assert!(costs.contains("\ntripwire 40.00 ok\n"), "{costs}");
            let lower = session.set(Some("7.50"));
            assert_eq!(lower.code, EXIT_TRIPWIRE, "{:?}", lower.lines);
            assert_eq!(last(&lower), Some("tripwire 7.50 tripped s1 30.00"));
        }
    }

    /// #9526: `--set` keeps a trip whose own figure is over the new limit and
    /// removes one within it, whatever a later incomplete reading shows.
    #[test]
    fn a_kept_trip_stands_or_falls_by_its_own_figure() {
        for kind in KINDS {
            for (limit, stands) in [("40", true), ("60", false)] {
                let session = Session::new(kind, Some(2), DOLLARS_25 * 2);
                assert_eq!(session.checkpoint().code, EXIT_TRIPWIRE);
                let kept = "tripped 20.00 s1 50.00";
                assert_eq!(session.kept(), Some(format!("{kept}\n")));
                // The later figures: s1's files are gone and under the limit.
                session
                    .run()
                    .write(
                        "trip-lines",
                        "spend ≥ 10.00\nsession 0.00\nfinished 3 ≥ 3.33\nstarted 3 ≥ 3.33\nskills 0 0.00\nsteps 3 s2 ≥ 5.00\nmissing - agent s1 has no files\ntripwire 20.00 can't tell: agent s1 has no files\n",
                    )
                    .expect("figures");
                let set = session.set(Some(limit));
                let kept_line = format!("trip kept: {kept}");
                assert_eq!(has(&set, &kept_line), stands, "{:?}", set.lines);
                assert_eq!(set.code, if stands { EXIT_TRIPWIRE } else { 0 });
                assert_eq!(session.kept().is_some(), stands);
                assert_eq!(
                    last(&set),
                    Some(format!("tripwire {limit}.00 can't tell: agent s1 has no files").as_str())
                );
            }
        }
    }

    /// #9795: a limit under the figures never replaces the record of an
    /// unpriced session, or an unreadable one, with a monetary trip; one the
    /// figures pass removes it, and whether the run may go on is the same.
    #[test]
    fn a_new_limit_does_not_hide_a_missing_price() {
        for kind in KINDS {
            for unpriced in [true, false] {
                let session = Session::new(kind, Some(2), DOLLARS_25);
                set_test_var(TRIPWIRE, "30");
                assert_eq!(session.checkpoint().code, 0);
                if unpriced {
                    session.unpriced_agent(true);
                    assert_eq!(session.checkpoint().code, EXIT_UNPRICED);
                } else {
                    let run = session.run();
                    run.write("tripped", "tripped 30.00 s1 5.00\n")
                        .expect("kept");
                }
                let kept = session.kept();
                let lower = session.set(Some("20"));
                assert_eq!(lower.code, EXIT_TRIPWIRE, "{:?}", lower.lines);
                assert_eq!(last(&lower), Some("tripwire 20.00 tripped s1 25.00"));
                assert_eq!(session.kept(), kept);
                let record = kept.expect("a record");
                assert!(has(&lower, &format!("trip kept: {}", record.trim_end())));
                let higher = session.set(Some("40"));
                assert_eq!(higher.code, 0, "{:?}", higher.lines);
                assert_eq!(session.kept(), None);
            }
        }
    }

    /// Acceptance 2: a wait and a checkpoint keeping their trips at once
    /// leave one whole line, the first one's.
    #[test]
    fn two_trips_at_once_keep_one_whole_line() {
        let session = Session::new(ForgeKind::GitHub, Some(2), DOLLARS_25);
        let dir = session.run().dir.clone();
        let lines = [
            format!("tripped 20.00 finished {}", "2".repeat(4000)),
            format!("tripped - unpriced: {}", "x".repeat(4000)),
        ];
        for _ in 0..50 {
            let _ = fs::remove_file(dir.join("tripped"));
            let barrier = Arc::new(Barrier::new(2));
            let handles: Vec<_> = lines
                .iter()
                .cloned()
                .map(|line| {
                    let barrier = Arc::clone(&barrier);
                    let run = Run { dir: dir.clone() };
                    std::thread::spawn(move || {
                        barrier.wait();
                        keep_trip(&run, &line)
                    })
                })
                .collect();
            for handle in handles {
                assert_eq!(handle.join().expect("thread"), Ok(()));
            }
            let kept = fs::read_to_string(dir.join("tripped")).expect("kept");
            assert!(
                lines.iter().any(|line| kept == format!("{line}\n")),
                "not one whole line: {} bytes",
                kept.len()
            );
        }
    }

    /// Acceptance 4: a limit that is no positive dollar amount changes
    /// nothing; `--set` before the first pricing prints the `limit` line
    /// alone; reading before the first pricing can't tell.
    #[test]
    fn a_refused_limit_changes_nothing() {
        let session = Session::new(ForgeKind::GitLab, Some(2), DOLLARS_25);
        let dir = session.in_loop();
        let read = session.set(None);
        assert_eq!(read.code, 1, "{:?}", read.lines);
        let once = session.set(Some("15"));
        assert_eq!(once.code, 0);
        assert_eq!(
            once.lines,
            [format!(
                "limit 15.00 set {}",
                dir.join("tripwire").display()
            )]
        );
        fs::remove_file(dir.join("tripwire")).expect("loop limit");
        fs::remove_file(session.run().dir.join("tripwire")).expect("run limit");
        assert_eq!(session.checkpoint().code, EXIT_TRIPWIRE);
        let kept = session.kept();
        for amount in ["0", "ten", ""] {
            let refused = session.set(Some(amount));
            assert_eq!(refused.code, 1, "{amount}: {:?}", refused.lines);
            assert!(!dir.join("tripwire").exists(), "{amount}");
            assert!(!session.run().dir.join("tripwire").exists(), "{amount}");
            assert_eq!(session.kept(), kept, "{amount}");
        }
    }

    /// Acceptance 9: `watch --tripped` over the limit ends on its time and
    /// on a hand-back, never with exit 3, and its figures grow.
    #[test]
    fn a_winding_down_wait_ends_on_its_time_or_a_hand_back() {
        for kind in KINDS {
            let session = Session::new(kind, Some(2), DOLLARS_25);
            let step = session.run().dir.join("steps/s1");
            fs::create_dir_all(&step).expect("step");
            session.run().write("running", "s1\n").expect("running");
            fs::write(
                step.join("deadline"),
                format!("{} 10\n", 1_000_000 + 100_000),
            )
            .expect("deadline");
            let first = session.wait(&settings(150), true);
            assert_eq!(
                (first.code, first.lines),
                (0, vec!["watch: waiting".to_owned()])
            );
            assert!(
                session.last_lines().starts_with("spend 75.00\n"),
                "{}",
                session.last_lines()
            );
            assert_eq!(session.checkpoint().code, EXIT_TRIPWIRE);
            assert!(
                session.costs().contains("\nspend 75.00\n"),
                "{}",
                session.costs()
            );
            session.owner("s1", DOLLARS_25 * 2);
            let second = session.wait(&settings(150), true);
            assert_eq!(second.code, 0, "{:?}", second.lines);
            assert!(
                session.last_lines().starts_with("spend 100.00\n"),
                "{}",
                session.last_lines()
            );
            assert_eq!(session.checkpoint().code, EXIT_TRIPWIRE);
            assert!(
                session.costs().contains("\nspend 100.00\n"),
                "{}",
                session.costs()
            );
            assert_eq!(session.kept().as_deref(), Some("tripped 20.00 s1 25.00\n"));
            fs::write(step.join("handback.md"), "step: s1\n").expect("hand-back");
            let back = session.wait(&settings(150), true);
            assert_eq!((back.code, back.lines), (0, vec!["handback s1".to_owned()]));
            // A plain wait ends on the trip.
            fs::remove_file(step.join("handback.md")).expect("hand-back");
            assert_eq!(session.wait(&settings(150), false).code, EXIT_TRIPWIRE);
        }
    }

    /// Acceptance 10: a wait prices at its start and then every
    /// `WATCH_SECONDS`: once in 10 seconds, three times in 150 (0, 60, 120).
    #[test]
    fn a_wait_prices_at_its_start_then_every_minute() {
        let session = Session::new(ForgeKind::GitHub, Some(2), 1000);
        for (seconds, times) in [(10, 1), (150, 3)] {
            PRICINGS.with(|count| count.set(0));
            let waited = session.wait(&settings(seconds), false);
            assert_eq!(waited.code, 0, "{:?}", waited.lines);
            assert_eq!(PRICINGS.with(std::cell::Cell::get), times, "{seconds} s");
        }
    }

    /// Acceptance 11: a reformat step counts in no average; one that fell
    /// back to an owner is an issue step and counts in `started` and
    /// `finished`.
    #[test]
    fn a_reformat_step_counts_only_once_it_fell_back() {
        let kinds = [StepKind::Issue, StepKind::Reformat, StepKind::Issue];
        let session = Session::with_steps(ForgeKind::GitHub, Some(2), 1000, &kinds);
        let mut table = session.run().table().expect("table");
        table.get_mut("s3").expect("s3").note = "reformat: no green CI".to_owned();
        session.run().save_table(&table).expect("table");
        let priced = session.checkpoint();
        assert!(has(&priced, "finished 2 -"), "{:?}", priced.lines);
        assert!(
            priced
                .lines
                .iter()
                .any(|line| line.starts_with("started 2 "))
        );
        let all = Session::new(ForgeKind::GitHub, Some(2), 1000).checkpoint();
        assert!(all.lines.iter().any(|line| line.starts_with("finished 3 ")));
        assert!(all.lines.iter().any(|line| line.starts_with("started 3 ")));
    }

    /// #9354 acceptance 3: the session agent's rows print on their own
    /// line and count toward no step, so a costly session agent with cheap
    /// steps does not trip, though the `started` average passes the limit.
    #[test]
    fn the_session_agents_rows_count_toward_no_step() {
        for kind in KINDS {
            let session = Session::new(kind, Some(2), DOLLARS_25 / 5);
            session.session_agent(DOLLARS_25 * 4);
            let priced = session.checkpoint();
            assert_eq!(priced.code, 0, "{:?}", priced.lines);
            assert!(has(&priced, "session 100.00"), "{:?}", priced.lines);
            assert!(has(&priced, "started 3 38.33"), "{:?}", priced.lines);
            assert!(has(&priced, "steps 3 s1 5.00"), "{:?}", priced.lines);
            assert!(has(&priced, "tripwire 20.00 ok"), "{:?}", priced.lines);
            assert!(session.costs().contains("\nsession 100.00\n"));
        }
    }

    /// Session 1 of two, priced: s1 costs 25.00 under its limit of 100;
    /// s2's owner 5.00 and two check calls of one key, 8.00 and 5.00.
    fn first_session(kind: ForgeKind) -> Session {
        let first = Session::new(kind, Some(2), DOLLARS_25 / 5);
        first.owner("s1", DOLLARS_25);
        first.session_agent(DOLLARS_25);
        first.run().write("tripwire", "100.00\n").expect("limit");
        let call = |minute: u32, output: u64| {
            format!(
                "s2\tcheck\t2\topus\t1\tclaude-opus-5-5\t0\t0\t0\t{output}\t0\t9\t2026-01-01T00:0{minute}:00Z\t2026-01-01T00:0{minute}:30Z\tok\t0\tmetered\n"
            )
        };
        let usage = format!(
            "{}\n{}{}",
            cli::USAGE_HEADER,
            call(3, 400_000),
            call(4, 250_000)
        );
        let dir = first.run().step_dir("s2").expect("step dir");
        fs::write(dir.join(cli::USAGE_FILE), usage).expect("usage rows");
        let priced = first.checkpoint();
        assert_eq!(priced.code, 0, "{:?}", priced.lines);
        assert!(has(&priced, "steps 3 s1 25.00"), "{:?}", priced.lines);
        first
    }

    /// Session 2, started through `start-run` after `first`, spending 3.00
    /// on s2 alone: what `start-run` printed, its run and its transcripts.
    fn second_session(first: &Session) -> (Outcome, Run, PathBuf) {
        first.world.claude_session("0b6fd1c2");
        let started = start_run(&StartRunArgs {
            scratch: first.world.scratch().join("second"),
            epic: first.epic.to_owned(),
            session: 2,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        })
        .expect("start-run");
        let dir = started.lines[0].strip_prefix("run ").expect("run line");
        let second = Run {
            dir: PathBuf::from(dir),
        };
        let transcripts = first.world.scratch().join("second transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("subagents");
        let calls = json!([{"type": "tool_use", "name": "Agent", "id": "t-s2"}]);
        fs::write(
            transcripts.join("subagents/agent-root.jsonl"),
            json!({"type": "assistant", "message": {"content": calls}}).to_string() + "\n",
        )
        .expect("session agent");
        fs::write(
            transcripts.join("subagents/agent-root.meta.json"),
            json!({"description": "session 2"}).to_string(),
        )
        .expect("meta");
        owner_in(&transcripts, "s2-again", "s2", 150_000);
        (started, second, transcripts)
    }

    fn price_second(first: &Session, second: &Run, transcripts: &Path) -> Outcome {
        block_on(checkpoint(
            first.world.dyn_forge(),
            second,
            Some(transcripts),
            false,
            false,
        ))
        .expect("checkpoint")
    }

    /// #9354 acceptance 1 and 2: each step's total is its own rows across
    /// sessions, each row once; the step that passes the limit trips the
    /// tripwire, named with its figure, while the others stay under. The
    /// second session starts through `start-run`, which carries the first
    /// one's rows; a step done in the first session over the limit is not
    /// judged, and a CLI call that shares its key with another decides.
    #[test]
    fn a_step_trips_on_its_own_cost_across_sessions() {
        for kind in KINDS {
            let first = first_session(kind);
            // The session's own comment is not carried.
            let (_, key) = first.run().session();
            let own = block_on(carry_costs(
                first.world.dyn_forge(),
                first.epic,
                first.run(),
                &key,
                None,
            ));
            assert_eq!(own, ["carried 0 rows of 0 sessions"]);
            // Session 2 carries session 1's step rows, not its session
            // agent's: s2 is 21.00 with both calls, 16.00 with one, and s1's
            // 25.00 is not judged.
            let (started, second, transcripts) = second_session(&first);
            assert!(
                has(&started, "carried 5 rows of 1 sessions"),
                "{:?}",
                started.lines
            );
            assert_eq!(second.read(CARRIED_PARTIAL_FILE), "");
            let tripped = price_second(&first, &second, &transcripts);
            assert_eq!(tripped.code, EXIT_TRIPWIRE, "{:?}", tripped.lines);
            assert!(has(&tripped, "steps 1 s2 21.00"), "{:?}", tripped.lines);
            assert!(has(&tripped, "tripwire 20.00 tripped s2 21.00"));
        }
    }

    /// Session `run`'s paid work of 12.00 on `@q1`, begun at `at`.
    fn work_on_q1(run: &Run, at: &str) {
        let dir = run.dir.join("steps/@q1");
        fs::create_dir_all(&dir).expect("work dir");
        let row = format!(
            "@q1\treview\t1\topus\t1\tclaude-opus-5-5\t0\t0\t0\t600000\t0\t9\t{at}:00Z\t{at}:30Z\tok\t0\tmetered\n"
        );
        let usage = format!("{}\n{row}", cli::USAGE_HEADER);
        fs::write(dir.join(cli::USAGE_FILE), usage).expect("usage rows");
    }

    /// #9782 acceptance 2: work of 12.00 in each of two sessions on `q1` is
    /// one item of 24.00, over the limit of 20.00, while the question is the
    /// same one, and two items under it when an earlier larch gave a second
    /// question that ref. A new question of the second session takes neither.
    /// It is so too when the first session's row lacks its first request's
    /// time: that session tells whose work it is.
    #[test]
    fn work_on_two_questions_of_one_ref_is_two_items() {
        let cases = [(true, true), (true, false), (false, true), (false, false)];
        for (kind, (continued, timed)) in KINDS
            .into_iter()
            .flat_map(|kind| cases.map(|case| (kind, case)))
        {
            let first = Session::new(kind, Some(2), DOLLARS_25 / 50);
            first.run().write("tripwire", "100.00\n").expect("limit");
            let ask = |run: &Run| {
                waiting_add(&WaitingAddArgs {
                    run: run.dir.clone(),
                    kind: "question".to_owned(),
                    reference: "-".to_owned(),
                    holds: "s2".to_owned(),
                    why: "Go on?".to_owned(),
                    lift: None,
                })
                .expect("asked")
                .lines
            };
            assert_eq!(ask(first.run()), ["waiting q1 added"]);
            work_on_q1(first.run(), "2027-01-01T00:03");
            let priced = first.checkpoint();
            assert_eq!(priced.code, 0, "{:?}", priced.lines);
            if !timed {
                let mut state = first.world.forge.state();
                let epic = state.issues.get_mut(first.epic).expect("epic");
                let row = "\t2027-01-01T00:03:00Z\t2027-01-01T00:03:30Z\t";
                let costs = epic.comments.iter_mut();
                let costs = costs.filter(|comment| comment.body.contains(row));
                let mut lacking = 0;
                for comment in costs {
                    comment.body = comment.body.replace(row, "\t-\t2027-01-01T00:03:30Z\t");
                    lacking += 1;
                }
                drop(state);
                assert_eq!(lacking, 1, "the row of @q1");
            }
            let (_, second, transcripts) = second_session(&first);
            let mut rows = second.waiting().expect("rows");
            assert_eq!(rows.len(), 1, "the epic lists q1");
            if !continued {
                // As version 60 numbered it in the second session.
                rows[0].since = "2027-02-01T00:00:00Z".to_owned();
                second.save_waiting(&rows).expect("asked again");
                block_on(carry_costs(
                    first.world.dyn_forge(),
                    first.epic,
                    &second,
                    &second.session().1,
                    None,
                ));
            }
            work_on_q1(&second, "2027-02-01T00:03");
            let priced = price_second(&first, &second, &transcripts);
            let tripped = has(&priced, "tripwire 20.00 tripped @q1 24.00");
            assert_eq!(tripped, continued, "{:?}", priced.lines);
            assert_eq!(priced.code == EXIT_TRIPWIRE, continued);
            second.save_waiting(&[]).expect("settled");
            assert_eq!(ask(&second), ["waiting q2 added"]);
        }
    }

    /// #9354: a carry made only in part, by a row that can't be read or a
    /// failed read, is kept in the run's mark and shown on the steps line.
    #[test]
    fn a_partial_carry_is_marked_on_the_steps_line() {
        for kind in KINDS {
            let first = first_session(kind);
            let (_, key) = first.run().session();
            let (_, second, transcripts) = second_session(&first);
            let header = larch_core::implement_epic::cost::AGENTS_HEADER;
            let mut copy = first.world.forge.state().issues[first.epic]
                .comments
                .iter()
                .find(|comment| {
                    comment
                        .body
                        .contains(&format!("implement-epic:costs:{key}"))
                })
                .cloned()
                .expect("costs comment");
            copy.id = "copy".to_owned();
            copy.body = copy.body.replace(&key, "20251230T000000Z").replacen(
                &format!("{header}\n"),
                &format!("{header}\nnot a row\n"),
                1,
            );
            first
                .world
                .forge
                .state()
                .issues
                .get_mut(first.epic)
                .expect("epic")
                .comments
                .push(copy);
            let carried = block_on(carry_costs(
                first.world.dyn_forge(),
                first.epic,
                &second,
                "20261231T000000Z",
                None,
            ));
            let rejected = "carried unread session 20251230T000000Z: 1 lines rejected";
            assert!(carried.contains(&rejected.to_owned()), "{carried:?}");
            assert_eq!(second.read(CARRIED_PARTIAL_FILE), format!("{rejected}\n"));
            let partial = price_second(&first, &second, &transcripts);
            assert!(
                has(&partial, "steps 1 s2 ≥ 21.00 partial"),
                "{:?}",
                partial.lines
            );
            // A failed read keeps the mark.
            first
                .world
                .forge
                .script_refusal("comments", FailureKind::Rejected, "down");
            let unread = block_on(carry_costs(
                first.world.dyn_forge(),
                first.epic,
                &second,
                "20261231T000000Z",
                None,
            ));
            assert_eq!(unread.len(), 1, "{unread:?}");
            assert!(unread[0].starts_with("carried unread "), "{unread:?}");
            assert_eq!(
                second.read(CARRIED_PARTIAL_FILE),
                format!("{}\n", unread[0])
            );
        }
    }

    /// #9354: an earlier session with a timeline and no costs comment (it
    /// stopped before a priced checkpoint) spent what no row shows, so the
    /// carry is marked partial.
    #[test]
    fn a_session_with_no_costs_comment_marks_the_carry_partial() {
        for kind in KINDS {
            let first = first_session(kind);
            let (_, key) = first.run().session();
            let (_, second, transcripts) = second_session(&first);
            let mut copy = first.world.forge.state().issues[first.epic]
                .comments
                .iter()
                .find(|comment| {
                    comment
                        .body
                        .contains(&format!("implement-epic:costs:{key}"))
                })
                .cloned()
                .expect("costs comment");
            copy.id = "timeline-only".to_owned();
            copy.body = larch_core::implement_epic::blocks::compose_comments(
                "timeline",
                "20251229T000000Z",
                "- 2025-12-29T00:00:00Z started\n",
            )
            .remove(0);
            first
                .world
                .forge
                .state()
                .issues
                .get_mut(first.epic)
                .expect("epic")
                .comments
                .push(copy);
            let carried = block_on(carry_costs(
                first.world.dyn_forge(),
                first.epic,
                &second,
                "20261231T000000Z",
                None,
            ));
            let missing = "carried unread session 20251229T000000Z: no costs comment";
            assert_eq!(
                carried,
                ["carried 5 rows of 1 sessions", missing],
                "{carried:?}"
            );
            assert_eq!(second.read(CARRIED_PARTIAL_FILE), format!("{missing}\n"));
            let partial = price_second(&first, &second, &transcripts);
            assert!(
                has(&partial, "steps 1 s2 ≥ 21.00 partial"),
                "{:?}",
                partial.lines
            );
        }
    }

    /// #9526: a carry made in part is session 2's fault alone. Once the
    /// session it lacked is recorded late, session 3 carries both whole.
    #[test]
    fn a_partial_carry_ends_once_the_missing_session_is_recorded() {
        for kind in KINDS {
            let first = first_session(kind);
            let (_, key) = first.run().session();
            let marker = format!("implement-epic:costs:{key}");
            let is_first = |comment: &Comment| comment.body.contains(&marker);
            // Session 1 has a timeline and no costs comment when 2 starts.
            let mut state = first.world.forge.state();
            let comments = &mut state.issues.get_mut(first.epic).expect("epic").comments;
            let late: Vec<Comment> = comments.iter().filter(|c| is_first(c)).cloned().collect();
            comments.retain(|comment| !is_first(comment));
            let mut timeline = comments.first().cloned().unwrap_or_else(|| Comment {
                id: "timeline".to_owned(),
                author: "run-bot".to_owned(),
                author_id: String::new(),
                trusted: true,
                body: String::new(),
                created_at: String::new(),
                system: false,
            });
            timeline.id = "timeline".to_owned();
            timeline.body = larch_core::implement_epic::blocks::compose_comments(
                "timeline",
                &key,
                "- 2026-01-01T00:00:00Z started\n",
            )
            .remove(0);
            comments.push(timeline);
            drop(state);
            assert_eq!(late.len(), 1);
            let (_, second, transcripts) = second_session(&first);
            let partial = price_second(&first, &second, &transcripts);
            assert!(
                partial.lines.iter().any(|line| line
                    == "missing carried costs of earlier sessions, carried only in part"),
                "{:?}",
                partial.lines
            );
            let mut state = first.world.forge.state();
            let comments = &mut state.issues.get_mut(first.epic).expect("epic").comments;
            comments.extend(late);
            drop(state);
            let third = Run {
                dir: first.world.scratch().join("third"),
            };
            fs::create_dir_all(&third.dir).expect("third");
            let carried = block_on(carry_costs(
                first.world.dyn_forge(),
                first.epic,
                &third,
                "20261231T000000Z",
                None,
            ));
            assert!(
                carried.len() == 1 && carried[0].ends_with(" of 2 sessions"),
                "{carried:?}"
            );
            assert_eq!(third.read(CARRIED_PARTIAL_FILE), "");
            let table = table_lines(&second, true).expect("table");
            assert!(!table[0].contains("carried only in part"), "{}", table[0]);
        }
    }

    /// Acceptance 12: protocol 1 keeps version 58's lines, an empty marker,
    /// no `loop` line, no kept lines, and no pricing after the marker.
    #[test]
    fn protocol_one_keeps_version_58s_tripwire() {
        for kind in KINDS {
            let session = Session::new(kind, None, DOLLARS_25);
            let priced = session.checkpoint();
            assert!(has(&priced, "tripwire 20.00 tripped finished 25.00"));
            assert!(!priced.lines.iter().any(|line| line.starts_with("loop ")));
            assert_eq!(session.kept(), None);
            // Version 58 waits a minute before its first pricing.
            let waited = session.wait(&settings(150), false);
            assert_eq!(waited.code, EXIT_TRIPWIRE, "{:?}", waited.lines);
            assert_eq!(session.kept().as_deref(), Some("\n"));
            PRICINGS.with(|count| count.set(0));
            assert_eq!(session.wait(&settings(150), false).code, 0);
            assert_eq!(PRICINGS.with(std::cell::Cell::get), 0);
            assert!(!session.run().dir.join("trip-lines").exists());
            let refused = tripwire_verb(&TripwireArgs {
                run: session.run().dir.clone(),
                set: Some("40".to_owned()),
            });
            assert!(refused.is_err());
            assert!(!Path::new(&session.run().dir.join("tripwire")).exists());
        }
    }

    /// #9374: under test no `implement-epic` setting comes from the process
    /// environment, so an operator's `LARCH_IMPLEMENT_EPIC_TRIPWIRE=50` leaves
    /// these tests on the default limit; other variables still pass through.
    #[test]
    fn the_process_environment_sets_no_setting_under_test() {
        assert_eq!(from_process(TRIPWIRE, || Some("50")), None);
        // #9491: nor the installed larch, which a test run as its job is given.
        assert_eq!(
            from_process("CLAUDE_PLUGIN_ROOT", || Some("/x/larch/58.1.2")),
            None
        );
        assert_eq!(from_process("HOME", || Some("/home/x")), Some("/home/x"));
        assert_eq!(env(TRIPWIRE), None);
        assert_eq!(
            Run::settings().map(|settings| settings.tripwire_cents),
            Ok(None)
        );
    }
}
