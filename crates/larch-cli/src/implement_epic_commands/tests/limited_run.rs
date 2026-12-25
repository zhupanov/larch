//! A limited run (`--limit <n>`, #9161) on both fake forges: `loop-start`'s
//! `limit` and `first` files, `start-run`'s count read back from the state
//! block, what `step start` counts, the state block's limit line, `next`
//! across two sessions, and `loop-end` at `limit` and at a stop before it.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod limited_run_tests {
    use super::super::loop_ledger::loop_ledger_tests::{Loop, value};
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{
        COUNTED_FILE, CheckpointArgs, LIMIT_FILE, Run, RunArgs, StartRunArgs, StepArgs,
        allowance::{COUNTED_COPY, LIMIT_BEFORE, check_issued, keep, open},
        checkpoint::checkpoint_verb,
        ledger::{FIRST, RUN_TSV, read_pairs, resume_tail},
        recording::StateLock,
        steps,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        limit::{LIMIT_NOTE, RunLimit, StateLimit},
        ops::Op,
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
            let (run, _) = looped.run_limited(1, &id, Some(&limit));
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
            let (run, _) = looped.run_limited(3, &id, Some(&limit));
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
            let looped = Loop::new(kind);
            let printed = start_limited(&looped, "1").expect("loop-start");
            let id = value(&printed, "id").to_owned();
            let limit = value(&printed, "limit").to_owned();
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
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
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
        world.run.write(COUNTED_FILE, "").expect("counted");
        world
    }

    fn counted(world: &World) -> Vec<String> {
        let kept = world.run.allowance().expect("allowance");
        kept.expect("limited").counted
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
            assert_eq!(counted(&world), ["a", "rf", "sk"]);
            op(&world, "give-up", "a");
            op(&world, "give-up", "sk");
            assert_eq!(counted(&world), ["a", "rf", "sk"], "the count stays");
            op(&world, "start", "a");
            assert_eq!(counted(&world), ["a", "rf", "sk"], "counted once");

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
            world.run.write_counted("").expect("counted");
            assert!(!show(&world).iter().any(|line| line.starts_with("Limit: ")));
            op(&world, "start", "sk");
            assert_eq!(read(&world.run.dir, COUNTED_FILE), "");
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

    /// The stop's one line for a limit that can't be established: its reason,
    /// and no command.
    fn assert_unknown(ended: &[String], why: &str) {
        let line = ended.last().expect("a line");
        assert!(
            line.starts_with("unknown\tremaining limit unknown: "),
            "{ended:?}"
        );
        assert!(line.contains(why), "{ended:?}");
        assert!(
            !ended.iter().any(|line| line.contains("/implement-epic ")),
            "{ended:?}"
        );
    }

    fn assert_exhausted(ended: &[String], n: usize) {
        let line = ended.last().expect("a line");
        let wanted = format!("exhausted\tthe allowance of {n} steps is exhausted: ");
        assert!(line.starts_with(&wanted), "{ended:?}");
        assert!(
            !ended.iter().any(|line| line.contains("/implement-epic ")),
            "{ended:?}"
        );
    }

    /// Acceptance 11: `--limit <left>` on a stop and on a second break that
    /// finds its session's own run, whatever the hand-back names (#9781); no
    /// command for another limit's run or none left.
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

            // Naming an earlier session's run: its own is found.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (earlier, _) = limited_session(&looped, 4, &printed, &["a"]);
            broken_naming(&looped, 4, &earlier);
            looped.end();
            let printed = looped.start();
            limited_session(&looped, 5, &printed, &["a"]);
            broken_naming(&looped, 5, &earlier);
            assert_eq!(looped.end()[1], format!("{resume} --limit 1"));

            // Its own run, but of another limit: what is left is unknown.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (run, _) = limited_session(&looped, 6, &printed, &["a"]);
            broken_naming(&looped, 6, &run);
            looped.end();
            let printed = looped.start();
            let (own, _) = limited_session(&looped, 7, &printed, &["a"]);
            let tsv = read(&own, RUN_TSV).replace(value(&printed, "limit"), "2/20250101T000000Z");
            fs::write(own.join(RUN_TSV), tsv).expect("another limit");
            broken_naming(&looped, 7, &own);
            assert_unknown(&looped.end(), "run.tsv does not say 2/");

            // None left: no command.
            let printed = start_limited(&looped, "2").expect("loop-start");
            let (run, file) = limited_session(&looped, 8, &printed, &["a", "b"]);
            looped.hand_back(8, "tripwire", &run, &file, "none");
            let ended = looped.end();
            assert_exhausted(&ended, 2);
        }
    }

    // ---- what is left, through read failures and breaks (#9781) ---------

    /// The epic's description with `names` still to do, and no limit line.
    pub(in crate::implement_epic_commands::tests) fn plan(
        kind: ForgeKind,
        looped: &Loop,
        names: &[&str],
    ) {
        let steps = (4..)
            .zip(names)
            .map(|(number, name)| issue_step(kind, name, number, StepState::Todo))
            .collect();
        looped
            .world
            .forge
            .state()
            .issues
            .get_mut(looped.epic)
            .expect("epic")
            .body = state_body(steps, None);
    }

    /// Session `n`'s run, by the `limit` and `id` its `loop-start` printed.
    pub(in crate::implement_epic_commands::tests) fn begin(
        looped: &Loop,
        n: u32,
        printed: &[String],
    ) -> (Run, Vec<String>) {
        let limit = value(printed, "limit");
        let limit = (limit != "none").then_some(limit);
        let (dir, printed) = looped.run_limited(n, value(printed, "id"), limit);
        (Run { dir }, printed)
    }

    fn start(run: &Run, name: &str) -> Result<(), String> {
        let lock = StateLock::take(run, name)?;
        steps::step_local(run, &lock, name, &Op::Start).map(drop)
    }

    fn next(run: &Run) -> Vec<String> {
        lines(steps::next(run))
    }

    /// Neither `next` nor a direct start admits `b`, for a reason that names
    /// `why`; `a`, under way, still goes on.
    fn assert_closed(run: &Run, why: &str) {
        let pass = next(run);
        let said = pass
            .iter()
            .find(|line| line.starts_with("remaining limit unknown: "));
        assert!(
            said.is_some_and(|line| line.contains(why)),
            "{why}: {pass:?}"
        );
        assert!(
            !pass.iter().any(|line| line.starts_with("start b")),
            "{pass:?}"
        );
        let refused = start(run, "b").expect_err("refused");
        assert!(refused.contains("remaining limit unknown: "), "{refused}");
        start(run, "a").expect("a goes on");
    }

    /// Acceptance 1: with one start spent, a `limit` or `counted` that is
    /// missing, empty, malformed, unreadable or contradicted admits nothing.
    #[test]
    fn a_limit_or_count_that_cannot_be_read_admits_no_start() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            plan(kind, &looped, &["a", "b", "c"]);
            let printed = start_limited(&looped, "1").expect("loop-start");
            let limit = value(&printed, "limit").to_owned();
            let (run, _) = begin(&looped, 1, &printed);
            start(&run, "a").expect("a");
            let full = start(&run, "b").expect_err("no room");
            assert!(full.contains("the limit of 1 steps has no room"), "{full}");
            assert_eq!(next(&run), ["start a issue", "go"]);

            for (dir, name) in [
                (run.dir.clone(), LIMIT_FILE),
                (run.dir.clone(), COUNTED_FILE),
                (looped.dir(), LIMIT_FILE),
            ] {
                let path = dir.join(name);
                let kept = fs::read(&path).expect("kept");
                fs::remove_file(&path).expect("missing");
                assert_closed(&run, name);
                fs::create_dir(&path).expect("unreadable");
                assert_closed(&run, name);
                fs::remove_dir(&path).expect("restored");
                for text in [&b""[..], b"no / step\n", b"\xff\n"] {
                    fs::write(&path, text).expect("damaged");
                    assert_closed(&run, name);
                }
                fs::write(&path, kept).expect("restored");
                assert_eq!(next(&run), ["start a issue", "go"], "{name} restored");
            }

            // Both of the run's files gone: its `run.tsv` still says it is limited.
            fs::remove_file(run.dir.join(LIMIT_FILE)).expect("limit");
            fs::remove_file(run.dir.join(COUNTED_FILE)).expect("counted");
            assert_closed(&run, RUN_TSV);

            // The loop's next start refuses, and a new allowance goes on.
            fs::write(looped.dir().join("session-1.md"), "junk\n").expect("junk");
            looped.end();
            fs::write(looped.dir().join(LIMIT_FILE), "2\n").expect("invalid");
            let refused = looped.start_limited(&looped.scratch(), Some("2"), &[], None, None);
            let refused = refused.expect_err("invalid limit");
            assert!(refused.contains("remaining limit unknown: "), "{refused}");
            let again = start_limited(&looped, "4").expect("a new allowance");
            assert_ne!(value(&again, "limit"), limit);
            let (run, _) = begin(&looped, 2, &again);
            start(&run, "b").expect("room under the new allowance");
        }
    }

    /// Acceptance 2 and 3: starts no checkpoint saved are found again by the
    /// next session, count once, and two missing hand-backs keep the rest.
    #[test]
    fn two_missing_hand_backs_keep_what_is_left() {
        for kind in KINDS {
            for (n, tail) in [("5", Some(3)), ("2", None)] {
                let looped = Loop::new(kind);
                plan(kind, &looped, &["a", "b", "c"]);
                let printed = start_limited(&looped, n).expect("loop-start");
                let (first, _) = begin(&looped, 1, &printed);
                start(&first, "a").expect("a");
                start(&first, "a").expect("a again");
                start(&first, "b").expect("b");
                assert!(looped.end()[0].starts_with("start\tbroken\t"));

                let printed = looped.start();
                let (second, said) = begin(&looped, 2, &printed);
                assert!(
                    said.contains(&format!("limit\t{n} steps, 2 started")),
                    "{said:?}"
                );
                // The epic still has `a` to do: it is counted already.
                start(&second, "a").expect("a");
                assert_eq!(read(&second.dir, COUNTED_FILE), "a\nb\n");
                let ended = looped.end();
                assert!(ended[0].starts_with("stop\tbroken\t"), "{ended:?}");
                if let Some(left) = tail {
                    let resume = format!("resume\t/implement-epic {} --limit {left}", looped.epic);
                    assert_eq!(ended[1], resume);
                } else {
                    assert_exhausted(&ended, 2);
                }
            }
        }
    }

    /// Acceptance 2: with the evidence gone, no command is offered, a session
    /// starts nothing fresh, and the evidence restored gives the count back.
    #[test]
    fn a_run_that_is_gone_leaves_the_limit_unknown() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            plan(kind, &looped, &["a", "b"]);
            let printed = start_limited(&looped, "5").expect("loop-start");
            let (first, _) = begin(&looped, 1, &printed);
            start(&first, "a").expect("a");
            looped.end();
            let away = first.dir.with_file_name("away");
            fs::rename(&first.dir, &away).expect("gone");

            let printed = looped.start();
            let (second, said) = begin(&looped, 2, &printed);
            assert!(
                said.iter()
                    .any(|line| line.starts_with("remaining limit unknown: ")),
                "{said:?}"
            );
            let pass = next(&second);
            assert!(
                !pass.iter().any(|line| line.starts_with("start ")),
                "{pass:?}"
            );
            start(&second, "b").expect_err("nothing fresh starts");
            assert_unknown(&looped.end(), "is gone");
            let kept = read(&looped.dir(), "resume");
            assert!(kept.ends_with(" --limit <a new allowance>\n"), "{kept}");

            fs::rename(&away, &first.dir).expect("restored");
            assert!(looped.end()[1].ends_with(" --limit 4"));
        }
    }

    /// A session that broke before its `start-run` spent nothing, and a loop
    /// an earlier release began, with no `issued-<n>`, goes by its runs.
    #[test]
    fn a_session_with_no_run_and_an_older_loop_keep_their_count() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            plan(kind, &looped, &["a", "b"]);
            let printed = start_limited(&looped, "5").expect("loop-start");
            looped.end();
            let second = looped.start();
            assert_eq!(value(&second, "limit"), value(&printed, "limit"));
            let (run, said) = begin(&looped, 2, &second);
            assert!(
                said.contains(&"limit\t5 steps, 0 started".to_owned()),
                "{said:?}"
            );
            start(&run, "a").expect("a");
            assert!(looped.end()[1].ends_with(" --limit 4"));

            for n in [1, 2] {
                fs::remove_file(looped.dir().join(format!("issued-{n}"))).expect("older");
            }
            // Session 1 left neither a run nor a record of whether it had one.
            assert_unknown(&looped.end(), "session 1 left no run");
            assert!(run.allowance().expect("allowance").is_some());
        }
    }

    /// Acceptance 3: a deliberately unlimited loop stays so through breaks,
    /// and `start-run` takes only the limit its session was issued.
    #[test]
    fn an_unlimited_run_stays_unlimited() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            plan(kind, &looped, &["a", "b"]);
            let printed = looped.start();
            let (run, _) = begin(&looped, 1, &printed);
            assert_eq!(next(&run), ["start a issue", "start b issue", "go"]);
            start(&run, "a").expect("a");
            looped.end();
            begin(&looped, 2, &looped.start());
            assert_eq!(
                looped.end()[1],
                format!("resume\t/implement-epic {}", looped.epic)
            );
            let refused = check_issued(
                &looped.dir(),
                2,
                RunLimit::parse("1/20260102T030405Z").ok().as_ref(),
            );
            assert!(refused.expect_err("not issued").contains("the limit none"));
        }
    }

    pub(in crate::implement_epic_commands::tests) fn checkpoint(run: &Run) {
        let verb = checkpoint_verb(&CheckpointArgs {
            run: run.dir.clone(),
            transcripts: None,
            late: false,
            epic_closed: false,
            note: None,
        });
        verb.expect("checkpoint");
    }

    pub(in crate::implement_epic_commands::tests) fn body(looped: &Loop) -> String {
        looped.world.forge.state().issues[looped.epic].body.clone()
    }

    /// A loop of `--limit <n>` over `a`, `b` and `c`, each with its issue,
    /// and what its `loop-start` printed.
    fn limited_loop(kind: ForgeKind, n: &str) -> (Loop, Vec<String>) {
        let looped = Loop::new(kind);
        for number in 4..7 {
            let issue = format!("{}#{number}", names(kind).app);
            looped.world.forge.add_issue(&issue, "Leaf", "A leaf.\n");
        }
        plan(kind, &looped, &["a", "b", "c"]);
        let printed = start_limited(&looped, n).expect("loop-start");
        (looped, printed)
    }

    /// The end of session `n` of `run` with `verdict`.
    fn stop(looped: &Loop, n: u32, run: &Run, verdict: &str) -> Vec<String> {
        let file = run.dir.join("continue.md");
        let steps = run.dir.join("steps");
        let under_way = ["a", "b"].map(|name| steps.join(name).display().to_string());
        let text = CONTINUATION.replacen('x', &under_way.join(" "), 1);
        fs::write(&file, text).expect("continuation");
        looped.hand_back(n, verdict, &run.dir, &file.display().to_string(), "none");
        looped.end()
    }

    /// An emptied `counted` stays unknown past the checkpoint that saves its
    /// step as `doing`, and a repeated start heals a copy cut short.
    #[test]
    fn an_emptied_count_stays_unknown_across_a_checkpoint() {
        for kind in KINDS {
            for saved in [true, false] {
                let (looped, printed) = limited_loop(kind, "2");
                let (run, _) = begin(&looped, 1, &printed);
                start(&run, "a").expect("a");
                assert_eq!(read(&run.dir, COUNTED_COPY), "a\n");
                if saved {
                    checkpoint(&run);
                }
                run.write(COUNTED_FILE, "").expect("emptied");
                checkpoint(&run);
                assert_eq!(body(&looped).contains("; started: a\n"), saved);
                assert_closed(&run, "lacks a, which counted-copy holds");
                assert_unknown(&stop(&looped, 1, &run, "blocked"), "lacks a");
            }
        }
    }

    /// The same with no state block yet, and for a counted skill step whose
    /// agent never ran, given up to `todo`.
    #[test]
    fn a_count_lost_before_the_first_state_block_or_after_a_give_up_is_unknown() {
        for kind in KINDS {
            let world = counting_world(kind);
            op(&world, "start", "a");
            op(&world, "start", "sk");
            op(&world, "give-up", "sk");
            assert_eq!(counted(&world), ["a", "sk"]);
            assert!(!world.run.dir.join("epic.md").exists());
            for (list, lost) in [("", "a"), ("a\n", "sk")] {
                world.run.write(COUNTED_FILE, list).expect("cut short");
                let why = world.run.allowance().expect_err("unknown");
                assert!(why.starts_with("remaining limit unknown: "), "{why}");
                assert!(why.contains(&format!("lacks {lost}, ")), "{why}");
                let pass = next(&world.run);
                assert!(pass.contains(&why), "{pass:?}");
                assert!(!pass.contains(&"start sk skill".to_owned()), "{pass:?}");
                start(&world.run, "sk").expect_err("refused");
            }
            // A start cut short between the two records is no loss.
            world.run.write(COUNTED_FILE, "a\nsk\n").expect("restored");
            world.run.write(COUNTED_COPY, "a\n").expect("cut short");
            start(&world.run, "sk").expect("again");
            assert_eq!(read(&world.run.dir, COUNTED_COPY), "a\nsk\n");
        }
    }

    /// A session's run keeps what it inherited before its first start, and
    /// only the newest run of the loop's last session starts anything fresh.
    #[test]
    fn an_inherited_count_and_a_superseded_run_admit_no_start() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "2");
            let (first, _) = begin(&looped, 1, &printed);
            start(&first, "a").expect("a");
            // A second `start-run` of the session replaces the first.
            let (second, said) = begin(&looped, 1, &printed);
            assert!(said.contains(&"limit\t2 steps, 1 started".to_owned()));
            assert_closed(&first, "is not session 1's newest run");
            looped.end();
            let printed = looped.start();
            assert_closed_fresh(&second, "session 1, which is not the loop's last");
            let (third, _) = begin(&looped, 2, &printed);
            third.write(COUNTED_FILE, "").expect("emptied");
            assert_closed_fresh(&third, "lacks a, which counted-copy holds");
            third.write(COUNTED_FILE, "a\n").expect("restored");
            start(&third, "b").expect("room for one more");
            assert_exhausted(&looped.end(), 2);
        }
    }

    /// Neither `next` nor a direct start admits a fresh step of `run`, in
    /// which nothing is under way.
    fn assert_closed_fresh(run: &Run, why: &str) {
        let pass = next(run);
        assert!(pass.iter().any(|line| line.contains(why)), "{pass:?}");
        assert!(
            !pass.iter().any(|line| line.starts_with("start ")),
            "{pass:?}"
        );
        let refused = start(run, "b").expect_err("refused");
        assert!(refused.contains(why), "{refused}");
    }

    /// A loop of an earlier release whose last session began no run is
    /// checked against its newest run; a `--limit` given to that last session
    /// stands.
    #[test]
    fn an_older_loops_lost_limit_is_not_unlimited() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "2");
            let (first, _) = begin(&looped, 1, &printed);
            start(&first, "a").expect("a");
            stop(&looped, 1, &first, "next");
            looped.start();
            for n in [1, 2] {
                fs::remove_file(looped.dir().join(format!("issued-{n}"))).expect("older");
            }
            let path = looped.dir().join(LIMIT_FILE);
            let limit = fs::read(&path).expect("limit");
            fs::remove_file(&path).expect("lost");
            looped.end();
            let start_bare = || looped.start_limited(&looped.scratch(), Some("2"), &[], None, None);
            let refused = start_bare().expect_err("lost");
            assert!(refused.contains("session 1 was issued 2/"), "{refused}");
            fs::write(&path, limit).expect("restored");
            assert!(value(&start_bare().expect("goes on"), "limit").starts_with("2/"));

            // Session 4's own `--limit`, which began no run.
            let printed = start_limited(&looped, "5").expect("a new allowance");
            fs::remove_file(looped.dir().join("issued-4")).expect("older");
            looped.end();
            let on = looped.start();
            assert_eq!(value(&on, "limit"), value(&printed, "limit"));
        }
    }

    /// A session whose id does not start with a start time is not left out.
    #[test]
    fn a_malformed_session_id_leaves_the_limit_unknown() {
        for kind in KINDS {
            for bad in ["x", "00000000-0000-0000"] {
                let (looped, printed) = limited_loop(kind, "3");
                let (first, _) = begin(&looped, 1, &printed);
                start(&first, "a").expect("a");
                stop(&looped, 1, &first, "next");
                let id = value(&printed, "id");
                let printed = looped.start();
                let rows = looped.dir().join("sessions.tsv");
                let text = fs::read_to_string(&rows).expect("ledger");
                fs::write(&rows, text.replace(id, bad)).expect("damaged");
                let (_, said) = begin(&looped, 2, &printed);
                let why = format!("session 1's id `{bad}` does not start with");
                assert!(said.iter().any(|line| line.contains(&why)), "{said:?}");
            }
        }
    }

    /// A `limit` hand-back is a stop when the count can't be established.
    #[test]
    fn a_limit_hand_back_with_the_count_lost_is_a_stop() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "1");
            let (run, _) = begin(&looped, 1, &printed);
            start(&run, "a").expect("a");
            fs::remove_file(run.dir.join(COUNTED_FILE)).expect("lost");
            let ended = stop(&looped, 1, &run, "limit");
            assert_eq!(ended[0], "stop\tlimit\ta reason");
            assert_eq!(ended.len(), 2, "{ended:?}");
            assert_unknown(&ended, "counted is missing");
            let [_, left] = resume_tail(&looped.dir(), looped.epic, None);
            assert_eq!(left, " --limit <a new allowance>");

            run.write(COUNTED_FILE, "a\n").expect("restored");
            let ended = looped.end();
            assert_eq!(ended[0], "limit\t1\ta reason");
            assert!(ended[1].starts_with("resume\t"), "{ended:?}");
            let [_, left] = resume_tail(&looped.dir(), looped.epic, None);
            assert_eq!(left, "");
        }
    }

    /// A saved limit line of the same start and another count, or a malformed
    /// one, leaves the limit unknown, and a checkpoint keeps it as it stands.
    #[test]
    fn a_contradicted_or_malformed_limit_line_is_unknown_and_kept() {
        for kind in KINDS {
            for (from, to, why) in [
                ("Limit: 2 steps", "Limit: 9 steps", "limit is 9/"),
                ("Limit: 2 steps", "Limit: two steps", "is malformed"),
                ("; started: a", "", "is malformed"),
            ] {
                let (looped, printed) = limited_loop(kind, "2");
                let (run, _) = begin(&looped, 1, &printed);
                start(&run, "a").expect("a");
                checkpoint(&run);
                let damaged = body(&looped).replace(from, to);
                assert_ne!(damaged, body(&looped));
                let line = damaged
                    .lines()
                    .find(|line| line.starts_with("Limit: "))
                    .expect("limit line")
                    .to_owned();
                run.write("epic.md", &damaged).expect("epic.md");
                looped
                    .world
                    .forge
                    .state()
                    .issues
                    .get_mut(looped.epic)
                    .expect("epic")
                    .body = damaged;
                assert_closed(&run, why);
                checkpoint(&run);
                let kept = body(&looped);
                assert!(kept.contains(&format!("{line}\n{LIMIT_NOTE}\n")), "{kept}");
                assert_eq!(kept.matches(LIMIT_NOTE).count(), 1);
                assert_closed(&run, why);
                assert_unknown(&stop(&looped, 1, &run, "blocked"), why);
            }
        }
    }

    fn set_body(looped: &Loop, body: String) {
        let mut state = looped.world.forge.state();
        state.issues.get_mut(looped.epic).expect("epic").body = body;
    }

    /// The limit line of a description.
    fn limit_line(body: &str) -> &str {
        body.lines()
            .find(|line| line.starts_with("Limit: "))
            .expect("limit line")
    }

    /// A start under way in the run a second `start-run` replaces is counted:
    /// the replacement is recorded first, then waits for that start.
    #[test]
    fn a_start_under_way_while_its_run_is_replaced_counts() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "1");
            let (first, _) = begin(&looped, 1, &printed);
            let old = Run {
                dir: first.dir.clone(),
            };
            let record = looped.dir().join("issued-1");
            // `a`'s start passed its checks and holds the lock.
            let lock = StateLock::take(&old, "a").expect("lock");
            let under_way = std::thread::spawn(move || {
                let recorded = || {
                    let text = fs::read_to_string(&record).unwrap_or_default();
                    text.matches("run\t").count() == 2
                };
                let replaced = (0..1000).any(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    recorded()
                });
                old.write_counted("a\n").expect("counted");
                drop(lock);
                replaced
            });
            let (second, said) = begin(&looped, 1, &printed);
            assert!(under_way.join().expect("start"), "recorded before it reads");
            assert!(
                said.contains(&"limit\t1 steps, 1 started".to_owned()),
                "{said:?}"
            );
            let refused = start(&first, "b").expect_err("replaced");
            assert!(refused.contains("newest run"), "{refused}");
            let refused = start(&second, "b").expect_err("no room");
            assert!(refused.contains("has no room"), "{refused}");
        }
    }

    /// A `start-run` that dies once recorded starts nothing, and the next one
    /// goes on with the whole count.
    #[test]
    fn a_start_run_cut_short_before_its_count_lets_the_next_go_on() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "2");
            let (first, _) = begin(&looped, 1, &printed);
            start(&first, "a").expect("a");
            let (second, _) = begin(&looped, 1, &printed);
            let limit = RunLimit::parse(value(&printed, "limit")).expect("limit");
            fs::remove_file(second.dir.join(LIMIT_BEFORE)).expect("cut short");
            open(&second, &limit).expect("cut short");
            assert_closed_fresh(&second, "did not finish its count");
            assert_closed(&first, "newest run");
            let (third, said) = begin(&looped, 1, &printed);
            assert!(
                said.contains(&"limit\t2 steps, 1 started".to_owned()),
                "{said:?}"
            );
            start(&third, "b").expect("room for one more");
        }
    }

    /// `start-run`'s count cut short at either of its two records leaves the
    /// run unfinished, and the next one goes on with the whole count.
    #[test]
    fn a_first_count_cut_short_between_its_records_lets_the_next_go_on() {
        for kind in KINDS {
            for cut in [COUNTED_COPY, COUNTED_FILE] {
                let (looped, printed) = limited_loop(kind, "2");
                let (first, _) = begin(&looped, 1, &printed);
                start(&first, "a").expect("a");
                let (second, _) = begin(&looped, 1, &printed);
                let limit = RunLimit::parse(value(&printed, "limit")).expect("limit");
                open(&second, &limit).expect("begun again");
                let unfinished = read(&second.dir, cut);
                let path = second.dir.join(cut);
                // A directory in the record's place stops the write of it.
                fs::remove_file(&path).expect("away");
                fs::create_dir(&path).expect("in the way");
                let args = StartRunArgs {
                    scratch: looped.scratch(),
                    epic: looped.epic.to_owned(),
                    session: 1,
                    protocol: 2,
                    transcript: None,
                    session_id: None,
                    loop_dir: Some(looped.dir()),
                    limit: None,
                };
                keep(&second, &limit, &args, &body(&looped)).expect_err("cut short");
                fs::remove_dir(&path).expect("cleared");
                fs::write(&path, unfinished).expect("as the kill left it");

                assert_closed_fresh(&second, "did not finish its count");
                let (third, said) = begin(&looped, 1, &printed);
                assert!(
                    said.contains(&"limit\t2 steps, 1 started".to_owned()),
                    "{cut}: {said:?}"
                );
                start(&third, "b").expect("room for one more");
                assert_exhausted(&stop(&looped, 1, &third, "blocked"), 2);
            }
        }
    }

    /// A second `start-run` of a session whose run is gone takes another
    /// name, so the lost run is still missed, until it is back.
    #[test]
    fn a_run_made_after_its_sessions_run_is_gone_does_not_stand_for_it() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "1");
            let (first, _) = begin(&looped, 1, &printed);
            start(&first, "a").expect("a");
            let away = first.dir.with_file_name("away");
            fs::rename(&first.dir, &away).expect("gone");
            let (second, said) = begin(&looped, 1, &printed);
            assert_ne!(second.dir, first.dir);
            let why = format!("session 1's run {} is gone", first.dir.display());
            assert!(said.iter().any(|line| line.contains(&why)), "{said:?}");
            assert_closed_fresh(&second, &why);
            assert_unknown(&stop(&looped, 1, &second, "blocked"), &why);

            fs::rename(&away, &first.dir).expect("restored");
            let (third, said) = begin(&looped, 1, &printed);
            assert!(
                said.contains(&"limit\t1 steps, 1 started".to_owned()),
                "{said:?}"
            );
            let refused = start(&third, "b").expect_err("no room");
            assert!(refused.contains("has no room"), "{refused}");
        }
    }

    /// With `limit-before` lost after a checkpoint, a damaged limit line is
    /// not taken as older: it is kept, and the limit is unknown.
    #[test]
    fn a_lost_limit_before_does_not_make_damage_older() {
        for kind in KINDS {
            for (from, to) in [
                ("Limit: 2 steps", "Limit: two steps"),
                (" steps from 2", " steps from 1"),
            ] {
                let (looped, printed) = limited_loop(kind, "2");
                let (run, _) = begin(&looped, 1, &printed);
                start(&run, "a").expect("a");
                checkpoint(&run);
                fs::remove_file(run.dir.join(LIMIT_BEFORE)).expect("lost");
                assert!(run.allowance().is_ok(), "the run's own line stands");
                let sound = body(&looped);
                let damaged = sound.replace(from, to);
                assert_ne!(damaged, sound);
                set_body(&looped, damaged.clone());
                checkpoint(&run);
                assert_eq!(limit_line(&body(&looped)), limit_line(&damaged));
                assert_closed(&run, "limit-before is missing");
                assert_unknown(
                    &stop(&looped, 1, &run, "blocked"),
                    "limit-before is missing",
                );

                set_body(&looped, sound);
                checkpoint(&run);
                assert!(looped.end()[1].ends_with(" --limit 1"));
            }
        }
    }

    /// Without `limit-before`, a line from before the allowance is still
    /// older for a run that did not finish its count and for an earlier
    /// release's run that saved no line; a finished count lost the record.
    #[test]
    fn a_run_without_limit_before_is_told_by_its_count() {
        for kind in KINDS {
            let (looped, printed) = limited_loop(kind, "2");
            let older = StateLimit {
                limit: RunLimit::parse("7/20250101T000000Z").expect("limit"),
                started: vec!["c".to_owned()],
            };
            let steps = vec![issue_step(kind, "b", 5, StepState::Todo)];
            set_body(&looped, state_body(steps, Some(older)));
            let (cut, _) = begin(&looped, 1, &printed);
            let limit = RunLimit::parse(value(&printed, "limit")).expect("limit");
            open(&cut, &limit).expect("cut short");
            fs::remove_file(cut.dir.join(LIMIT_BEFORE)).expect("cut short");
            let (run, said) = begin(&looped, 1, &printed);
            assert!(
                said.contains(&"limit\t2 steps, 0 started".to_owned()),
                "{said:?}"
            );
            assert!(run.allowance().is_ok());

            fs::remove_file(run.dir.join(LIMIT_BEFORE)).expect("lost");
            assert_closed_fresh(&run, "limit-before is missing");
            fs::remove_file(run.dir.join(COUNTED_COPY)).expect("older release");
            assert!(run.allowance().is_ok());
            run.write("checkpointed", "x\n").expect("saved its own");
            assert_closed_fresh(&run, "limit is 7/");
        }
    }

    /// Damage to the limit line on the forge alone is kept by the checkpoint,
    /// and the run's later readings and `loop-end` see it.
    #[test]
    fn a_limit_line_damaged_on_the_forge_alone_is_kept_and_unknown() {
        for kind in KINDS {
            for (from, to, why) in [
                ("Limit: 2 steps", "Limit: 9 steps", "limit is 9/"),
                ("Limit: 2 steps", "Limit: two steps", "is malformed"),
                (" steps from 2", " steps from 1", "limit is 2/1"),
                ("; started: a", "; started: a, c", "lacks c"),
            ] {
                let (looped, printed) = limited_loop(kind, "2");
                let (run, _) = begin(&looped, 1, &printed);
                start(&run, "a").expect("a");
                checkpoint(&run);
                let sound = body(&looped);
                let damaged = sound.replace(from, to);
                assert_ne!(damaged, sound);
                set_body(&looped, damaged.clone());
                assert!(run.allowance().is_ok(), "the run's own copy is sound");
                checkpoint(&run);
                assert_eq!(limit_line(&body(&looped)), limit_line(&damaged));
                assert_closed(&run, why);
                assert_unknown(&stop(&looped, 1, &run, "blocked"), why);

                // The line put back, the next checkpoint ends the doubt.
                set_body(&looped, sound);
                checkpoint(&run);
                assert!(looped.end()[1].ends_with(" --limit 1"));
            }
        }
    }

    /// A malformed limit line and a malformed session id from before a new
    /// `--limit` do not count against it, over a broken session too; the same
    /// damage once the allowance saved its own line does.
    #[test]
    fn a_new_limit_recovers_from_older_damage() {
        for kind in KINDS {
            for line in ["Limit: two steps", "Limit: 7 steps"] {
                let (looped, printed) = limited_loop(kind, "2");
                let (run, _) = begin(&looped, 1, &printed);
                start(&run, "a").expect("a");
                checkpoint(&run);
                let damaged = body(&looped).replace("Limit: 2 steps", line);
                set_body(&looped, damaged.clone());
                checkpoint(&run);
                assert_unknown(&stop(&looped, 1, &run, "blocked"), "limit");
                let rows = looped.dir().join("sessions.tsv");
                let text = fs::read_to_string(&rows).expect("ledger");
                fs::write(&rows, text.replace(value(&printed, "id"), "x")).expect("damaged");

                let printed = start_limited(&looped, "3").expect("a new allowance");
                let (broken, said) = begin(&looped, 2, &printed);
                assert!(
                    said.contains(&"limit\t3 steps, 0 started".to_owned()),
                    "{said:?}"
                );
                start(&broken, "b").expect("a fresh step");
                assert!(looped.end()[0].starts_with("start\tbroken\t"));
                let printed = looped.start();
                let (run, said) = begin(&looped, 3, &printed);
                assert!(
                    said.contains(&"limit\t3 steps, 1 started".to_owned()),
                    "{said:?}"
                );
                start(&run, "c").expect("another");
                checkpoint(&run);
                let own = RunLimit::parse(value(&printed, "limit")).expect("limit");
                assert_eq!(
                    limit_line(&body(&looped)),
                    format!("Limit: 3 steps from {}; started: b, c", own.since)
                );
                assert!(run.allowance().is_ok());

                // The older line back again is no longer older damage.
                set_body(&looped, damaged);
                assert_unknown(&stop(&looped, 3, &run, "blocked"), "limit");
                checkpoint(&run);
                assert!(run.allowance().is_err());
            }
        }
    }
}
