//! A limited run (`--limit <n>`, #9161) on both fake forges: `loop-start`'s
//! `limit` and `first` files, `start-run`'s count read back from the state
//! block, what `step start` counts, the state block's limit line, `next`
//! across two sessions, and `loop-end` at `limit` and at a stop before it.
#[cfg(test)]
mod limited_run_tests {
    use super::super::loop_ledger::loop_ledger_tests::{Loop, value};
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{
        COUNTED_FILE, LIMIT_FILE, RunArgs, StepArgs,
        ledger::{FIRST, RUN_TSV, read_pairs},
        steps,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        limit::{LIMIT_NOTE, RunLimit, StateLimit},
        table::{StateTable, Step, StepKind, StepState, parse_list},
    };
    use std::{fs, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const CONTINUATION: &str =
        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    /// `loop-start --limit <value>` in the loop's scratch, under protocol 2.
    fn start_limited(looped: &Loop, limit: &str) -> Result<Vec<String>, String> {
        looped.start_limited(&looped.scratch(), Some("2"), &[], None, Some(limit))
    }

    // ---- loop-start ------------------------------------------------------

    /// Acceptance 1: malformed counts, and `--limit` with protocol 1 asked
    /// for, which is refused as removed (#9212).
    #[test]
    fn a_limit_that_is_no_count_or_under_protocol_one_is_refused() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            for bad in ["0", "02", "two"] {
                assert_eq!(
                    start_limited(&looped, bad),
                    Err(format!(
                        "--limit is {bad}: want a number of steps, 1 or more"
                    ))
                );
            }
            let refused = looped
                .start_limited(&looped.scratch(), Some("1"), &[], None, Some("2"))
                .expect_err("protocol 1");
            assert!(
                refused.starts_with("protocol 1 was removed in larch "),
                "{refused}"
            );
            assert!(!looped.dir().exists(), "nothing was written");
        }
    }

    /// Acceptance 2: the `limit` and `first` files, kept while the loop goes
    /// on, gone once it ended; a new `--limit` makes a new one.
    #[test]
    fn the_loop_keeps_its_limit_while_it_goes_on() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let dir = looped.dir();
            let printed = start_limited(&looped, "2").expect("loop-start");
            let id = value(&printed, "id").to_owned();
            let limit = format!("2/{}", &id[..16]);
            assert_eq!(value(&printed, "limit"), limit);
            assert_eq!(read(&dir, LIMIT_FILE), format!("{limit}\n"));
            assert_eq!(read(&dir, FIRST), "1\n");
            let brief = read(&dir, "session-1-brief.md");
            assert!(brief.contains(&format!("limit {limit};")), "{brief}");

            // A `next`, then a first break: the loop goes on, its limit kept.
            let run = looped.run(1, &id);
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(1, "next", &run, &file.display().to_string(), "none");
            looped.end();
            let second = looped.start();
            assert_eq!(value(&second, "limit"), limit);
            fs::write(dir.join("session-2.md"), "junk\n").expect("junk");
            assert_eq!(looped.end()[0].split('\t').nth(1), Some("broken"));
            let third = looped.start();
            assert_eq!(value(&third, "limit"), limit);
            assert_eq!(read(&dir, FIRST), "1\n", "the first session stays");

            // The loop ends at its limit; a start without one has none.
            let id = value(&third, "id").to_owned();
            let run = looped.run(3, &id);
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(3, "limit", &run, &file.display().to_string(), "none");
            assert_eq!(looped.end()[0], "limit\t2\ta reason");
            let fourth = looped.start();
            assert_eq!(value(&fourth, "limit"), "none");
            assert!(!dir.join(LIMIT_FILE).exists());
            assert_eq!(read(&dir, FIRST), "4\n");

            // A new `--limit` starts a new limited run at its own session.
            let fifth = start_limited(&looped, "5").expect("loop-start");
            let limit = format!("5/{}", &value(&fifth, "id")[..16]);
            assert_eq!(value(&fifth, "limit"), limit);
            assert_eq!(read(&dir, LIMIT_FILE), format!("{limit}\n"));
            assert_eq!(read(&dir, FIRST), "5\n");
        }
    }

    // ---- start-run ---------------------------------------------------------

    /// The epic's body with a protocol-2 state block of `steps` and `kept`.
    fn state_body(steps: Vec<Step>, kept: Option<StateLimit>) -> String {
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        let state = DurableState {
            table,
            limit: kept,
            ..DurableState::default()
        };
        blocks::write_block(
            "Plan.\n",
            "state",
            Some(&blocks::render_state_for(&state, 2)),
        )
        .expect("state block")
    }

    fn issue_step(kind: ForgeKind, name: &str, number: u32, state: StepState) -> Step {
        let n = names(kind);
        let mut step = Step::new(name, StepKind::Issue, Some(&format!("{}#{number}", n.app)));
        step.state = state;
        step
    }

    /// Acceptance 3 and 8: `start-run` reads the counted steps of the same
    /// `<since>` back from the state block, none for another; `run.tsv`
    /// holds `limit` and `agent`; the next pass starts none past `n`.
    #[test]
    fn start_run_reads_the_count_of_its_own_limit_back() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let printed = start_limited(&looped, "1").expect("loop-start");
            let id = value(&printed, "id").to_owned();
            let limit = value(&printed, "limit").to_owned();
            let since = RunLimit::parse(&limit).expect("limit").since;
            let kept = |since: &str| StateLimit {
                limit: RunLimit::parse(&format!("1/{since}")).expect("limit"),
                started: vec!["s4".to_owned()],
            };
            let steps = || {
                vec![
                    issue_step(kind, "s4", 4, StepState::Doing),
                    issue_step(kind, "s5", 5, StepState::Todo),
                ]
            };
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .body = state_body(steps(), Some(kept(&since)));
            let (run, printed) = looped.run_limited(1, &id, Some(&limit));
            assert!(
                printed.contains(&"limit\t1 steps, 1 started".to_owned()),
                "{printed:?}"
            );
            assert_eq!(parse_list(&read(&run, COUNTED_FILE)), ["s4"]);
            let pairs = read_pairs(&run.join(RUN_TSV));
            assert_eq!(pairs.get("limit"), Some(&limit));
            assert_eq!(pairs.get("agent"), Some(&"session 1".to_owned()));
            assert_eq!(
                lines(steps::next(&crate::implement_epic_commands::Run {
                    dir: run
                })),
                ["start s4 issue", "go"],
                "s4 goes on uncounted again; s5 would pass the limit"
            );

            // Another `<since>` counts nothing.
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .body = state_body(steps(), Some(kept("20250101T000000Z")));
            let (run, printed) = looped.run_limited(1, &id, Some(&limit));
            assert!(
                printed.contains(&"limit\t1 steps, 0 started".to_owned()),
                "{printed:?}"
            );
            assert_eq!(parse_list(&read(&run, COUNTED_FILE)), Vec::<String>::new());

            // A run with no limit writes none of it.
            let (run, printed) = looped.run_limited(1, &id, None);
            assert!(!printed.iter().any(|line| line.starts_with("limit")));
            assert!(!run.join(LIMIT_FILE).exists());
            assert!(!read_pairs(&run.join(RUN_TSV)).contains_key("limit"));
        }
    }

    // ---- step start and the state line --------------------------------------

    fn op(world: &World, operation: &str, step: &str) {
        lines(steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: operation.to_owned(),
            step: step.to_owned(),
            argument: None,
        }));
    }

    /// A protocol-2 run of an issue step `a`, `d` (under way), a chore, a
    /// reformat and a skill step, each with its child issue.
    fn counting_world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world.run.write("protocol", "2\n").expect("protocol");
        let mut steps = Vec::new();
        for (number, (name, kind)) in (1..).zip([
            ("a", StepKind::Issue),
            ("d", StepKind::Issue),
            ("ch", StepKind::Chore),
            ("rf", StepKind::Reformat),
            ("sk", StepKind::Skill),
        ]) {
            let issue = format!("{}#{number}", n.app);
            world
                .forge
                .add_issue(&issue, &format!("Leaf {name}"), "A leaf.\n");
            steps.push(Step::new(name, kind, Some(&issue)));
        }
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        world.run.save_table(&table).expect("table");
        op(&world, "start", "d");
        world
            .run
            .write(LIMIT_FILE, "9/20260102T030405Z\n")
            .expect("limit");
        world
    }

    fn show(world: &World) -> Vec<String> {
        lines(steps::show(&RunArgs {
            run: world.run.dir.clone(),
        }))
    }

    /// Acceptance 4 and 9: what `step start` counts; a step given up keeps
    /// its count and counts once when started again; the state block's line.
    #[test]
    fn step_start_counts_a_step_started_from_todo_once() {
        for kind in KINDS {
            let world = counting_world(kind);
            for name in ["a", "d", "ch", "rf", "sk"] {
                op(&world, "start", name);
            }
            assert_eq!(world.run.counted(), ["a", "rf", "sk"]);
            op(&world, "give-up", "a");
            op(&world, "give-up", "sk");
            assert_eq!(world.run.counted(), ["a", "rf", "sk"], "the count stays");
            op(&world, "start", "a");
            assert_eq!(world.run.counted(), ["a", "rf", "sk"], "counted once");

            let shown = show(&world);
            let at = shown
                .iter()
                .position(|line| line.starts_with("Limit: "))
                .expect("limit line");
            assert_eq!(
                shown[at],
                "Limit: 9 steps from 20260102T030405Z; started: a, rf, sk"
            );
            assert_eq!(shown[at + 1], LIMIT_NOTE);
            let table = shown
                .iter()
                .position(|line| line == "```state.tsv")
                .expect("table");
            assert!(at < table, "the line comes before the tables");

            // A run with no limit shows no line, and counts nothing.
            fs::remove_file(world.run.dir.join(LIMIT_FILE)).expect("no limit");
            assert!(!show(&world).iter().any(|line| line.starts_with("Limit: ")));
            world.run.write(COUNTED_FILE, "").expect("counted");
            op(&world, "start", "sk");
            assert_eq!(world.run.counted(), Vec::<String>::new());
        }
    }

    // ---- loop-end --------------------------------------------------------

    /// A limited loop's session `n`: its id, and its run, with `counted`
    /// counted and a continuation file.
    fn limited_session(
        looped: &Loop,
        n: u32,
        printed: &[String],
        counted: &[&str],
    ) -> (std::path::PathBuf, String) {
        let id = value(printed, "id").to_owned();
        let limit = value(printed, "limit").to_owned();
        let (run, _) = looped.run_limited(n, &id, Some(&limit));
        let list: Vec<String> = counted.iter().map(|name| (*name).to_owned()).collect();
        fs::write(
            run.join(COUNTED_FILE),
            larch_core::implement_epic::table::render_list(&list),
        )
        .expect("counted");
        let file = run.join("continue.md");
        fs::write(&file, CONTINUATION).expect("continuation");
        (run, file.display().to_string())
    }

    /// Acceptance 10: `loop-end` at `limit`: its line, a resume line with no
    /// `--limit`, the table, the verdict recorded; `limit` in a loop with
    /// none is broken.
    #[test]
    fn loop_end_at_limit_prints_the_limit_the_resume_line_and_the_table() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let printed = start_limited(&looped, "2").expect("loop-start");
            let first = value(&printed, "id").to_owned();
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(looped.epic)
                .expect("epic")
                .body = state_body(
                vec![
                    issue_step(kind, "s4", 4, StepState::Done),
                    issue_step(kind, "s5", 5, StepState::Done),
                ],
                None,
            );
            let (run, file) = limited_session(&looped, 1, &printed, &["s4", "s5"]);
            looped.hand_back(1, "limit", &run, &file, "none");
            let ended = looped.end();
            assert_eq!(ended[0], "limit\t2\ta reason");
            assert!(
                ended[1].starts_with(&format!("resume\t/implement-epic {}", looped.epic)),
                "{ended:?}"
            );
            assert!(!ended[1].contains("--limit"), "{ended:?}");
            assert!(
                ended[2].starts_with(&format!(
                    "Each step's cost, over the limited run's sessions from {first}"
                )),
                "{ended:?}"
            );
            assert!(
                ended.iter().skip(3).any(|line| line.starts_with("s4")),
                "{ended:?}"
            );
            let rows = fs::read_to_string(looped.dir().join("sessions.tsv")).expect("ledger");
            assert!(
                rows.lines()
                    .last()
                    .is_some_and(|row| row.contains("\tlimit\t"))
            );

            // A hand-back whose run has no state: the why-none line.
            let printed = start_limited(&looped, "1").expect("loop-start");
            let (run, file) = limited_session(&looped, 2, &printed, &["s4"]);
            fs::remove_file(run.join("state.tsv")).expect("no state");
            looped.hand_back(2, "limit", &run, &file, "none");
            let ended = looped.end();
            assert_eq!(
                ended[2],
                format!("Each step's cost: none, {} has no state", run.display())
            );

            // `limit` in a loop with none.
            let printed = looped.start();
            assert_eq!(value(&printed, "limit"), "none");
            let id = value(&printed, "id").to_owned();
            let run = looped.run(3, &id);
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            looped.hand_back(3, "limit", &run, &file.display().to_string(), "none");
            assert_eq!(
                looped.end(),
                ["start\tbroken\tverdict limit, and the run has no limit"]
            );
        }
    }

    /// The hand-back of session `n` that names `run` but parses as nothing.
    fn broken_naming(looped: &Loop, n: u32, run: &Path) {
        fs::write(
            looped.dir().join(format!("session-{n}.md")),
            format!("session: {n}\nverdict: bogus\nrun: {}\n", run.display()),
        )
        .expect("hand-back");
    }

    /// Acceptance 11: `--limit <left>` on a stop and on a second break that
    /// names its own run; none for another limit's run, an earlier
    /// session's, or none left.
    #[test]
    fn a_stop_before_the_limit_names_what_is_left() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let resume = format!("resume\t/implement-epic {}", looped.epic);

            let printed = start_limited(&looped, "2").expect("loop-start");
            let (run, file) = limited_session(&looped, 1, &printed, &["a"]);
            looped.hand_back(1, "blocked", &run, &file, "none");
            let ended = looped.end();
            assert_eq!(ended[0], "stop\tblocked\ta reason");
            assert!(ended[1].starts_with(&resume), "{ended:?}");
            assert!(ended[1].ends_with(" --limit 1"), "{ended:?}");

            // A second break naming its own run.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (earlier, _) = limited_session(&looped, 2, &printed, &["a"]);
            broken_naming(&looped, 2, &earlier);
            looped.end();
            let printed = looped.start();
            let (own, _) = limited_session(&looped, 3, &printed, &["a"]);
            broken_naming(&looped, 3, &own);
            assert_eq!(looped.end()[1], format!("{resume} --limit 1"));

            // Naming an earlier session's run: no `--limit`.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (earlier, _) = limited_session(&looped, 4, &printed, &["a"]);
            broken_naming(&looped, 4, &earlier);
            looped.end();
            let printed = looped.start();
            limited_session(&looped, 5, &printed, &["a"]);
            broken_naming(&looped, 5, &earlier);
            assert_eq!(looped.end()[1], resume);

            // Its own run, but of another limit: no `--limit`.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (run, _) = limited_session(&looped, 6, &printed, &["a"]);
            broken_naming(&looped, 6, &run);
            looped.end();
            let printed = looped.start();
            let (own, _) = limited_session(&looped, 7, &printed, &["a"]);
            let tsv = read(&own, RUN_TSV).replace(value(&printed, "limit"), "2/20250101T000000Z");
            fs::write(own.join(RUN_TSV), tsv).expect("another limit");
            broken_naming(&looped, 7, &own);
            assert_eq!(looped.end()[1], resume);

            // None left: no `--limit`.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (run, file) = limited_session(&looped, 8, &printed, &["a", "b"]);
            looped.hand_back(8, "tripwire", &run, &file, "none");
            let ended = looped.end();
            assert!(
                ended
                    .iter()
                    .any(|line| line.starts_with(&resume) && !line.contains("--limit")),
                "{ended:?}"
            );
        }
    }
}
