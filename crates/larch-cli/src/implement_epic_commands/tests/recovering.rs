//! A broken session's steps, held until its agents, jobs and hand-backs are
//! accounted for (#9777), on both fake forges.
#[cfg(test)]
mod recovering_tests {
    use super::super::{
        World,
        left_jobs::left_jobs_tests::leave,
        lines,
        loop_ledger::loop_ledger_tests::{Loop, finished, value},
        names,
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, RecoverArgs, Run, StepArgs, StepOnlyArgs,
        binding::Pace,
        bindings::set_test_var,
        cleaning::clean_step,
        looping::record_answer,
        recovering::{admit, recover},
        steps::{self, next},
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState, WaitingRow},
    };
    use std::{
        fs,
        path::Path,
        time::{Duration, SystemTime},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What an agent's `.meta.json` and the age of its files say of its end.
    #[derive(Clone, Copy)]
    enum Says {
        Ended,
        Working,
        /// No end mark, and quiet for `QUIET_SECONDS`.
        Quiet,
    }

    fn agent(looped: &Loop, id: &str, description: &str, parent: Option<&str>, says: Says) {
        let dir = looped.transcript.with_extension("").join("subagents");
        fs::create_dir_all(&dir).expect("subagents");
        let age = Duration::from_secs(if matches!(says, Says::Quiet) { 900 } else { 0 });
        let meta = serde_json::json!({
            "description": description,
            "parentAgentId": parent,
            "finished": matches!(says, Says::Ended),
        });
        for (name, text) in [
            (format!("agent-{id}.meta.json"), meta.to_string()),
            (format!("agent-{id}.jsonl"), "{}\n".to_owned()),
        ] {
            fs::write(dir.join(&name), text).expect("agent");
            fs::File::options()
                .write(true)
                .open(dir.join(&name))
                .and_then(|file| file.set_modified(SystemTime::now() - age))
                .expect("age");
        }
    }

    /// Start session `n` and make its run, `s1` doing and `s2` to do.
    fn session(looped: &Loop, kind: ForgeKind, n: u32) -> Run {
        let id = value(&looped.start(), "id").to_owned();
        let run = Run {
            dir: looped.run(n, &id),
        };
        let mut table = StateTable::new(
            [("s1", StepState::Doing, 2), ("s2", StepState::Todo, 3)]
                .map(|(name, state, issue)| {
                    let issue = format!("{}#{issue}", names(kind).app);
                    let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                    step.state = state;
                    step.decided_alone = Some(0);
                    step
                })
                .into(),
        );
        table.protocol = 2;
        run.save_table(&table).expect("table");
        run
    }

    /// A first session with a run, and its registry of jobs set for this thread.
    fn first(kind: ForgeKind) -> (Loop, Run) {
        let looped = Loop::new(kind);
        let registry = looped.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.2");
        let run = session(&looped, kind, 1);
        fs::create_dir_all(run.dir.join("steps/s1")).expect("step");
        (looped, run)
    }

    /// End the session under way with no hand-back.
    fn break_off(looped: &Loop) {
        assert!(looped.end()[0].contains("\tbroken\t"));
    }

    fn recovered(run: &Run, confirmed: Option<&str>) -> Vec<String> {
        lines(recover(&RecoverArgs {
            run: run.dir.clone(),
            confirmed: confirmed.map(str::to_owned),
        }))
    }

    fn step(run: &Run, operation: &str, step: &str) -> Result<(), String> {
        admit(&ImplementEpicCommand::Step(StepArgs {
            run: run.dir.clone(),
            operation: operation.to_owned(),
            step: step.to_owned(),
            argument: None,
        }))
    }

    /// `s1` is held, by a line saying `says`, and `s2` is not.
    fn assert_held(run: &Run, says: &str) {
        let printed = lines(next(run));
        assert!(
            printed
                .iter()
                .any(|line| line.starts_with("recovering s1 session ") && line.contains(says)),
            "{says}: {printed:?}"
        );
        assert!(
            !printed.iter().any(|line| line.starts_with("start s1 ")),
            "{printed:?}"
        );
        assert!(
            printed.iter().any(|line| line == "start s2 issue"),
            "{printed:?}"
        );
        assert_eq!(printed.last().map(String::as_str), Some("go"));
        for operation in ["start", "review", "merged", "close"] {
            let refused = step(run, operation, "s1").expect_err("held");
            assert!(refused.contains("held for a broken session"), "{refused}");
        }
        step(run, "start", "s2").expect("independent");
        step(run, "give-up", "s1").expect("give-up");
        let kept = super::super::block_on(clean_step(run, "s1")).expect("clean");
        assert!(kept[0].starts_with("kept s1 "), "{kept:?}");
    }

    fn assert_free(run: &Run) {
        let printed = lines(next(run));
        assert!(
            printed.iter().any(|line| line == "start s1 issue"),
            "{printed:?}"
        );
        assert!(
            !printed.iter().any(|line| line.starts_with("recovering ")),
            "{printed:?}"
        );
        step(run, "start", "s1").expect("free");
    }

    /// Acceptance 1: a foreign run, a foreign summary, a summary `finish` did
    /// not write and an unfinished run end no loop; the run's own does.
    #[test]
    fn done_needs_the_sessions_own_finished_run() {
        for kind in KINDS {
            for case in ["run", "summary", "form", "step", "waiting", "own"] {
                let (looped, old) = first(kind);
                let theirs = finished(&old.dir);
                let file = old.dir.join("continue.md");
                fs::write(
                    &file,
                    "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n",
                )
                .expect("continuation");
                looped.hand_back(1, "next", &old.dir, &file.display().to_string(), "none");
                assert!(looped.end()[0].starts_with("start\t"));
                let run = session(&looped, kind, 2);
                let open = run.table().expect("table");
                let own = finished(&run.dir);
                let (named, summary) = match case {
                    "run" => (&old, &theirs),
                    "summary" => (&run, &theirs),
                    _ => (&run, &own),
                };
                match case {
                    "form" => fs::write(&own, "All done.\n").expect("summary"),
                    "step" => run.save_table(&open).expect("table"),
                    "waiting" => run
                        .write(
                            "waiting.tsv",
                            "kind\tref\tholds\tsince\twhy\nquestion\tq1\t-\t2026-01-01T00:00:00Z\tWhich?\n",
                        )
                        .expect("waiting"),
                    _ => {}
                }
                let summary = summary.display().to_string();
                looped.hand_back(2, "done", &named.dir, "none", &summary);
                let printed = looped.end();
                let says = match case {
                    "run" => "is not session 2's",
                    "summary" => "done, but the summary is not",
                    "own" => "done",
                    _ => "done, but `finish` did not complete run",
                };
                assert!(printed[0].contains(says), "{case}: {printed:?}");
                assert_eq!(printed[0] == "done", case == "own", "{case}");
                assert_eq!(
                    printed.iter().any(|line| line.contains("All done.")),
                    case == "own"
                );
            }
        }
    }

    /// Acceptance 2: an owner or a fixer at work holds its step alone, also
    /// when its session agent or its owner has ended, until its end is marked.
    #[test]
    fn a_surviving_agent_holds_its_step() {
        for kind in KINDS {
            for (owner, fixer) in [(Says::Working, Says::Ended), (Says::Ended, Says::Working)] {
                let (looped, _) = first(kind);
                agent(&looped, "s", "session 1", None, Says::Ended);
                agent(&looped, "o", "s1 own", Some("s"), owner);
                agent(&looped, "f", "s1 fix 2", Some("o"), fixer);
                break_off(&looped);
                let run = session(&looped, kind, 2);
                assert_held(&run, "running agent-");
                assert!(recovered(&run, None)[0].starts_with("recovering s1 "));
                assert_eq!(run.waiting().expect("waiting"), Vec::<WaitingRow>::new());
                agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
                agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
                assert_eq!(
                    recovered(&run, None),
                    ["recovered session 1".to_owned(), "recovered".to_owned()]
                );
                assert_free(&run);
            }
        }
    }

    /// Acceptance 2: a job the broken session left holds its step; `recover`
    /// stops it once no agent that may need it is left.
    #[test]
    fn a_surviving_job_holds_its_step() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            let registry = looped.scratch().join("registry");
            let _job = leave(&old.dir.join("steps/s1"), &registry, "landing-1");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_held(&run, "job landing-1");
            let busy = recovered(&run, None);
            assert!(!busy.iter().any(|line| line.starts_with("stopped ")));
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            assert_held(&run, "job landing-1");
            assert_eq!(recovered(&run, None)[0], "stopped s1 landing-1");
            assert_free(&run);
        }
    }

    /// Acceptance 3 and 4: a transcript quiet for 15 minutes proves no end,
    /// through a second break too; the operator's recorded answer does.
    #[test]
    fn a_quiet_agent_is_asked_about_and_survives_a_second_break() {
        for kind in KINDS {
            let (looped, _) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_held(&run, "unsure agent-o");
            assert_eq!(recovered(&run, None)[0], "asked q1 s1");
            assert_eq!(recovered(&run, None).len(), 1, "asked once");
            agent(&looped, "s2", "session 2", None, Says::Ended);
            break_off(&looped);

            let run = session(&looped, kind, 3);
            assert_held(&run, "session 1 unsure agent-o");
            assert_eq!(recovered(&run, None)[0], "recovered session 2");
            let refused = recover(&RecoverArgs {
                run: run.dir.clone(),
                confirmed: Some("q1".to_owned()),
            })
            .map(drop)
            .expect_err("no answer");
            assert!(refused.contains("is not recorded"), "{refused}");
            record_answer(&looped.dir(), "q1", "it has stopped", None, &Pace::fake(0))
                .expect("answer");
            assert_held(&run, "unsure agent-o");
            assert_eq!(recovered(&run, Some("q1"))[0], "recovered session 1");
            assert_eq!(run.waiting().expect("waiting"), Vec::<WaitingRow>::new());
            assert_free(&run);
        }
    }

    /// A session whose agents can't be read holds every step.
    #[test]
    fn an_unread_session_holds_every_step() {
        for kind in KINDS {
            let (looped, _) = first(kind);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let printed = lines(next(&run));
            assert!(
                printed[0].starts_with("recovering s1,s2 session 1 unsure session-1: "),
                "{printed:?}"
            );
            assert_eq!(printed.last().map(String::as_str), Some("wait"));
            step(&run, "start", "s2").expect_err("held");
        }
    }

    /// Behavior 5: a hand-back the broken session never recorded is carried
    /// once its owner has ended, and holds its step until `record` took it.
    #[test]
    fn an_unrecorded_hand_back_holds_its_step_until_recorded() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            hand_back(&old.dir.join("steps/s1"));
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let own = run.dir.join("steps/s1/handback.md");
            recovered(&run, None);
            assert!(!own.exists(), "carried from under a running owner");
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
            assert!(recovered(&run, None)[0].starts_with("carried "));
            assert!(own.is_file());
            step(&run, "start", "s1").expect_err("not recorded");
            step(&run, "review", "s1").expect("record may need it");
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
            }));
            assert_ne!(recorded, Vec::<String>::new());
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
            assert_free(&run);
        }
    }

    fn hand_back(dir: &Path) {
        fs::write(
            dir.join("handback.md"),
            "step: s1\nverdict: more\nmr: -\nhead: -\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: implement the rest\nleft: none\n",
        )
        .expect("hand-back");
    }

    /// A run that is no loop's has no earlier session to hold a step for.
    #[test]
    fn a_run_of_no_loop_holds_nothing() {
        for kind in KINDS {
            let world = World::new(kind, names(kind).epic);
            world.run.write("protocol", "2\n").expect("protocol");
            assert_eq!(recovered(&world.run, None), ["recovered"]);
        }
    }
}
