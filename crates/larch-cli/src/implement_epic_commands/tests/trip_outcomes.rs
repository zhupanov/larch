//! A spending stop's explanation and the invocation's one terminal command
//! (#9795), on both fake forges: each kind of trip priced by a checkpoint
//! and explained by the end, a trip beside a failed restoration and across a
//! restart, and every way an invocation ends.
#[cfg(test)]
mod trip_outcomes_tests {
    use super::super::{
        block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, finished, value},
        names,
    };
    use crate::implement_epic_commands::{
        COUNTED_FILE, CheckpointArgs, Outcome, Run, StartRunArgs, WaitingAddArgs,
        binding::Pace,
        bindings::set_test_var,
        checkpoint::{checkpoint, checkpoint_verb, start_run},
        granting::give,
        looping::record_answer,
        steps::waiting_add,
        watching::{EXIT_TRIPWIRE, EXIT_UNPRICED},
    };
    use larch_core::implement_epic::{
        cost::cli,
        forge::{ForgeKind, RunForge as _},
        ledger::parse_ledger,
        table::{StateTable, Step, StepKind, StepState, render_list},
    };
    use larch_test_support::CallHook;
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const OPUS: &str = "claude-opus-5-5";
    /// Output tokens of Opus that cost a dollar.
    const DOLLAR: u64 = 50_000;

    /// `loop-end`'s lines, its `terminal` line among them.
    fn end(looped: &Loop, cancel: bool) -> Vec<String> {
        looped.end_as(cancel).expect("loop-end")
    }

    /// The commands of the `terminal` lines of `printed`.
    fn terminals(printed: &[String]) -> Vec<&str> {
        printed
            .iter()
            .filter_map(|line| line.strip_prefix("terminal\t"))
            .collect()
    }

    /// The keys of the lines between the first and the `resume` line.
    fn said(printed: &[String]) -> Vec<&str> {
        printed[1..]
            .iter()
            .map(|line| line.split('\t').next().expect("key"))
            .take_while(|key| *key != "resume")
            .collect()
    }

    /// Start session `n` and its run, under a limit of 20 dollars.
    fn begin(looped: &Loop, n: u32) -> PathBuf {
        set_test_var("LARCH_IMPLEMENT_EPIC_TRIPWIRE", "20");
        let id = value(&looped.start(), "id").to_owned();
        looped.run(n, &id)
    }

    /// End session `n` of `run`: `verdict` with its `why`.
    fn hand_back(looped: &Loop, n: u32, run: &Path, verdict: &str, why: &str) -> String {
        let file = run.join("continue.md");
        let text = format!(
            "#### Where the run stands\n{}/steps/@q1\n#### First\nx\n#### Instructions\nx\n",
            run.display()
        );
        fs::write(&file, text).expect("continuation");
        let file = file.display().to_string();
        looped.hand_back(n, verdict, run, &file, "none");
        let path = looped.dir().join(format!("session-{n}.md"));
        let text = fs::read_to_string(&path).expect("hand-back");
        fs::write(path, text.replace("why: a reason", &format!("why: {why}"))).expect("why");
        file
    }

    /// Price `run` at a checkpoint: the session agent and `agents`, each a
    /// step, its role's word, a model and dollars.
    fn price(
        looped: &Loop,
        run: &Path,
        steps: &[(&str, StepKind)],
        agents: &[(&str, &str, &str, u64)],
        session: u64,
    ) -> Outcome {
        let run = Run::open(run).expect("run");
        let table = steps
            .iter()
            .map(|(name, kind)| Step::new(name, *kind, None));
        run.save_table(&StateTable::new(table.collect()))
            .expect("table");
        let names: Vec<String> = steps.iter().map(|(name, _)| (*name).to_owned()).collect();
        for file in ["started", "finished"] {
            run.write(file, &render_list(&names)).expect(file);
        }
        let n = run.session().0;
        let transcripts = run.dir.join("transcripts");
        let subagents = transcripts.join("subagents");
        fs::create_dir_all(&subagents).expect("subagents");
        let write = |id: &str, model: &str, dollars: u64, calls: Vec<serde_json::Value>, meta| {
            let id = format!("agent-{id}-{n}");
            let request = json!({"type": "assistant", "timestamp": format!("2026-01-0{n}T00:01:00Z"), "message": {
                "id": format!("m-{id}"), "model": model, "content": calls,
                "usage": {"input_tokens": 0, "output_tokens": dollars * DOLLAR},
            }});
            fs::write(
                subagents.join(format!("{id}.jsonl")),
                format!("{request}\n"),
            )
            .expect("agent");
            fs::write(subagents.join(format!("{id}.meta.json")), meta).expect("meta");
        };
        let calls = agents.iter().map(
            |(step, ..)| json!({"type": "tool_use", "name": "Agent", "id": format!("t-{step}")}),
        );
        let root = json!({"description": format!("session {n}")}).to_string();
        write("root", OPUS, session, calls.collect(), root);
        for (step, role, model, dollars) in agents {
            let meta =
                json!({"description": format!("{step} {role}"), "toolUseId": format!("t-{step}")});
            write(step, model, *dollars, Vec::new(), meta.to_string());
        }
        let forge = looped.world.dyn_forge();
        block_on(checkpoint(forge, &run, Some(&transcripts), false, false)).expect("checkpoint")
    }

    /// The end of a session `n` that tripped, one terminal command, a failure.
    fn tripped(looped: &Loop, n: u32, run: &Path) -> Vec<String> {
        hand_back(looped, n, run, "tripwire", "it tripped");
        let printed = end(looped, false);
        assert_eq!(printed[0], "stop\ttripwire\tit tripped");
        assert_eq!(terminals(&printed), ["lifecycle-failure"], "{printed:?}");
        printed
    }

    /// Acceptance 1: a child's total carried across two sessions, a work's
    /// total and the skills average trip each alone, and each is named.
    #[test]
    fn each_kind_of_trip_is_named() {
        let issue = [("s1", StepKind::Issue)];
        for kind in KINDS {
            // Neither session's own cost of s1 passes the limit; their sum does.
            let looped = Loop::new(kind);
            let run = begin(&looped, 1);
            let own = |dollars| [("s1", "own", OPUS, dollars)];
            assert_eq!(price(&looped, &run, &issue, &own(15), 0).code, 0);
            hand_back(&looped, 1, &run, "next", "go on");
            assert!(end(&looped, false)[0].starts_with("start\t"));
            let run = begin(&looped, 2);
            let priced = price(&looped, &run, &issue, &own(12), 0);
            assert_eq!(priced.code, EXIT_TRIPWIRE, "{:?}", priced.lines);
            // Later prices and another verdict leave the cause as it was.
            fs::write(run.join("trip-lines"), "tripwire 20.00 tripped s9 99.00\n").expect("later");
            let printed = tripped(&looped, 2, &run);
            assert_eq!(said(&printed), ["tripped", "explained", "raise"]);
            assert_eq!(printed[1], "tripped\t20.00\ts1\t27.00");
            assert!(
                printed[2].starts_with("explained\tchild step s1 cost ")
                    && printed[2].contains("$27.00 in total across the run's sessions"),
                "{printed:?}"
            );

            let looped = Loop::new(kind);
            let run = begin(&looped, 1);
            let work = run.join("steps/@q1");
            fs::create_dir_all(&work).expect("work");
            let tokens = 24 * DOLLAR;
            let row = format!(
                "{}\n@q1\treview\t1\topus\t1\t{OPUS}\t0\t0\t0\t{tokens}\t0\t9\t2027-01-01T00:03:00Z\t2027-01-01T00:03:30Z\tok\t0\tmetered\n",
                cli::USAGE_HEADER
            );
            fs::write(work.join(cli::USAGE_FILE), row).expect("usage");
            let priced = price(&looped, &run, &issue, &own(1), 0);
            assert_eq!(priced.code, EXIT_TRIPWIRE, "{:?}", priced.lines);
            let printed = tripped(&looped, 1, &run);
            assert_eq!(printed[1], "tripped\t20.00\t@q1\t24.00");
            assert!(printed[2].starts_with("explained\twork item @q1 cost "));

            let looped = Loop::new(kind);
            let run = begin(&looped, 1);
            let skill = [("s1", "skill", OPUS, 75)];
            let priced = price(&looped, &run, &[("s1", StepKind::Skill)], &skill, 0);
            assert_eq!(priced.code, EXIT_TRIPWIRE, "{:?}", priced.lines);
            let printed = tripped(&looped, 1, &run);
            assert_eq!(printed[1], "tripped\t20.00\tskills\t25.00");
            assert!(printed[2].contains("average cost of this session's skill steps"));
        }
    }

    /// Acceptance 1: both display averages are over the limit, and nothing
    /// trips.
    #[test]
    fn a_display_average_trips_nothing() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let run = begin(&looped, 1);
            let agents = [
                ("s1", "own", OPUS, 19),
                ("s2", "own", OPUS, 19),
                ("s3", "skill", OPUS, 59),
            ];
            let steps = [
                ("s1", StepKind::Issue),
                ("s2", StepKind::Issue),
                ("s3", StepKind::Skill),
            ];
            let priced = price(&looped, &run, &steps, &agents, 72);
            assert_eq!(priced.code, 0, "{:?}", priced.lines);
            for line in ["finished 3 32.33", "started 3 36.66"] {
                let printed = priced.lines.iter().any(|said| said == line);
                assert!(printed, "{:?}", priced.lines);
            }
            hand_back(&looped, 1, &run, "blocked", "a reason");
            assert_eq!(said(&end(&looped, false)), Vec::<&str>::new());
        }
    }

    /// Acceptance 2 and 4: a pricing failure offers no limit. A restore that
    /// failed at the start comes before the trip, and a restart keeps both.
    #[test]
    fn a_failed_restoration_and_a_trip_are_both_told_across_a_restart() {
        let issue = [("s1", StepKind::Issue)];
        for (kind, model) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, OPUS), (kind, "claude-mystery-1")])
        {
            let looped = Loop::new(kind);
            let state = looped.break_restore();
            let run = begin(&looped, 1);
            let priced = price(&looped, &run, &issue, &[("s1", "own", model, 25)], 0);
            let trip = if model == OPUS {
                assert_eq!(priced.code, EXIT_TRIPWIRE, "{:?}", priced.lines);
                vec!["tripped", "explained", "raise"]
            } else {
                assert_eq!(priced.code, EXIT_UNPRICED, "{:?}", priced.lines);
                vec!["tripped", "explained"]
            };
            let both = [vec!["approvals", "restore"], trip.clone()].concat();
            let why = format!("failed: approvals failed {}", state.display());
            hand_back(&looped, 1, &run, "blocked", &why);
            let first = end(&looped, false);
            assert_eq!(said(&first), both, "{first:?}");
            assert!(first[1].starts_with(&format!("approvals\tfailed {}: ", state.display())));
            assert_eq!(
                first[2],
                "restore\t'/p/scripts/larch.sh' implement-epic approvals restore"
            );
            if model != OPUS {
                assert!(first[3].starts_with("tripped\t-\tunpriced: "), "{first:?}");
                assert!(first[4].contains(model), "{first:?}");
            }
            assert_eq!(terminals(&first), ["lifecycle-failure"]);

            // The next session, stopped by the same restore, tells both again.
            let run = begin(&looped, 2);
            hand_back(&looped, 2, &run, "blocked", &why);
            let second = end(&looped, false);
            assert_eq!(second[1..=both.len()], first[1..=both.len()]);
            assert_eq!(terminals(&second), ["lifecycle-failure"]);

            // Once restored, neither is told of a session that kept neither.
            fs::remove_file(&state).expect("repaired");
            let run = begin(&looped, 3);
            hand_back(&looped, 3, &run, "blocked", "a reason");
            assert_eq!(said(&end(&looped, false)), Vec::<&str>::new());
        }
    }

    /// Ask a question in `run`.
    fn ask(run: &Path) {
        let step = Step::new("s1", StepKind::Issue, None);
        Run::open(run)
            .and_then(|run| run.save_table(&StateTable::new(vec![step])))
            .expect("table");
        lines(waiting_add(&WaitingAddArgs {
            run: run.to_path_buf(),
            kind: "question".to_owned(),
            reference: "-".to_owned(),
            holds: "s1".to_owned(),
            why: "Go on?".to_owned(),
            lift: None,
        }));
    }

    fn text(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_default()
    }

    /// While approvals are left lifted no question is asked, so the driver
    /// starts no session on an answer; the question waits for the next loop.
    #[test]
    fn a_question_waits_while_approvals_are_left_lifted() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let state = looped.break_restore();
            let run = begin(&looped, 1);
            ask(&run);
            // The hand-back need not say so: the run's own record does.
            hand_back(&looped, 1, &run, "blocked", "a reason");
            let printed = end(&looped, false);
            assert_eq!(printed[0], "stop\tblocked\ta reason");
            assert_eq!(said(&printed), ["approvals", "restore"], "{printed:?}");
            assert!(printed[3].starts_with("resume\t"), "{printed:?}");
            assert_eq!(terminals(&printed), ["lifecycle-failure"]);
            assert!(text(&looped.dir().join("asked.tsv")).contains("Go on?"));
            // An answer given all the same does not make the loop go on.
            let loop_id = text(&looped.dir().join("loop"));
            record_answer(&looped.dir(), "q1", "go ahead", None, &Pace::fake(0)).expect("answer");
            give_refused(&looped);
            fs::remove_file(state).expect("repaired");
            let started = looped.start();
            assert_ne!(text(&looped.dir().join("loop")), loop_id, "a new loop");
            let answers = text(Path::new(value(&started, "answers")));
            assert!(answers.contains("Go on?"), "{answers}");
            assert!(answers.contains("go ahead"), "{answers}");
        }
    }

    /// A question that no checkpoint published and the end held back is never
    /// lost: with no answer it is listed in the resumed loop's run, also after
    /// a session that ended before its own run or checkpoint, and then asked.
    #[test]
    fn an_unanswered_question_held_back_is_asked_after_a_restart() {
        for (kind, cancel) in KINDS
            .into_iter()
            .flat_map(|k| [false, true].map(|c| (k, c)))
        {
            let looped = Loop::new(kind);
            let state = looped.break_restore();
            let run = begin(&looped, 1);
            ask(&run);
            hand_back(&looped, 1, &run, "blocked", "a reason");
            let printed = end(&looped, cancel);
            assert!(printed[0].starts_with("stop\t"), "{printed:?}");
            assert!(!printed.iter().any(|line| line.starts_with("question\t")));
            fs::remove_file(state).expect("repaired");
            // A session that ends with no run, then one with no checkpoint.
            looped.start();
            end(&looped, false);
            let asked = text(&run.join("waiting.tsv"));
            assert!(asked.contains("Go on?"), "{asked}");
            let second = begin(&looped, 3);
            assert_eq!(text(&second.join("waiting.tsv")), asked);
            end(&looped, false);
            let third = begin(&looped, 4);
            assert_eq!(text(&third.join("waiting.tsv")), asked);
            hand_back(&looped, 4, &third, "blocked", "a reason");
            let printed = end(&looped, false);
            assert_eq!(printed[0], "ask\tblocked\ta reason");
            assert_eq!(printed[1], "question\tq1\ts1\tGo on?");
            // Published, it is the epic's: gone from there, it is settled.
            let run = Run::open(&third).expect("run");
            let forge = looped.world.dyn_forge();
            block_on(checkpoint(forge, &run, None, false, false)).expect("checkpoint");
            let mut epic = looped.world.forge.state();
            let body = &mut epic.issues.get_mut(looped.epic).expect("epic").body;
            assert!(body.contains("Go on?"), "{body}");
            "Plan.\n".clone_into(body);
            drop(epic);
            let fourth = begin(&looped, 5);
            assert_eq!(text(&fourth.join("waiting.tsv")), "");
        }
    }

    /// Another run of the session, begun beside the one the hand-back names,
    /// says nothing of the question held back, also when an earlier session's
    /// run first asked it.
    #[test]
    fn a_question_held_back_outlives_another_run_of_its_session() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let state = looped.break_restore();
            let run = begin(&looped, 1);
            ask(&run);
            let asked = text(&run.join("waiting.tsv"));
            assert!(asked.contains("Go on?"), "{asked}");
            let mut held = run;
            for n in 1..3 {
                let id = Run::open(&held).expect("run").session().1;
                let again = looped.run(n, &id);
                assert_ne!(again, held);
                assert_eq!(text(&again.join("waiting.tsv")).contains("Go on?"), n > 1);
                // The other run took the question over, or never had it.
                fs::write(again.join("waiting.tsv"), "").expect("another's list");
                hand_back(&looped, n, &held, "blocked", "a reason");
                let printed = end(&looped, false);
                assert!(printed[0].starts_with("stop\t"), "{printed:?}");
                if n == 2 {
                    fs::remove_file(&state).expect("repaired");
                }
                held = begin(&looped, n + 1);
                assert_eq!(text(&held.join("waiting.tsv")), asked);
            }
            hand_back(&looped, 3, &held, "blocked", "a reason");
            assert_eq!(end(&looped, false)[1], "question\tq1\ts1\tGo on?");
        }
    }

    /// An earlier run's description that can't be read refuses no start: with
    /// no question held back none is read, and else only the deciding run's.
    #[test]
    fn an_unreadable_earlier_description_refuses_no_start() {
        for (kind, held) in KINDS
            .into_iter()
            .flat_map(|k| [false, true].map(|held| (k, held)))
        {
            let looped = Loop::new(kind);
            let first = begin(&looped, 1);
            hand_back(&looped, 1, &first, "continue", "a reason");
            end(&looped, false);
            if held {
                looped.break_restore();
            }
            let run = begin(&looped, 2);
            if held {
                ask(&run);
            }
            hand_back(&looped, 2, &run, "blocked", "a reason");
            end(&looped, false);
            let epic = first.join("epic.md");
            fs::remove_file(&epic).expect("description");
            fs::create_dir(&epic).expect("unreadable");
            let next = begin(&looped, 3);
            assert_eq!(text(&next.join("waiting.tsv")).contains("Go on?"), held);
        }
    }

    /// `loop-grant` is refused: the loop has ended.
    fn give_refused(looped: &Loop) {
        let app = names(looped.world.forge.kind()).app;
        let words = format!("lift approvals for {app}");
        let why = give(&looped.dir(), app, &words, &Pace::fake(0)).expect_err("no loop");
        assert!(why.contains("the loop's ledger records its end"), "{why}");
    }

    /// A cancelled loop has ended whatever its session's verdict, which the
    /// ledger keeps for the next loop's recovery.
    #[test]
    fn a_cancelled_loop_takes_no_grant_and_keeps_its_evidence() {
        for (kind, verdict) in KINDS
            .into_iter()
            .flat_map(|kind| ["next", "ask", "broken"].map(|verdict| (kind, verdict)))
        {
            let looped = Loop::new(kind);
            let run = begin(&looped, 1);
            match verdict {
                "next" => drop(hand_back(&looped, 1, &run, "next", "x")),
                "ask" => {
                    ask(&run);
                    hand_back(&looped, 1, &run, "blocked", "x");
                }
                _ => {}
            }
            let printed = end(&looped, true);
            assert_eq!(terminals(&printed), ["lifecycle-cancel"], "{printed:?}");
            give_refused(&looped);
            // An end run again is no way back.
            assert_eq!(end(&looped, false), printed);
            let ledger = || {
                let text = text(&looped.dir().join("sessions.tsv"));
                parse_ledger(&text).expect("ledger")
            };
            let before = ledger();
            let kept = if verdict == "ask" { "blocked" } else { verdict };
            assert_eq!(before[0].verdict, kept);
            looped.start();
            let after = ledger();
            assert_eq!(after[0], before[0], "the evidence stays");
            assert_eq!(after[1].loop_id, after[1].id, "a new loop");
            assert!(!looped.dir().join("stopped").exists());
            let app = names(kind).app;
            let words = format!("lift approvals for {app}");
            give(&looped.dir(), app, &words, &Pace::fake(0)).expect("the new loop's grant");
        }
    }

    /// Two runs of one session: the end explains the one the hand-back
    /// names, also for an earlier session a restore stopped again.
    #[test]
    fn a_trip_is_read_from_the_run_the_hand_back_names() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let state = looped.break_restore();
            let run = begin(&looped, 1);
            fs::write(run.join("tripped"), "tripped 20.00 s1 25.00\n").expect("own");
            let id = text(&run.join("session"));
            let id = id.split_whitespace().nth(1).expect("id");
            let again = looped.run(1, id);
            assert_ne!(again, run);
            fs::write(again.join("tripped"), "tripped 20.00 s9 99.00\n").expect("other");
            let why = format!("failed: approvals failed {}", state.display());
            hand_back(&looped, 1, &run, "blocked", &why);
            let first = end(&looped, false);
            assert_eq!(first[3], "tripped\t20.00\ts1\t25.00", "{first:?}");
            assert!(first[5].contains(&format!("--run '{}' ", run.display())));

            let next = begin(&looped, 2);
            hand_back(&looped, 2, &next, "blocked", &why);
            assert_eq!(end(&looped, false)[1..6], first[1..6]);
        }
    }

    /// A `done` end tells the approvals still lifted, and no trip, before
    /// the summary; the invocation is a success all the same.
    #[test]
    fn a_done_end_tells_the_approvals_left_lifted() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            looped.break_restore();
            let run = begin(&looped, 1);
            fs::write(run.join("tripped"), "tripped 20.00 s1 25.00\n").expect("trip");
            let summary = finished(&run);
            looped.hand_back(1, "done", &run, "none", &summary.display().to_string());
            let printed = end(&looped, false);
            assert_eq!(printed[0], "done");
            assert!(printed[1].starts_with("approvals\tfailed "), "{printed:?}");
            assert!(printed[2].starts_with("restore\t"), "{printed:?}");
            let summary = text(&summary);
            assert_eq!(printed[3], summary.lines().next().expect("summary"));
            assert!(!printed.iter().any(|line| line.starts_with("tripped\t")));
            assert_eq!(terminals(&printed), ["lifecycle-finalize"]);
        }
    }

    /// A start or a checkpoint that can't keep what its restore left still
    /// says it, and the hand-back's quote of it reaches the end.
    #[test]
    fn a_restore_that_cannot_be_kept_is_still_told() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let state = looped.break_restore();
            let line = format!("approvals\tfailed {}", state.display());
            let started = looped.start();
            let id = value(&started, "id");
            let slug = looped.epic.replace(['/', '#', '&'], "-");
            let made = looped.dir().with_file_name(format!("{slug}-{id}"));
            // In the way of the record once the run directory is there.
            let block = made.join("approvals-left");
            let hook = CallHook(Box::new(move || fs::create_dir(block).expect("in the way")));
            looped
                .world
                .forge
                .state()
                .before
                .insert("comments".to_owned(), hook);
            let args = |id: &str| StartRunArgs {
                scratch: looped.scratch(),
                epic: looped.epic.to_owned(),
                session: 1,
                protocol: 2,
                transcript: Some(looped.transcript.clone()),
                session_id: Some(id.to_owned()),
                loop_dir: Some(looped.dir()),
                limit: None,
            };
            let why = start_run(&args(id)).map(drop).expect_err("start-run");
            assert!(
                why.contains(&line) && !why.starts_with("approvals"),
                "{why}"
            );

            let run = looped.run(1, id);
            fs::remove_file(run.join("approvals-left")).expect("kept");
            fs::create_dir(run.join("approvals-left")).expect("in the way");
            let checkpoint = CheckpointArgs {
                run: run.clone(),
                transcripts: None,
                late: false,
                epic_closed: false,
                note: None,
            };
            let why = checkpoint_verb(&checkpoint)
                .map(drop)
                .expect_err("checkpoint");
            assert!(
                why.contains(&line) && !why.starts_with("approvals"),
                "{why}"
            );

            // An older, empty record does not hide what the hand-back quotes.
            fs::remove_dir(run.join("approvals-left")).expect("out of the way");
            fs::write(run.join("approvals-left"), "").expect("older");
            let quoted = format!("failed: {}", line.replace('\t', " "));
            hand_back(&looped, 1, &run, "blocked", &quoted);
            let printed = end(&looped, false);
            assert_eq!(printed[1], line);
            assert_eq!(said(&printed), ["approvals", "restore"]);
        }
    }

    /// Acceptance 3: each end but one that goes on names one command.
    #[test]
    fn each_end_of_an_invocation_names_one_terminal_command() {
        for kind in KINDS {
            for (verdict, asks, why, cancel, first, command) in [
                ("next", false, "x", false, "start\t", None),
                (
                    "next",
                    false,
                    "x",
                    true,
                    "stop\tcancelled\t",
                    Some("lifecycle-cancel"),
                ),
                (
                    "blocked",
                    true,
                    "x",
                    false,
                    "ask\tblocked\tx",
                    Some("lifecycle-early-return"),
                ),
                (
                    "blocked",
                    true,
                    "failed: x",
                    false,
                    "ask\tblocked\tfailed: x",
                    Some("lifecycle-failure"),
                ),
                (
                    "blocked",
                    true,
                    "x",
                    true,
                    "stop\tcancelled\t",
                    Some("lifecycle-cancel"),
                ),
                (
                    "blocked",
                    false,
                    "x",
                    false,
                    "stop\tblocked\tx",
                    Some("lifecycle-failure"),
                ),
                (
                    "denied",
                    false,
                    "x",
                    false,
                    "stop\tdenied\tx",
                    Some("lifecycle-failure"),
                ),
                // An end already reached stands.
                (
                    "denied",
                    false,
                    "x",
                    true,
                    "stop\tdenied\tx",
                    Some("lifecycle-failure"),
                ),
            ] {
                let looped = Loop::new(kind);
                let run = begin(&looped, 1);
                if asks {
                    ask(&run);
                }
                let file = hand_back(&looped, 1, &run, verdict, why);
                let printed = end(&looped, cancel);
                assert!(printed[0].starts_with(first), "{printed:?}");
                assert_eq!(terminals(&printed), Vec::from_iter(command), "{printed:?}");
                if command.is_some() {
                    assert!(printed.last().expect("last").starts_with("terminal\t"));
                    let resume = printed.iter().find(|line| line.starts_with("resume\t"));
                    assert!(resume.expect("resume").contains(&file), "{printed:?}");
                }
            }
        }
    }

    /// Acceptance 3: the ends without a usable stop: breaks, a limit, `done`.
    #[test]
    fn a_break_a_limit_and_done_name_one_terminal_command() {
        for kind in KINDS {
            // A break goes on; the second ends the invocation, once.
            let looped = Loop::new(kind);
            looped.start();
            let printed = end(&looped, false);
            assert!(printed[0].starts_with("start\tbroken\t"), "{printed:?}");
            assert_eq!(terminals(&printed), Vec::<&str>::new());
            looped.start();
            let printed = end(&looped, false);
            assert!(printed[0].starts_with("stop\tbroken\t"), "{printed:?}");
            assert_eq!(terminals(&printed), ["lifecycle-failure"]);

            // The operator cancels a session that never handed back.
            let looped = Loop::new(kind);
            looped.start();
            let printed = end(&looped, true);
            assert!(printed[0].starts_with("stop\tcancelled\t"), "{printed:?}");
            assert!(printed[1].starts_with("resume\t"), "{printed:?}");
            assert_eq!(terminals(&printed), ["lifecycle-cancel"]);

            // A run limit used up.
            let looped = Loop::new(kind);
            let printed = looped
                .start_limited(&looped.scratch(), Some("2"), &[], None, Some("1"))
                .expect("loop-start");
            let limit = value(&printed, "limit");
            let run = looped.run_limited(1, value(&printed, "id"), Some(limit)).0;
            fs::write(run.join(COUNTED_FILE), render_list(&["s1".to_owned()])).expect("counted");
            hand_back(&looped, 1, &run, "limit", "x");
            let printed = end(&looped, false);
            assert!(printed[0].starts_with("limit\t1\t"), "{printed:?}");
            assert_eq!(terminals(&printed), ["lifecycle-early-return"]);

            // Done, which a cancellation does not undo.
            let looped = Loop::new(kind);
            let run = begin(&looped, 1);
            let mut step = Step::new("s1", StepKind::Issue, None);
            step.state = StepState::Done;
            Run::open(&run)
                .and_then(|run| run.save_table(&StateTable::new(vec![step])))
                .expect("table");
            let summary = finished(&run).display().to_string();
            looped.hand_back(1, "done", &run, "none", &summary);
            let printed = end(&looped, true);
            assert_eq!(printed[0], "done");
            assert_eq!(terminals(&printed), ["lifecycle-finalize"]);
        }
    }
}
