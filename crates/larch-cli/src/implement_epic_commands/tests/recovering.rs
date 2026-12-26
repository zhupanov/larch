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
        ImplementEpicCommand, RecordArgs, RecoverArgs, Run, StepArgs, StepOnlyArgs, Verb,
        binding::Pace,
        bindings::set_test_var,
        carrying,
        cleaning::clean_step,
        dispatch,
        ledger::read_pairs,
        looping::record_answer,
        recovering::{admit, recover},
        steps::{self, next},
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, ForgeKind},
        table::{StateTable, Step, StepKind, StepState, WaitingRow},
        utc_seconds,
    };
    use std::{
        fs,
        path::{Path, PathBuf},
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

    fn stamp(time: SystemTime) -> jiff::Timestamp {
        jiff::Timestamp::try_from(time).expect("time")
    }

    /// Set when `file` was last written, `seconds` ago.
    fn aged(file: &Path, seconds: u64) {
        fs::File::options()
            .write(true)
            .open(file)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(seconds)))
            .expect("age");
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
            (
                format!("agent-{id}.jsonl"),
                format!("{{\"timestamp\":\"{}\"}}\n", stamp(SystemTime::now() - age)),
            ),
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
        first_with(kind).0
    }

    /// [`first`], and the session's id.
    fn first_with(kind: ForgeKind) -> ((Loop, Run), String) {
        let looped = Loop::new(kind);
        let registry = looped.scratch().join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.2");
        let run = session(&looped, kind, 1);
        fs::create_dir_all(run.dir.join("steps/s1")).expect("step");
        let id = read_pairs(&run.dir.join("run.tsv"))
            .remove("id")
            .expect("id");
        ((looped, run), id)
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
        let kept = super::super::block_on(clean_step(
            &larch_test_support::FakeRunForge::new(ForgeKind::GitHub),
            run,
            "s1",
            &[],
        ))
        .expect("clean");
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

    /// Acceptance 1: a foreign run, a foreign summary, a link to one or a copy
    /// of one, a summary `finish` did not write and an unfinished run end no
    /// loop; the run's own does.
    #[test]
    fn done_needs_the_sessions_own_finished_run() {
        for kind in KINDS {
            for case in [
                "run", "summary", "link", "copy", "form", "state", "step", "waiting", "own",
            ] {
                let (looped, old) = first(kind);
                let theirs = finished(&old.dir);
                looped.reopen();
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
                    "link" => {
                        fs::remove_file(&own).expect("summary");
                        std::os::unix::fs::symlink(&theirs, &own).expect("link");
                    }
                    // Well formed, of this epic, and no `finish` closed it.
                    "copy" => {
                        fs::copy(&theirs, &own).expect("copy");
                        looped.reopen();
                    }
                    "state" => fs::remove_file(run.dir.join("state.tsv")).expect("state"),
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
                    "summary" | "link" => "done, but the summary is not",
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

    /// Behavior 1: a loop of protocol 2 with no `sessions.tsv` checks a `done`
    /// by what a run of its age has.
    #[test]
    fn an_old_loops_done_needs_its_own_finished_run() {
        for kind in KINDS {
            for case in ["summary", "session", "open", "own"] {
                let (looped, run) = first(kind);
                fs::remove_file(looped.dir().join("sessions.tsv")).expect("ledger");
                fs::write(looped.dir().join("sessions"), "1\n").expect("sessions");
                let mut summary = finished(&run.dir);
                fs::remove_file(run.dir.join("run.tsv")).expect("run.tsv");
                match case {
                    "summary" => {
                        let copy = looped.scratch().join("summary.md");
                        fs::copy(&summary, &copy).expect("copy");
                        summary = copy;
                    }
                    "session" => run.write("session", "7 x\n").expect("session"),
                    "open" => looped.reopen(),
                    _ => {}
                }
                looped.hand_back(1, "done", &run.dir, "none", &summary.display().to_string());
                let printed = looped.end();
                assert_eq!(printed[0] == "done", case == "own", "{case}: {printed:?}");
                assert_eq!(
                    printed.iter().any(|line| line.contains("All done.")),
                    case == "own",
                    "{case}: {printed:?}"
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
                confirmed: Some("q2".to_owned()),
            })
            .map(drop)
            .expect_err("no answer");
            assert!(refused.contains("is not recorded"), "{refused}");
            record_answer(&looped.dir(), "q2", "it has stopped", None, &Pace::fake(0))
                .expect("answer");
            assert_held(&run, "unsure agent-o");
            assert_eq!(recovered(&run, Some("q2"))[0], "recovered session 1");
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

    fn subagent(looped: &Loop, name: &str) -> PathBuf {
        looped
            .transcript
            .with_extension("")
            .join("subagents")
            .join(name)
    }

    /// Behavior 6: an agent whose metadata, or whose parent's, is missing is
    /// uncertain, as is one the run started and no file shows.
    #[test]
    fn an_agent_with_missing_evidence_holds_its_step() {
        for kind in KINDS {
            for case in ["fixer's parent", "brief", "fixer's brief", "running"] {
                let (looped, old) = first(kind);
                agent(&looped, "s", "session 1", None, Says::Ended);
                let step = old.dir.join("steps/s1");
                let says = match case {
                    "fixer's parent" => {
                        agent(&looped, "f", "s1 fix 2", Some("o"), Says::Working);
                        "unsure agent-f"
                    }
                    "brief" => {
                        fs::write(step.join("brief-own-2.md"), "x").expect("brief");
                        "unsure s1/brief-own-2.md"
                    }
                    "fixer's brief" => {
                        agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
                        fs::write(step.join("brief-fix-1.md"), "x").expect("brief");
                        "unsure s1/brief-fix-1.md"
                    }
                    _ => {
                        old.write("running", "s1\n").expect("running");
                        "unsure s1/running"
                    }
                };
                break_off(&looped);
                let run = session(&looped, kind, 2);
                assert_held(&run, says);
                assert_eq!(recovered(&run, None)[0], "asked q1 s1", "{case}");
                record_answer(&looped.dir(), "q1", "it has stopped", None, &Pace::fake(0))
                    .expect("answer");
                assert_eq!(recovered(&run, Some("q1"))[0], "recovered session 1");
                assert_free(&run);
            }
            // With no `.meta.json` its step is unknown: every step is held.
            let (looped, _) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            fs::remove_file(subagent(&looped, "agent-o.meta.json")).expect("meta");
            break_off(&looped);
            let printed = lines(next(&session(&looped, kind, 2)));
            assert!(
                printed[0].starts_with("recovering s1,s2 session 1 unsure agent-o: "),
                "{printed:?}"
            );
        }
    }

    /// Behavior 3: a `start-run` run again leaves two run directories of the
    /// session, and a job in the first holds its step.
    #[test]
    fn each_run_directory_of_a_session_is_read() {
        for kind in KINDS {
            let ((looped, old), id) = first_with(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let again = looped.run(1, &id);
            assert_ne!(again, old.dir);
            let registry = looped.scratch().join("registry");
            let _job = leave(&old.dir.join("steps/s1"), &registry, "landing-1");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_held(&run, "job landing-1");
            assert_eq!(recovered(&run, None)[0], "stopped s1 landing-1");
            assert_free(&run);
        }
    }

    /// Behavior 6: a registry, or a registration, that can't be read proves no
    /// job gone; one that names another directory whole is another's.
    #[test]
    fn an_unread_registry_holds_the_steps_of_the_run() {
        use std::os::unix::fs::PermissionsExt as _;
        for kind in KINDS {
            for case in [
                "whole", "own", "crlf", "empty", "relative", "cut", "metadata",
            ] {
                let (looped, old) = first(kind);
                agent(&looped, "s", "session 1", None, Says::Ended);
                let registry = looped.scratch().join("registry");
                let mode = |mode| {
                    fs::set_permissions(&registry, fs::Permissions::from_mode(mode)).expect("mode");
                };
                let row = registry.join("a.env");
                if case == "whole" {
                    fs::write(&registry, "no directory").expect("registry");
                } else {
                    fs::create_dir_all(&registry).expect("registry");
                    fs::write(registry.join("b.env"), "TMPDIR=/gone\n").expect("row");
                    fs::write(registry.join("c.env"), "TMPDIR=/gone\r\n").expect("row");
                    let named = match case {
                        "own" => format!("TMPDIR={}\n", old.dir.join("steps/s1").display()),
                        "crlf" => format!("TMPDIR={}\r\n", old.dir.join("steps/s1").display()),
                        "relative" => "TMPDIR=gone\n".to_owned(),
                        "cut" => "TMPDIR=/gon".to_owned(),
                        _ => "TMPDIR=\n".to_owned(),
                    };
                    fs::write(&row, named).expect("row");
                    if case == "metadata" {
                        // Its entries are listed, and none can be looked at.
                        mode(0o400);
                    }
                }
                break_off(&looped);
                let run = session(&looped, kind, 2);
                if case == "metadata" && fs::symlink_metadata(&row).is_ok() {
                    mode(0o700);
                    continue; // The superuser reads all.
                }
                assert_held(&run, "unsure s1/jobs");
                assert_eq!(recovered(&run, None)[0], "asked q1 s1", "{case}");
                if case == "metadata" {
                    mode(0o700);
                }
                fs::remove_file(if case == "whole" { &registry } else { &row }).expect("mended");
                assert_eq!(recovered(&run, None)[0], "recovered session 1", "{case}");
                assert_free(&run);
            }
        }
    }

    /// Behavior 5: a `script.lock` whose process started after it was taken
    /// has only that number, and holds nothing.
    #[test]
    fn a_reused_pid_holds_no_step() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let lock = old.dir.join("steps/s1/script.lock");
            fs::write(&lock, format!("{} s1 x\n", std::process::id())).expect("lock");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_held(&run, "job script: process ");
            fs::File::options()
                .write(true)
                .open(&lock)
                .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_hours(24)))
                .expect("age");
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
            assert_free(&run);
        }
    }

    /// Behavior 7: a later session's checkpoint doesn't account for a
    /// hand-back it never recorded, whether that session broke or ended.
    #[test]
    fn a_later_checkpoint_keeps_an_unrecorded_hand_back() {
        for kind in KINDS {
            for broke in [true, false] {
                let (looped, old) = first(kind);
                agent(&looped, "s", "session 1", None, Says::Ended);
                agent(&looped, "o", "s1 own", Some("s"), Says::Working);
                hand_back(&old.dir.join("steps/s1"));
                break_off(&looped);
                let second = session(&looped, kind, 2);
                recovered(&second, None);
                agent(&looped, "s2", "session 2", None, Says::Ended);
                // Its checkpoint of the other step.
                second.write("epic.md", "Plan.\n").expect("checkpoint");
                if broke {
                    break_off(&looped);
                } else {
                    let file = second.dir.join("continue.md");
                    fs::write(
                        &file,
                        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n",
                    )
                    .expect("continuation");
                    looped.hand_back(
                        2,
                        "blocked",
                        &second.dir,
                        &file.display().to_string(),
                        "none",
                    );
                    assert!(looped.end()[0].starts_with("stop\tblocked"));
                }
                agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
                let run = session(&looped, kind, 3);
                run.write("epic-checkpoint", "2999-01-01T00:00:00Z\n")
                    .expect("checkpoint");
                assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
                assert!(
                    recovered(&run, None)
                        .iter()
                        .any(|line| line.starts_with("carried "))
                );
                assert!(run.dir.join("steps/s1/handback.md").is_file());
                step(&run, "start", "s1").expect_err("not recorded");
            }
        }
    }

    /// Behavior 5: a copy cut short after its list was written still holds the
    /// step; only the file moved aside lets it go.
    #[test]
    fn a_copy_cut_short_is_carried_again() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            hand_back(&old.dir.join("steps/s1"));
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let dir = run.dir.join("steps/s1");
            fs::create_dir_all(&dir).expect("step");
            fs::write(dir.join("carried"), "handback.md\n").expect("carried");
            assert_held(&run, "unrecorded handback.md");
            assert!(recovered(&run, None)[0].starts_with("carried "));
            fs::rename(dir.join("handback.md"), dir.join("handback-changed.md")).expect("aside");
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
            assert_free(&run);
        }
    }

    /// Behavior 5: a hand-back `record` would refuse is kept and named, not
    /// dropped: `step review` may be all it needs.
    #[test]
    fn a_refused_hand_back_holds_its_step() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let dir = old.dir.join("steps/s1");
            hand_back(&dir);
            let text = fs::read_to_string(dir.join("handback.md")).expect("hand-back");
            let text = text
                .replace("verdict: more", "verdict: agreed")
                .replace(
                    "mr: -",
                    &format!("mr: {}{}9", names(kind).app, names(kind).change),
                )
                .replace("head: -", &format!("head: {}", "a".repeat(40)))
                .replace("next: implement the rest", "next: -");
            fs::write(dir.join("handback.md"), text).expect("hand-back");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_held(&run, "unrecorded handback.md: invalid s1 ");
            let printed = recovered(&run, None);
            assert!(printed[0].starts_with("carried "), "{printed:?}");
            assert!(printed.iter().any(|line| line.contains(": invalid s1 ")));
            step(&run, "review", "s1").expect("record may need it");
            step(&run, "start", "s1").expect_err("not recorded");
        }
    }

    /// Behavior 5: a skill agent's hand-back, finished or not, holds its step
    /// until `skill-record` took it.
    #[test]
    fn a_skill_hand_back_holds_its_step_until_recorded() {
        for kind in KINDS {
            for finished in ["yes", "no"] {
                let (looped, old) = first(kind);
                agent(&looped, "s", "session 1", None, Says::Ended);
                agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
                skill_hand_back(&old.dir.join("steps/s1"), finished);
                break_off(&looped);
                let run = session(&looped, kind, 2);
                let mut table = run.table().expect("table");
                table.steps[0].kind = StepKind::Skill;
                run.save_table(&table).expect("table");
                let says = if finished == "yes" {
                    "finished"
                } else {
                    "unfinished"
                };
                assert_held(
                    &run,
                    &format!("unrecorded handback.md: ahead s1 doing {says} "),
                );
                assert!(recovered(&run, None)[0].starts_with("carried "));
                let args = || StepOnlyArgs {
                    run: run.dir.clone(),
                    step: "s1".to_owned(),
                };
                admit(&ImplementEpicCommand::SkillRecord(args())).expect("record");
                lines(steps::skill_record(&args()));
                assert_eq!(
                    recovered(&run, None)[0],
                    "recovered session 1",
                    "{finished}"
                );
            }
        }
    }

    /// Behavior 4: no hand-back is recorded, and so no step closed, while an
    /// earlier agent may still act on it.
    #[test]
    fn record_waits_for_the_earlier_agents() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Working);
            hand_back(&old.dir.join("steps/s1"));
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let record = |check| {
                admit(&ImplementEpicCommand::Record(RecordArgs {
                    run: run.dir.clone(),
                    step: "s1".to_owned(),
                    check,
                    reply: None,
                }))
            };
            let refused = record(false).expect_err("a fixer at work");
            assert!(refused.contains("running agent-f"), "{refused}");
            record(true).expect("a check records nothing");
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
            recovered(&run, None);
            record(false).expect("only the hand-back holds it");
        }
    }

    /// Behavior 4: a step checkpointed as done keeps its clones while an agent
    /// or a job of it may still act, and holds nothing else up.
    #[test]
    fn a_finished_step_is_not_cleaned_from_under_its_agents() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            let registry = looped.scratch().join("registry");
            let _job = leave(&old.dir.join("steps/s1"), &registry, "landing-1");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let mut table = run.table().expect("table");
            table.steps[0].state = StepState::Done;
            run.save_table(&table).expect("table");
            let kept = || {
                super::super::block_on(clean_step(
                    &larch_test_support::FakeRunForge::new(kind),
                    &run,
                    "s1",
                    &[],
                ))
                .expect("clean")
            };
            assert!(
                kept()[0].contains("held for a broken session"),
                "{:?}",
                kept()
            );
            assert_eq!(lines(next(&run)).last().map(String::as_str), Some("go"));
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            assert!(kept()[0].contains("job landing-1"), "{:?}", kept());
            assert_eq!(
                recovered(&run, None),
                ["stopped s1 landing-1", "recovered session 1", "recovered"]
            );
            assert!(!kept().iter().any(|line| line.contains("held for")));
        }
    }

    /// Behavior 6: a round's second fixer has its first's description, and is
    /// held for on evidence of its own.
    #[test]
    fn a_replacement_fixer_with_no_files_holds_its_step() {
        for kind in KINDS {
            for shown in [false, true] {
                let (looped, old) = first(kind);
                let step = old.dir.join("steps/s1");
                for (brief, seconds) in [("brief-fix-2.md", 1000), ("brief-fix-2-2.md", 500)] {
                    fs::write(step.join(brief), "x").expect("brief");
                    aged(&step.join(brief), seconds);
                }
                agent(&looped, "s", "session 1", None, Says::Ended);
                agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
                agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
                // The first fixer started before the second's brief.
                let started = stamp(SystemTime::now() - Duration::from_mins(15));
                fs::write(
                    subagent(&looped, "agent-f.jsonl"),
                    format!("{{\"timestamp\":\"{started}\"}}\n"),
                )
                .expect("transcript");
                if shown {
                    agent(&looped, "g", "s1 fix 2", Some("o"), Says::Ended);
                }
                break_off(&looped);
                let run = session(&looped, kind, 2);
                if !shown {
                    assert_held(&run, "unsure s1/brief-fix-2-2.md");
                    let printed = recovered(&run, None);
                    assert_eq!(printed.len(), 2, "the first fixer is read: {printed:?}");
                    record_answer(&looped.dir(), "q1", "it has stopped", None, &Pace::fake(0))
                        .expect("answer");
                    recovered(&run, Some("q1"));
                }
                recovered(&run, None);
                assert_free(&run);
            }
        }
    }

    /// Behavior 5: two run directories of a session with different hand-backs
    /// for one step give both, the older first.
    #[test]
    fn each_hand_back_of_a_step_is_recorded() {
        for kind in KINDS {
            let ((looped, old), id) = first_with(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let again = Run {
                dir: looped.run(1, &id),
            };
            again
                .save_table(&old.table().expect("table"))
                .expect("table");
            let again = again.dir.join("steps/s1");
            let first = old.dir.join("steps/s1");
            fs::create_dir_all(&again).expect("step");
            for (dir, next, seconds) in [
                (&first, "implement the first", 20),
                (&again, "implement the second", 10),
            ] {
                hand_back(dir);
                let file = dir.join("handback.md");
                let text = fs::read_to_string(&file).expect("hand-back");
                fs::write(&file, text.replace("implement the rest", next)).expect("hand-back");
                aged(&file, seconds);
            }
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let own = run.dir.join("steps/s1/handback.md");
            for next in ["implement the first", "implement the second"] {
                assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
                for _ in 0..2 {
                    recovered(&run, None);
                    let text = fs::read_to_string(&own).expect("carried");
                    assert!(text.contains(next), "{next}: {text}");
                }
                step(&run, "review", "s1").expect("record may need it");
                lines(steps::record(&StepOnlyArgs {
                    run: run.dir.clone(),
                    step: "s1".to_owned(),
                }));
            }
            let records = fs::read_to_string(run.dir.join("steps/s1/recorded.tsv")).expect("lines");
            assert_eq!(records.lines().count(), 2);
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
            assert_free(&run);
        }
    }

    /// Behavior 5: an older hand-back that would close the step is refused, by
    /// `record` and by `skill-record`, while a newer one of it is unrecorded;
    /// it closes the step once the newer one is moved aside.
    #[test]
    fn a_closing_hand_back_hides_no_other() {
        for kind in KINDS {
            for skill in [false, true] {
                let ((looped, old), id) = first_with(kind);
                let n = names(kind);
                let (issue, pr) = (format!("{}#2", n.app), format!("{}{}12", n.app, n.change));
                merged_change(&looped, &issue, &pr, n.epic);
                agent(&looped, "s", "session 1", None, Says::Ended);
                agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
                let again = Run {
                    dir: looped.run(1, &id),
                };
                let mut table = old.table().expect("table");
                if skill {
                    table.steps[0].kind = StepKind::Skill;
                }
                for run in [&old, &again] {
                    run.save_table(&table).expect("table");
                }
                let first = old.dir.join("steps/s1");
                let newer = again.dir.join("steps/s1");
                fs::create_dir_all(&newer).expect("step");
                if skill {
                    skill_hand_back(&first, "yes");
                    skill_hand_back(&newer, "no");
                } else {
                    already_done(&first, &pr);
                    hand_back(&newer);
                }
                aged(&first.join("handback.md"), 20);
                aged(&newer.join("handback.md"), 10);
                break_off(&looped);
                let run = session(&looped, kind, 2);
                run.save_table(&table).expect("table");
                set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
                assert!(recovered(&run, None)[0].starts_with("carried "));
                let record = || {
                    if skill {
                        dispatch(ImplementEpicCommand::SkillRecord(StepOnlyArgs {
                            run: run.dir.clone(),
                            step: "s1".to_owned(),
                        }))
                    } else {
                        record_s1(&run)
                    }
                };
                let state = || run.table().expect("table").steps[0].state;
                let refused = record().map(drop).expect_err("another is unrecorded");
                let named = newer.join("handback.md");
                assert!(
                    refused.contains(&format!("not recorded, {}", named.display())),
                    "{refused}"
                );
                assert_eq!(state(), StepState::Doing);
                assert!(looped.world.forge.state().issues[&issue].open);
                assert!(!run.dir.join("steps/s1/recorded.tsv").exists());
                fs::rename(&named, newer.join("handback-changed-1.md")).expect("aside");
                lines(record());
                let end = if skill {
                    StepState::Merged
                } else {
                    StepState::Done
                };
                assert_eq!(state(), end);
                assert_eq!(recovered(&run, None)[0], "recovered session 1");
            }
        }
    }

    /// Behavior 7: a stopped skill's result an earlier larch recorded and
    /// checkpointed, with no `recorded.tsv` line, is recorded already, so its
    /// question isn't asked again. Evidence out of strict order proves nothing.
    #[test]
    fn an_older_runs_recorded_skill_result_is_not_recorded_again() {
        for kind in KINDS {
            for case in [
                "kept",
                "mark",
                "checkpoint",
                "earlier checkpoint",
                "row",
                "carried",
            ] {
                let (looped, old) = first(kind);
                agent(&looped, "s", "session 1", None, Says::Ended);
                agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
                let mut table = old.table().expect("table");
                table.steps[0].kind = StepKind::Skill;
                old.save_table(&table).expect("table");
                let dir = old.dir.join("steps/s1");
                skill_hand_back(&dir, "yes");
                let file = dir.join("handback.md");
                let text = fs::read_to_string(&file).expect("hand-back");
                fs::write(&file, text.replace("stopped: none", "stopped: tag push"))
                    .expect("hand-back");
                aged(&file, 60);
                lines(steps::skill_record(&StepOnlyArgs {
                    run: old.dir.clone(),
                    step: "s1".to_owned(),
                }));
                assert_eq!(old.waiting().expect("rows").len(), 1);
                // As a larch that wrote no line for a skill step left it.
                fs::remove_file(dir.join("recorded.tsv")).expect("line");
                let epic = old.dir.join("epic.md");
                old.write("epic.md", "Plan.\n").expect("checkpoint");
                if case == "earlier checkpoint" {
                    aged(&epic, 45);
                }
                let time = |file: &Path| {
                    stamp(
                        fs::metadata(file)
                            .and_then(|meta| meta.modified())
                            .expect("time"),
                    )
                    .as_second()
                };
                let marked = match case {
                    "mark" => time(&file),
                    "checkpoint" => time(&epic),
                    _ => time(&file) + 30,
                };
                fs::write(
                    dir.join("handback-recorded"),
                    format!("{}\n", utc_seconds(marked)),
                )
                .expect("mark");
                if case == "row" {
                    let ledger = dir.join("handbacks.tsv");
                    let rows = fs::read_to_string(&ledger).expect("ledger");
                    fs::write(&ledger, rows.replace("tag push", "x")).expect("ledger");
                }
                if case == "carried" {
                    fs::write(dir.join("carried"), "handback-recorded\n").expect("carried");
                }
                break_off(&looped);
                let run = session(&looped, kind, 2);
                run.save_table(&table).expect("table");
                if case == "kept" {
                    assert_eq!(recovered(&run, None)[0], "recovered session 1");
                    assert!(!run.dir.join("steps/s1/handback.md").exists());
                    assert_eq!(run.waiting().expect("rows"), Vec::<WaitingRow>::new());
                } else {
                    assert_held(&run, "unrecorded handback.md: ahead s1 doing finished ");
                }
            }
        }
    }

    /// Behavior 5: a hand-back moved aside accounts for itself, not for a
    /// later one of the same text.
    #[test]
    fn a_later_hand_back_outlives_an_older_one_moved_aside() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            let dir = old.dir.join("steps/s1");
            hand_back(&dir);
            aged(&dir.join("handback.md"), 60);
            fs::rename(dir.join("handback.md"), dir.join("handback-changed.md")).expect("aside");
            hand_back(&dir);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            assert_held(&run, "unrecorded handback.md: ahead s1 doing more ");
            recovered(&run, None);
            let own = run.dir.join("steps/s1");
            fs::rename(own.join("handback.md"), own.join("handback-changed-1.md")).expect("aside");
            assert_eq!(recovered(&run, None)[0], "recovered session 1");
            assert_free(&run);
        }
    }

    fn skill_hand_back(dir: &Path, finished: &str) {
        fs::write(
            dir.join("handback.md"),
            format!("step: s1\nfinished: {finished}\nwaiting for: lane 2\nmerged: none\nwaiting: none\nstopped: none\nissues: none\n"),
        )
        .expect("hand-back");
    }

    /// Behavior 5: a later agent's brief, written in the second of its
    /// hand-back, is no record of it.
    #[test]
    fn a_skill_brief_is_no_record_of_its_own_result() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "k", "s1 skill 2", Some("s"), Says::Ended);
            let mut table = old.table().expect("table");
            table.steps[0].kind = StepKind::Skill;
            old.save_table(&table).expect("table");
            let dir = old.dir.join("steps/s1");
            skill_hand_back(&dir, "yes");
            fs::write(dir.join("brief-skill-2.md"), "x").expect("brief");
            for name in ["brief-skill-2.md", "handback.md"] {
                aged(&dir.join(name), 60);
            }
            // An unrelated checkpoint after both.
            old.write("epic.md", "Plan.\n").expect("checkpoint");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            run.save_table(&table).expect("table");
            assert_held(&run, "unrecorded handback.md: ahead s1 doing finished ");
        }
    }

    /// Behavior 5: once recovery's unfinished skill result is recorded, a
    /// continuation naming the step reports it no more.
    #[test]
    fn a_recorded_skill_result_is_not_ahead_again() {
        for kind in KINDS {
            let (looped, old) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "k", "s1 skill", Some("s"), Says::Ended);
            skill_hand_back(&old.dir.join("steps/s1"), "no");
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let mut table = run.table().expect("table");
            table.steps[0].kind = StepKind::Skill;
            run.save_table(&table).expect("table");
            let file = looped.scratch().join("next.md");
            fs::write(
                &file,
                format!(
                    "#### Where the run stands\nx\n#### First\nCarry {}.\n#### Instructions\nx\n",
                    old.dir.join("steps/s1").display()
                ),
            )
            .expect("continuation");
            let ahead = || {
                lines(carrying::read(&run.dir, Some(&file)))
                    .iter()
                    .filter(|line| line.starts_with("ahead s1 "))
                    .count()
            };
            recovered(&run, None);
            assert_eq!(ahead(), 1);
            lines(steps::skill_record(&StepOnlyArgs {
                run: run.dir.clone(),
                step: "s1".to_owned(),
            }));
            assert_eq!(ahead(), 0);
        }
    }

    /// Behavior 4: an `already-done` hand-back in the successor closes nothing
    /// while an earlier fixer works, and closes its issue once it has ended.
    #[test]
    fn an_already_done_hand_back_closes_nothing_under_a_fixer() {
        for kind in KINDS {
            let (looped, _) = first(kind);
            let n = names(kind);
            let (issue, pr) = (format!("{}#2", n.app), format!("{}{}12", n.app, n.change));
            merged_change(&looped, &issue, &pr, n.epic);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Ended);
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Working);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            let dir = run.step_dir("s1").expect("step");
            already_done(&dir, &pr);
            set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
            let record = || record_s1(&run);
            let now = || {
                let open = looped.world.forge.state().issues[&issue].open;
                (open, run.table().expect("table").steps[0].state)
            };
            let refused = record().map(drop).expect_err("a fixer at work");
            assert!(refused.contains("running agent-f"), "{refused}");
            assert_eq!(now(), (true, StepState::Doing));
            agent(&looped, "f", "s1 fix 2", Some("o"), Says::Ended);
            let printed = lines(record());
            assert!(
                printed.contains(&"next already-done".to_owned()),
                "{printed:?}"
            );
            assert_eq!(now(), (false, StepState::Done));
        }
    }

    /// Behavior 6: the session watches while the last owner of a session
    /// broken before its first checkpoint is at work; once it is quiet,
    /// `recover` asks, frees nothing, and `next` is `blocked`.
    #[test]
    fn a_question_raised_during_a_watch_blocks_the_session() {
        for kind in KINDS {
            let (looped, _) = first(kind);
            agent(&looped, "s", "session 1", None, Says::Ended);
            agent(&looped, "o", "s1 own", Some("s"), Says::Working);
            break_off(&looped);
            let run = session(&looped, kind, 2);
            // The drafted successor has nothing else to do.
            let mut table = run.table().expect("table");
            table.steps[1].state = StepState::Done;
            run.save_table(&table).expect("table");
            let verdict = || lines(next(&run)).pop().expect("verdict");
            let watched = recovered(&run, None);
            assert_eq!(watched.len(), 1, "{watched:?}");
            assert_eq!(verdict(), "wait");
            agent(&looped, "o", "s1 own", Some("s"), Says::Quiet);
            assert_eq!(recovered(&run, None)[0], "asked q1 s1");
            assert_eq!(verdict(), "blocked");
        }
    }

    fn hand_back(dir: &Path) {
        fs::write(
            dir.join("handback.md"),
            "step: s1\nverdict: more\nmr: -\nhead: -\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: implement the rest\nleft: none\n",
        )
        .expect("hand-back");
    }

    /// An `already-done` hand-back by `pr` in the step directory `dir`.
    fn already_done(dir: &Path, pr: &str) {
        hand_back(dir);
        let file = dir.join("handback.md");
        let text = fs::read_to_string(&file)
            .expect("hand-back")
            .replace("verdict: more", "verdict: already-done")
            .replace("done_by: -", &format!("done_by: {pr}"))
            .replace("next: implement the rest", "next: -");
        fs::write(file, text).expect("hand-back");
    }

    /// The open leaf `issue` of `epic`, and the merged change `pr`.
    fn merged_change(looped: &Loop, issue: &str, pr: &str, epic: &str) {
        let forge = &looped.world.forge;
        forge.add_project(issue.split('#').next().expect("project"));
        forge.add_issue(issue, "Leaf", "A leaf.\n");
        forge.add_change(pr, "done-branch", &"a".repeat(40));
        let mut state = forge.state();
        state.issues.get_mut(issue).expect("issue").parent = Some(epic.to_owned());
        let change = state.changes.get_mut(pr).expect("change");
        change.state = ChangeState::Merged;
        change.merge_commit = Some("b".repeat(40));
        drop(state);
    }

    fn record_s1(run: &Run) -> Verb {
        dispatch(ImplementEpicCommand::Record(RecordArgs {
            run: run.dir.clone(),
            step: "s1".to_owned(),
            check: false,
            reply: None,
        }))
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
