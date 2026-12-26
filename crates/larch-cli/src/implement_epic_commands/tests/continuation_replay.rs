//! Acceptance 8 of #9168, on both fake forges: a session whose checkpoints
//! fail (the forge out) records two hand-backs and ends `blocked`; the next
//! session carries them, replays them, and reaches the state a session
//! whose forge never failed reaches.
#[cfg(test)]
pub(super) mod continuation_replay_tests {
    use super::super::{
        block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        FileArgs, ImplementEpicCommand, Run, StepArgs, StepOnlyArgs, carrying,
        checkpoint::checkpoint_with, steps, unfinished,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
        utc_now,
    };
    use std::{fmt::Write as _, fs, time::SystemTime};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    /// The steps the owners hand back, each with its leaf and PR number.
    const OWNED: [(&str, u32, u32); 2] = [("s2", 2, 50), ("s3", 3, 51)];

    fn pr(kind: ForgeKind, number: u32) -> String {
        format!("{}{}{number}", names(kind).app, names(kind).change)
    }

    /// Session 1's run of an epic with leaves `#2` and `#3`: `s2` doing at
    /// PR 50 and `s3` in review at PR 51, both running, checkpointed once
    /// with the forge up.
    fn session_one(looped: &Loop, kind: ForgeKind) -> Run {
        let n = names(kind);
        looped.world.forge.add_project(n.app);
        let mut table = Vec::new();
        for (name, number, change) in OWNED {
            let issue = format!("{}#{number}", n.app);
            looped.world.forge.add_issue(&issue, "Leaf", "A leaf.\n");
            looped
                .world
                .forge
                .state()
                .issues
                .get_mut(&issue)
                .expect("leaf")
                .parent = Some(n.epic.to_owned());
            let mut step = Step::new(name, StepKind::Issue, Some(&issue));
            step.state = if name == "s2" {
                StepState::Doing
            } else {
                StepState::Review
            };
            step.mr = vec![pr(kind, change)];
            step.head = vec![HEAD.to_owned()];
            step.decided_alone = Some(0);
            table.push(step);
        }
        let id = value(&looped.start(), "id").to_owned();
        let run = Run {
            dir: looped.run(1, &id),
        };
        let mut table = StateTable::new(table);
        table.protocol = 2;
        run.save_table(&table).expect("table");
        run.write("running", "s2\ns3\n").expect("running");
        checkpoint(looped, &run).expect("first checkpoint");
        run
    }

