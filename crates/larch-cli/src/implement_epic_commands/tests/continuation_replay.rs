//! Acceptance 8 of #9168, on both fake forges: a session whose checkpoints
//! fail (the forge out) records two hand-backs and ends `blocked`; the next
//! session carries them, replays them, and reaches the state a session
//! whose forge never failed reaches.
#[cfg(test)]
mod continuation_replay_tests {
    use super::super::{
        block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        FileArgs, Run, StepOnlyArgs, carrying, checkpoint::checkpoint_with, steps,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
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

    fn checkpoint(looped: &Loop, run: &Run) -> Result<Vec<String>, String> {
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
    fn end(looped: &Loop, run: &Run, verdict: &str, text: &str) -> String {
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
    fn session_two(looped: &Loop) -> (Run, String) {
        let started = looped.start();
        let run = Run {
            dir: looped.run(2, value(&started, "id")),
        };
        (run, value(&started, "continuation").to_owned())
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
