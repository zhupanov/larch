//! `continuation-read` (#9168): carrying step files from earlier runs on
//! this machine, the provenance refusals, and the `ahead` lines.
#[cfg(test)]
mod continuation_read_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        Run, StartRunArgs,
        bindings::set_test_var,
        carrying,
        checkpoint::{checkpoint, start_run},
        round_files::read_carried,
        steps::check_continuation_for,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fs, path::Path};

    const EPIC: &str = "acme/tools#9";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A run directory `name` under `root` of `epic`, with step `s3`.
    fn run_dir(root: &Path, name: &str, epic: &str, state: StepState) -> Run {
        let run = Run {
            dir: root.join(name),
        };
        fs::create_dir_all(run.dir.join("steps")).expect("run");
        run.write("epic", &format!("{epic}\n")).expect("epic");
        run.write("protocol", "2\n").expect("protocol");
        run.write("run.tsv", &format!("epic\t{epic}\nsession\t1\n"))
            .expect("run.tsv");
        let mut step = Step::new("s3", StepKind::Issue, Some("acme/tools#3"));
        step.state = state;
        if state == StepState::Review {
            step.mr = vec!["acme/tools#30".to_owned()];
            step.head = vec![HEAD.to_owned()];
        }
        let mut table = StateTable::new(vec![step]);
        table.protocol = 2;
        run.save_table(&table).expect("table");
        run
    }

    fn put(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("write");
    }

    fn continuation(paths: &[String]) -> String {
        format!(
            "#### Where the run stands\nBlocked.\n#### First\nCarry {}.\n#### Instructions\nnone.\n",
            paths.join(", ")
        )
    }

    fn read(run: &Run, text: &str) -> Result<Vec<String>, String> {
        let file = run.dir.parent().expect("root").join("next.md");
        fs::write(&file, text).expect("continuation");
        carrying::read(&run.dir, Some(&file)).map(|outcome| outcome.lines)
    }

    fn handback() -> String {
        format!(
            "step: s3\nverdict: agreed\nmr: acme/tools#30\nhead: {HEAD}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
        )
    }

    /// A work outside steps (#9184) is carried into a new run, which has no
    /// directory of it yet; its run's calls and their counts are not.
    #[test]
    fn carries_a_works_directory_into_a_new_run() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = fs::canonicalize(temp.path()).expect("root");
        let r1 = run_dir(&root, "r1", EPIC, StepState::Todo);
        let r2 = run_dir(&root, "r2", EPIC, StepState::Todo);
        let work = r1.dir.join("steps/@q6");
        let kept = ["answer-1-codex.md", "review-left.md", "session-codex.md"];
        for rel in kept {
            put(&work, rel, rel);
        }
        let never = [
            "calling",
            "cli-usage.tsv",
            "priced-rows",
            "unrecorded-calls",
        ];
        for rel in never {
            put(&work, rel, "never");
        }
        assert!(!r2.dir.join("steps/@q6").exists());
        let lines = read(
            &r2,
            &continuation(&[format!("{}/r1/steps/@q6", root.display())]),
        )
        .expect("read");
        assert_eq!(
            lines,
            vec![
                format!("continuation {}", r2.dir.join("continued.md").display()),
                format!("carried 3 {}", r1.dir.display()),
            ]
        );
        let own = r2.dir.join("steps/@q6");
        for rel in kept {
            assert_eq!(fs::read_to_string(own.join(rel)).expect("carried"), rel);
        }
        for rel in never {
            assert!(!own.join(rel).exists(), "{rel}");
        }
        // A work the earlier run has no directory of is refused.
        let error = read(
            &r2,
            &continuation(&[format!("{}/r1/steps/@q7", root.display())]),
        )
        .expect_err("no work q7 in r1");
        assert!(error.contains("records no such step"), "{error}");
    }

    /// A work not ended (#9184) is under way: a continuation written in its
    /// run names its directory, until the work has its `result`.
    #[test]
    fn a_work_under_way_is_held_to_its_run() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = fs::canonicalize(temp.path()).expect("root");
        let r1 = run_dir(&root, "r1", EPIC, StepState::Todo);
        let work = r1.dir.join("steps/@q6");
        put(&work, "session-codex.md", "a session");
        let error = check_continuation_for(&r1, &continuation(&[]), true)
            .expect_err("the work is not named");
        assert!(error.contains("work @q6 is under way"), "{error}");
        let named = continuation(&[format!("{}/r1/steps/@q6", root.display())]);
        check_continuation_for(&r1, &named, true).expect("named");
        put(&work, "result", "agreed 1\n");
        check_continuation_for(&r1, &continuation(&[]), true).expect("ended");
    }

    #[test]
    fn carries_a_named_step_directory() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = fs::canonicalize(temp.path()).expect("root");
        let r1 = run_dir(&root, "r1", EPIC, StepState::Todo);
        let r2 = run_dir(&root, "r2", EPIC, StepState::Todo);
        let s3 = r1.dir.join("steps/s3");
        for rel in ["fix.patch", "log.md", "a.txt", "sub/round-1.md", "kept.md"] {
            put(&s3, rel, rel);
        }
        for rel in [
            "deadline",
            "landing.lock",
            ".tmp",
            "cli-usage.tsv",
            "clones/reviewer-1/src/x.rs",
            "bgjob/ci-s3-1.daemon-status.env",
        ] {
            put(&s3, rel, "never");
        }
        put(&r2.dir.join("steps/s3"), "kept.md", "own");
        let r3 = run_dir(&root, "r3", EPIC, StepState::Todo);
        put(&r3.dir.join("steps/s3"), "fix.patch", "other");
        let lines = read(
            &r2,
            &continuation(&[
                format!("{}/r1/steps/s3", root.display()),
                format!("{}/r1/steps/s3/nope.patch", root.display()),
                format!("{}/r1/steps/s3/clones/reviewer-1/src/x.rs", root.display()),
                format!("{}/r3/steps/s3", root.display()),
                format!("{}/r9/steps/s3", root.display()),
            ]),
        )
        .expect("read");
        let r = |name: &str| root.join(name).display().to_string();
        assert_eq!(
            lines,
            vec![
                format!("continuation {}", r2.dir.join("continued.md").display()),
                format!("carried 4 {}", r("r1")),
                format!("missing s3/nope.patch {}", r("r1")),
                format!("carried 0 {}", r("r3")),
                format!("conflict s3/fix.patch {}", r("r3")),
                format!("absent {}", r("r9")),
            ]
        );
        let own = r2.dir.join("steps/s3");
        assert_eq!(fs::read_to_string(own.join("kept.md")).expect("own"), "own");
        assert_eq!(
            fs::read_to_string(own.join("fix.patch")).expect("first"),
            "fix.patch"
        );
        assert_eq!(
            read_carried(&own).expect("carried").names,
            ["a.txt", "fix.patch", "log.md", "sub/round-1.md"]
        );
        for rel in [
            "deadline",
            "landing.lock",
            ".tmp",
            "cli-usage.tsv",
            "clones",
            "bgjob",
        ] {
            assert!(!own.join(rel).exists(), "{rel}");
        }
        assert_eq!(
            fs::metadata(own.join("a.txt"))
                .and_then(|m| m.modified())
                .ok(),
            fs::metadata(s3.join("a.txt"))
                .and_then(|m| m.modified())
                .ok()
        );
    }

    /// A copy cut short at any point leaves no file the list does not name,
    /// and reading the continuation again finishes it.
    #[test]
    fn a_copy_cut_short_leaves_only_listed_files() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = fs::canonicalize(temp.path()).expect("root");
        let r1 = run_dir(&root, "r1", EPIC, StepState::Todo);
        let files = ["a/findings-1.md", "findings-2.md", "z/findings-3.md"];
        for rel in files {
            put(&r1.dir.join("steps/s3"), rel, rel);
        }
        let whole = continuation(&[format!("{}/r1/steps/s3", root.display())]);
        // In the way: of the list, of the first copy, of the last copy.
        for (index, (block, listed, copied)) in [("carried/x", 0, 0), ("a", 3, 0), ("z", 3, 2)]
            .into_iter()
            .enumerate()
        {
            let run = run_dir(&root, &format!("n{index}"), EPIC, StepState::Todo);
            let own = run.dir.join("steps/s3");
            put(&own, block, "in the way");
            read(&run, &whole).expect_err("cut short");
            let list = read_carried(&own).unwrap_or_default().names;
            assert_eq!(list.len(), listed, "{block}: {list:?}");
            let there = files.iter().filter(|rel| own.join(rel).exists()).count();
            assert_eq!(there, copied, "{block}");
            let blocked = own.join(block.split('/').next().expect("name"));
            if blocked.is_dir() {
                fs::remove_dir_all(&blocked).expect("clear");
            } else {
                fs::remove_file(&blocked).expect("clear");
            }
            read(&run, &whole).expect("finished");
            let list = read_carried(&own).expect("list").names;
            assert_eq!(list, files);
            for rel in files {
                assert_eq!(fs::read_to_string(own.join(rel)).expect("copy"), rel);
            }
        }
        // Under another's round lock nothing is listed or copied.
        let run = run_dir(&root, "held", EPIC, StepState::Todo);
        let own = run.dir.join("steps/s3");
        let lock = format!("{} fetch of s3 other\n", std::process::id());
        put(&own, ".round.lock", &lock);
        set_test_var("LARCH_IMPLEMENT_EPIC_ROUND_LOCK_SECONDS", "0");
        let held = read(&run, &whole).expect_err("held");
        assert!(held.contains("is held by"), "{held}");
        assert!(!own.join("carried").exists());
        assert!(!own.join("findings-2.md").exists());
        // On a volume that ignores letter case, this copy would be the list.
        put(&r1.dir.join("steps/s3"), "CARRIED", "");
        let run = run_dir(&root, "case", EPIC, StepState::Todo);
        let own = run.dir.join("steps/s3");
        read(&run, &whole).expect("read");
        let list = read_carried(&own).expect("list").names;
        assert_eq!(list, files);
        // A list no writer finished is made again, and said.
        let run = run_dir(&root, "torn", EPIC, StepState::Todo);
        let own = run.dir.join("steps/s3");
        put(&own, "findings-9.md", "copy or not");
        put(&own, "carried", "findings-9");
        let lines = read(&run, &whole).expect("read");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("rebuilt s3/carried ")),
            "{lines:?}"
        );
        let list = read_carried(&own).expect("list").names;
        assert_eq!(list.first().map(String::as_str), Some("findings-9.md"));
        assert_eq!(list.len(), 4);
    }

    #[test]
    fn refuses_symlinks_other_epics_and_paths_outside_the_root() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = fs::canonicalize(temp.path()).expect("root").join("root");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        let r1 = run_dir(&root, "r1", EPIC, StepState::Todo);
        let r2 = run_dir(&root, "r2", EPIC, StepState::Todo);
        put(&r1.dir.join("steps/s3"), "a.txt", "a");
        std::os::unix::fs::symlink(outside.join("x"), r1.dir.join("steps/s3/link"))
            .expect("symlink");
        let whole = continuation(&[format!("{}/r1/steps/s3", root.display())]);
        let refused = read(&r2, &whole).expect_err("symlink");
        assert!(
            refused.starts_with("continuation-read refused "),
            "{refused}"
        );
        assert!(refused.contains("a symlink"), "{refused}");
        std::os::unix::fs::symlink(&outside, root.join("r5")).expect("symlink");
        let refused = read(
            &r2,
            &continuation(&[format!("{}/r5/steps/s3", root.display())]),
        )
        .expect_err("outside");
        assert!(refused.contains("a symlink"), "{refused}");
        let r4 = run_dir(&root, "r4", "acme/tools&8", StepState::Todo);
        put(&r4.dir.join("steps/s3"), "b.txt", "b");
        let refused = read(
            &r2,
            &continuation(&[format!("{}/r4/steps/s3", root.display())]),
        )
        .expect_err("epic");
        assert!(refused.contains("acme/tools&8"), "{refused}");
        assert!(!r2.dir.join("steps/s3").exists());
    }

    #[test]
    fn reports_hand_backs_the_state_never_recorded() {
        let temp = tempfile::tempdir().expect("tmp");
        let root = fs::canonicalize(temp.path()).expect("root");
        let r1 = run_dir(&root, "r1", EPIC, StepState::Review);
        let r2 = run_dir(&root, "r2", EPIC, StepState::Review);
        let s3 = r1.dir.join("steps/s3");
        put(&s3, "handback.md", &handback());
        put(&r1.dir, "epic.md", "body\n");
        put(
            &s3,
            "recorded.tsv",
            "abc/1\t/x\tagreed\t2020-01-01T00:00:00.000000000Z\nabc/2\t/x\tagreed\t2099-01-01T00:00:00.000000000Z\n",
        );
        let text = continuation(&[format!("{}/r1/steps/s3", root.display())]);
        let lines = read(&r2, &text).expect("read");
        let own = r2.dir.join("steps/s3");
        assert_eq!(
            lines.last().expect("ahead"),
            &format!(
                "ahead s3 review agreed {}",
                own.join("handback.md").display()
            )
        );
        assert_eq!(
            fs::read_to_string(own.join("recorded.tsv")).expect("trimmed"),
            "abc/1\t/x\tagreed\t2020-01-01T00:00:00.000000000Z\n"
        );
        // Replayed, the hand-back is recorded and the step is agreed.
        super::super::reviewed_at(&own, HEAD);
        let recorded =
            crate::implement_epic_commands::recording::record(&r2, "s3", &own).expect("record");
        assert_eq!(recorded.code, 0, "{:?}", recorded.lines);
        let row = r2.table().expect("table");
        assert_eq!(row.get("s3").expect("s3").state, StepState::Agreed);
        let lines = read(&r2, &text).expect("after record");
        assert!(
            !lines.iter().any(|line| line.starts_with("ahead")),
            "{lines:?}"
        );
        // Written before the epic's last checkpoint: held by the state already.
        fs::write(
            own.join("handback.md"),
            handback().replace("rounds: 1", "rounds: 2"),
        )
        .expect("another");
        fs::File::options()
            .write(true)
            .open(own.join("handback.md"))
            .and_then(|file| file.set_modified(std::time::UNIX_EPOCH))
            .expect("old");
        r2.write(carrying::LAST_CHECKPOINT, "2026-12-15T00:00:00Z\n")
            .expect("threshold");
        let lines = read(&r2, &text).expect("again");
        assert!(
            !lines.iter().any(|line| line.starts_with("ahead")),
            "{lines:?}"
        );
        fs::write(own.join("handback.md"), "step: s3\nverdict: nonsense\n").expect("bad");
        let lines = read(&r2, &text).expect("invalid");
        assert!(
            lines.last().expect("invalid").starts_with("invalid s3 "),
            "{lines:?}"
        );
    }

    /// Rule 7's threshold in a protocol-2 run started without `--loop`: a
    /// carried hand-back written before the epic's last checkpoint gives no
    /// `ahead` line, one written after it gives one. On both forges.
    #[test]
    fn a_run_started_without_loop_keeps_the_threshold() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.app);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let leaf = format!("{}#3", n.app);
            world.forge.add_issue(&leaf, "Leaf", "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&leaf)
                .expect("leaf")
                .parent = Some(n.epic.to_owned());
            let transcript = world.claude_session("0b6fd1c2");
            // The epic's state, written by the session started 2026-01-01.
            world.run.write("protocol", "2\n").expect("protocol");
            let mr = format!("{}{}30", n.app, n.change);
            let mut step = Step::new("s3", StepKind::Issue, Some(&leaf));
            step.state = StepState::Review;
            step.mr = vec![mr.clone()];
            step.head = vec![HEAD.to_owned()];
            step.decided_alone = Some(0);
            let mut table = StateTable::new(vec![step]);
            table.protocol = 2;
            world.run.save_table(&table).expect("table");
            let transcripts = world.scratch().join("transcripts");
            fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
            let written = block_on(checkpoint(
                world.dyn_forge(),
                &world.run,
                Some(&transcripts),
                false,
                false,
            ))
            .expect("checkpoint");
            assert!(written.lines[0].starts_with("checkpoint "), "{written:?}");

            let printed = lines(start_run(&StartRunArgs {
                scratch: world.scratch().join("two"),
                epic: n.epic.to_owned(),
                session: 2,
                protocol: 2,
                transcript: Some(transcript),
                session_id: None,
                loop_dir: None,
                limit: None,
            }));
            let run = Run::open(Path::new(
                printed[0].strip_prefix("run ").expect("run line"),
            ))
            .expect("run");
            assert!(!run.exists("run.tsv"), "started without --loop");
            let root = run.dir.parent().expect("root").to_path_buf();
            let r1 = run_dir(&root, "r1", n.epic, StepState::Review);
            let source = r1.dir.join("steps/s3/handback.md");
            put(
                &r1.dir.join("steps/s3"),
                "handback.md",
                &handback().replace("acme/tools#30", &mr),
            );
            let text = continuation(&[format!("{}/r1/steps/s3", root.display())]);
            let aged = |when: std::time::SystemTime| {
                fs::File::options()
                    .write(true)
                    .open(&source)
                    .and_then(|file| file.set_modified(when))
                    .expect("aged");
                let _ = fs::remove_dir_all(run.dir.join("steps/s3"));
                read(&run, &text).expect("read")
            };
            let before = aged(std::time::UNIX_EPOCH);
            assert!(
                !before.iter().any(|line| line.starts_with("ahead")),
                "{before:?}"
            );
            let after = aged(std::time::SystemTime::now());
            assert_eq!(
                after.last().expect("ahead"),
                &format!(
                    "ahead s3 review agreed {}",
                    run.dir.join("steps/s3/handback.md").display()
                ),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_protocol_one_run_carries_nothing() {
        let temp = tempfile::tempdir().expect("tmp");
        let run = Run {
            dir: temp.path().join("r1"),
        };
        fs::create_dir_all(&run.dir).expect("run");
        run.write("epic", &format!("{EPIC}\n")).expect("epic");
        assert!(carrying::read(&run.dir, None).is_err());
    }
}