    pub(in crate::implement_epic_commands::tests) fn checkpoint(
        looped: &Loop,
        run: &Run,
    ) -> Result<Vec<String>, String> {
        let transcripts = looped.world.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint_with(
            looped.world.dyn_forge(),
            &looped.world.pace,
            run,
            Some(&transcripts),
            false,
            false,
            None,
        ))
        .map(|outcome| outcome.lines)
    }

    /// The owner of `step` hands back `agreed` at PR `change`, the file
    /// timed by the clock a record line is.
    fn hand_back(kind: ForgeKind, run: &Run, step: &str, change: u32) {
        let mut text = String::new();
        for (key, value) in [
            ("step", step),
            ("verdict", "agreed"),
            ("mr", &pr(kind, change)),
            ("head", HEAD),
            ("merged", "-"),
            ("landing", "-"),
            ("approvals", "none"),
            ("done_by", "-"),
            ("red_after", "0"),
            ("risk", "moderate the parser"),
            ("reviewers", "review 1 codex cursor"),
            ("contested", "0"),
            ("settled", "-"),
            ("rounds", "2"),
            ("blocking", "1"),
            ("other", "0"),
            ("capped", "0"),
            ("decided_alone", "2"),
            ("escalate", "none"),
            ("found", "none"),
            ("next", "-"),
            ("left", "none"),
        ] {
            let _ = writeln!(text, "{key}: {value}");
        }
        let path = run.step_dir(step).expect("dir").join("handback.md");
        super::super::reviewed_for(&run.step_dir(step).expect("dir"), &text);
        fs::write(&path, text).expect("hand-back");
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(SystemTime::now()))
            .expect("mtime");
    }

    fn record(run: &Run, step: &str) -> Vec<String> {
        lines(steps::record(&StepOnlyArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
        }))
    }

    /// Check `text` as session 1's continuation and hand the session back
    /// with `verdict`; `loop-end`'s first line.
    pub(in crate::implement_epic_commands::tests) fn end(
        looped: &Loop,
        run: &Run,
        verdict: &str,
        text: &str,
    ) -> String {
        let draft = run.dir.join("next.md");
        fs::write(&draft, text).expect("draft");
        lines(steps::continuation(&FileArgs {
            run: run.dir.clone(),
            file: draft,
        }));
        let file = run.dir.join("continue.md");
        looped.hand_back(1, verdict, &run.dir, &file.display().to_string(), "none");
        looped.end().remove(0)
    }

    /// Session 2's run and the continuation `loop-start` gave it.
    pub(in crate::implement_epic_commands::tests) fn session_two(looped: &Loop) -> (Run, String) {
        let started = looped.start();
        let run = Run {
            dir: looped.run(2, value(&started, "id")),
        };
        (run, value(&started, "continuation").to_owned())
    }

    /// Session 1 stops between the state and the receipt of `s3`'s
    /// hand-back; session 2 carries its directory.
    fn carried_in_part(kind: ForgeKind) -> (Loop, Run, Run) {
        carried_after(kind, |_, _| {})
    }

    /// [`carried_in_part`], with `change` made to session 1's run between the
    /// stop and its checkpoint.
    fn carried_after(kind: ForgeKind, change: impl FnOnce(&Loop, &Run)) -> (Loop, Run, Run) {
        let looped = Loop::new(kind);
        let r1 = session_one(&looped, kind);
        hand_back(kind, &r1, "s2", 50);
        assert_eq!(record(&r1, "s2"), ["next agreed"]);
        hand_back(kind, &r1, "s3", 51);
        let dir = r1.step_dir("s3").expect("dir");
        let handback = dir.join("handback.md");
        let text = fs::read_to_string(&handback).expect("text");
        fs::write(&handback, text.replace("red_after: 0", "red_after: 1")).expect("reds");
        fs::write(dir.join("brief-own.md"), "x").expect("brief");
        let receipt = dir.join("recorded.tsv");
        fs::create_dir(&receipt).expect("no receipt");
        steps::record(&StepOnlyArgs {
            run: r1.dir.clone(),
            step: "s3".to_owned(),
        })
        .map(drop)
        .expect_err("no receipt");
        fs::remove_dir(&receipt).expect("receipt");
        change(&looped, &r1);
        let checkpoint = checkpoint(&looped, &r1).expect("checkpoint");
        assert!(
            checkpoint.contains(&"unrecorded s3".to_owned()),
            "{checkpoint:?}"
        );
        let text = |paths: &str| {
            format!(
                "#### Where the run stands\ns3 is recorded in part.\n#### First\nRecord it{paths}.\n#### Instructions\nnone.\n"
            )
        };
        let unnamed = steps::check_continuation_for(&r1, &text(""), true).expect_err("unnamed");
        assert!(unnamed.contains("s3"), "{unnamed}");
        let named = text(&format!(": {}", dir.display()));
        end(&looped, &r1, "next", &named);
        let (r2, file) = session_two(&looped);
        // Whatever the time of the checkpoint, the recording is not in it.
        r2.write("epic-checkpoint", "2999-01-01T00:00:00Z\n")
            .expect("checkpoint");
        let carried = lines(carrying::read(&r2.dir, Some(file.as_ref())));
        let own = r2.dir.join("steps/s3/handback.md");
        assert!(
            ["review agreed", "merged merged"]
                .iter()
                .any(|at| carried.contains(&format!("ahead s3 {at} {}", own.display()))),
            "{carried:?}"
        );
        (looped, r1, r2)
    }

    fn held(run: &Run) -> bool {
        lines(steps::next(run)).contains(
            &"recording s3 agreed: an earlier session's, to record from this run's state; run record --step s3"
                .to_owned(),
        )
    }

    #[test]
    fn a_carried_recording_is_held_checked_and_recorded_once_on_both_forges() {
        for kind in KINDS {
            let (_looped, _r1, run) = carried_in_part(kind);
            let dir = run.step_dir("s3").expect("dir");
            let handback = dir.join("handback.md");
            let row = || run.table().expect("table").get("s3").expect("s3").clone();
            assert!(held(&run));
            assert_eq!((row().state, row().red_after), (StepState::Review, 0));
            let review = |operation: &str| {
                unfinished::admit(&ImplementEpicCommand::Step(StepArgs {
                    run: run.dir.clone(),
                    operation: operation.to_owned(),
                    step: "s3".to_owned(),
                    argument: None,
                }))
            };
            assert_eq!(review("review"), Ok(()));
            review("start").expect_err("held");

            // Another text, or a later owner's, takes its place in no way.
            let refused = |why: &str| {
                let error = steps::record(&StepOnlyArgs {
                    run: run.dir.clone(),
                    step: "s3".to_owned(),
                })
                .map(drop)
                .expect_err(why);
                assert!(error.contains(why), "{error}");
                assert!(held(&run));
                assert_eq!(row().state, StepState::Review);
            };
            let copy = fs::read_to_string(dir.join("recording.md")).expect("copy");
            let edited = copy.replace("contested: 0", "contested: 1");
            fs::write(&handback, edited).expect("edited");
            refused("not the hand-back whose recording began");
            fs::write(&handback, &copy).expect("copy");
            fs::write(dir.join("brief-own-2.md"), "x").expect("brief");
            refused("`s3 own 2`");
            fs::remove_file(dir.join("brief-own-2.md")).expect("brief");

            super::super::reviewed_at(&dir, HEAD);
            fs::remove_file(dir.join("carried")).expect("carried");
            assert_eq!(record(&run, "s3"), ["next agreed"]);
            assert_eq!((row().state, row().red_after), (StepState::Agreed, 1));
            assert!(!held(&run) && !dir.join("recording.json").exists());
            assert!(record(&run, "s3")[0].starts_with("replay s3: "));
            assert_eq!(row().red_after, 1);
        }
    }

    /// What an earlier larch left unclear stays so through this larch's
    /// checkpoint and into a new session, its question asked or not.
    #[test]
    fn an_earlier_larchs_unclear_agreement_is_asked_about_in_the_next_session() {
        for asked in [false, true] {
            let (_looped, _r1, run) = carried_after(ForgeKind::GitHub, |_, r1| {
                let dir = r1.step_dir("s3").expect("dir");
                fs::remove_file(dir.join("recording.json")).expect("recording");
                let _ = fs::remove_file(dir.join("handback-recorded"));
                fs::remove_file(r1.dir.join("recordings-kept")).expect("earlier larch");
                if asked {
                    recorded(r1).expect_err("unclear");
                }
            });
            let row = || run.table().expect("table").get("s3").expect("s3").clone();
            assert_eq!((row().state, row().red_after), (StepState::Review, 1));
            for _ in 0..2 {
                let why = recorded(&run).expect_err("unclear");
                assert!(why.contains("question q1 holds the step"), "{why}");
                assert_eq!((row().state, row().red_after), (StepState::Review, 1));
            }
            let dir = run.step_dir("s3").expect("dir");
            run.write("waiting.tsv", "").expect("waiting");
            let line = format!("- {} answer: q1 holds s3: yes, counted", utc_now());
            run.log("s3", &line).expect("log");
            recorded(&run).expect_err("not applied");
            let handback = dir.join("handback.md");
            let text = fs::read_to_string(&handback).expect("text");
            fs::write(&handback, text.replace("red_after: 1", "red_after: 0")).expect("applied");
            super::super::reviewed_at(&dir, HEAD);
            fs::remove_file(dir.join("carried")).expect("carried");
            assert_eq!(record(&run, "s3"), ["next agreed"]);
            assert_eq!((row().state, row().red_after), (StepState::Agreed, 1));
        }
    }

    fn recorded(run: &Run) -> Result<(), String> {
        steps::record(&StepOnlyArgs {
            run: run.dir.clone(),
            step: "s3".to_owned(),
        })
        .map(drop)
    }

    /// A recording that began on a merged row, as a later owner's of a merged
    /// step does, is held and checked in the next session too.
    #[test]
    fn a_carried_recording_begun_on_a_merged_row_is_checked_and_held() {
        let (_looped, _r1, run) = carried_after(ForgeKind::GitHub, |looped, r1| {
            let commit = "c0ffee1".repeat(6)[..40].to_owned();
            let pr = pr(ForgeKind::GitHub, 51);
            looped.world.add_merged(&pr, "3-leaf", HEAD, &commit);
            let dir = r1.step_dir("s3").expect("dir");
            let handback = dir.join("handback.md");
            let text = fs::read_to_string(&handback)
                .expect("text")
                .replace("verdict: agreed", "verdict: merged");
            let text = text
                .replace("merged: -", &format!("merged: {commit}"))
                .replace("landing: -", "landing: merged");
            fs::remove_file(dir.join("recording.json")).expect("given up");
            fs::write(&handback, &text).expect("merged");
            recorded(r1).expect("merged");
            // Another owner's, of the same text.
            fs::write(&handback, &text).expect("again");
            fs::File::options()
                .write(true)
                .open(&handback)
                .and_then(|file| file.set_modified(SystemTime::now()))
                .expect("mtime");
            let receipt = dir.join("recorded.tsv");
            let earlier = fs::read(&receipt).expect("receipt");
            fs::remove_file(&receipt).expect("receipt");
            fs::create_dir(&receipt).expect("no receipt");
            recorded(r1).expect_err("no receipt");
            fs::remove_dir(&receipt).expect("receipt");
            fs::write(&receipt, earlier).expect("receipt");
        });
        let dir = run.step_dir("s3").expect("dir");
        let row = || run.table().expect("table").get("s3").expect("s3").clone();
        let reds = row().red_after;
        let held = || {
            lines(steps::next(&run))
                .iter()
                .any(|line| line.starts_with("recording s3 merged: an earlier session's"))
        };
        assert_eq!(row().state, StepState::Merged);
        assert!(held());
        let handback = dir.join("handback.md");
        let text = fs::read_to_string(&handback).expect("text");
        fs::write(&handback, text.replace("red_after: 1", "red_after: 2")).expect("edited");
        let why = recorded(&run).expect_err("edited");
        assert!(
            why.contains("not the hand-back whose recording began"),
            "{why}"
        );
        fs::write(&handback, &text).expect("text");
        fs::write(dir.join("brief-own-2.md"), "x").expect("brief");
        let why = recorded(&run).expect_err("later owner");
        assert!(why.contains("`s3 own 2`"), "{why}");
        fs::remove_file(dir.join("brief-own-2.md")).expect("brief");
        assert!(held());
        recorded(&run).expect("recorded");
        assert_eq!(row().red_after, reds + 1);
        assert!(!held());
    }

    /// A carried hand-back at the step's state is asked about only when an
    /// earlier larch, which marked no run, may have recorded it.
    #[test]
    fn a_carried_hand_back_is_unclear_only_from_an_earlier_larchs_run() {
        let (_looped, r1, run) = carried_in_part(ForgeKind::GitHub);
        let dir = run.step_dir("s3").expect("dir");
        fs::remove_file(dir.join("recording.json")).expect("recording");
        let mut table = run.table().expect("table");
        let row = table.get_mut("s3").expect("s3");
        (row.state, row.red_after) = (StepState::Agreed, 1);
        run.save_table(&table).expect("save");
        let recording = || {
            lines(steps::next(&run))
                .into_iter()
                .any(|line| line.starts_with("recording s3 agreed: "))
        };
        assert!(!recording());
        fs::remove_file(r1.dir.join("recordings-kept")).expect("earlier larch");
        assert!(recording());
    }

    fn the_forge_comes_back(kind: ForgeKind) {
        // The forge never fails: what session 2 starts from.
        let clean = Loop::new(kind);
        let run = session_one(&clean, kind);
        for (step, _, change) in OWNED {
            hand_back(kind, &run, step, change);
            assert_eq!(record(&run, step), ["next agreed"]);
            checkpoint(&clean, &run).expect("checkpoint");
        }
        let text = "#### Where the run stands\nBoth owners handed back.\n#### First\nLand s2 and s3.\n#### Instructions\nnone.\n";
        assert_eq!(
            end(&clean, &run, "next", text),
            "start\t".to_owned() + &run.dir.join("continue.md").display().to_string()
        );
        let (want, _) = session_two(&clean);
        let want_next = lines(steps::next(&want));

        // The forge is out after the first checkpoint: two hand-backs are
        // recorded, every later checkpoint fails, and the session ends
        // blocked with a continuation the epic never got.
        let failed = Loop::new(kind);
        let r1 = session_one(&failed, kind);
        failed
            .world
            .forge
            .state()
            .failing
            .insert("write_epic_body".to_owned());
        let body = |looped: &Loop| looped.world.forge.state().issues[looped.epic].body.clone();
        let checkpointed = body(&failed);
        for (step, _, change) in OWNED {
            hand_back(kind, &r1, step, change);
            assert_eq!(record(&r1, step), ["next agreed"]);
            assert!(checkpoint(&failed, &r1).is_err(), "the forge is out");
            assert_eq!(body(&failed), checkpointed);
        }
        let step_dir = |step: &str| r1.dir.join("steps").join(step).display().to_string();
        let text = format!(
            "#### Where the run stands\nBlocked: the forge is out; no checkpoint reached the epic after the first.\n#### First\nCarry and replay {} and {}.\n#### Instructions\nnone.\n",
            step_dir("s2"),
            step_dir("s3")
        );
        failed.world.forge.state().failing.clear();
        assert_eq!(
            end(&failed, &r1, "blocked", &text),
            "stop\tblocked\ta reason"
        );

        // Session 2 starts from the older state, carries, and replays.
        let (r2, file) = session_two(&failed);
        assert_eq!(file, r1.dir.join("continue.md").display().to_string());
        let before = r2.table().expect("table");
        assert_eq!(before.get("s2").expect("s2").state, StepState::Doing);
        let carried = lines(carrying::read(&r2.dir, Some(file.as_ref())));
        let ahead: Vec<String> = carried
            .iter()
            .filter(|line| line.starts_with("ahead "))
            .cloned()
            .collect();
        let own = |step: &str| r2.dir.join("steps").join(step).join("handback.md");
        assert_eq!(
            ahead,
            [
                format!("ahead s2 doing agreed {}", own("s2").display()),
                format!("ahead s3 review agreed {}", own("s3").display()),
            ],
            "{carried:?}"
        );
        // The carried review files count once fetched from the PRs: here
        // written as the fetch would, no longer carried.
        for (step, _, _) in OWNED {
            let dir = r2.step_dir(step).expect("dir");
            super::super::reviewed_at(&dir, HEAD);
            fs::remove_file(dir.join("carried")).expect("carried");
        }
        for (step, _, _) in OWNED {
            assert_eq!(record(&r2, step), ["next agreed"]);
        }
        assert_eq!(r2.table().expect("table"), want.table().expect("table"));
        assert_eq!(lines(steps::next(&r2)), want_next);
    }

    #[test]
    fn a_session_after_the_forge_was_out_reaches_the_same_state_on_both_forges() {
        for kind in KINDS {
            the_forge_comes_back(kind);
        }
    }
}
