//! Deleting a merged step's clones (#9250) on both forges, and freeing the
//! build output of an open step's ended agents (#9467).
#[cfg(test)]
mod cleanup_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names};
    use crate::implement_epic_commands::{
        BriefArgs, CleanArgs, Run, StepOnlyArgs,
        checkpoint::checkpoint,
        cleaning::{self, clean_step},
        clone::claim,
        landing::{land, record_landing},
        steps,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{ChangeState, ForgeKind},
        table::{StateTable, Step, StepKind, StepState},
    };
    use std::{fs, path::Path};

    const RECORDS: [&str; 6] = [
        "log.md",
        "handback.md",
        "brief-implement.md",
        "findings-1.md",
        "answers-1.md",
        "bgjob-land/status",
    ];

    /// A world with step `s1` in `state` on one PR at `abcdef1`, green CI.
    fn world(kind: ForgeKind, state: StepState) -> (World, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        world.forge.add_project(n.app);
        let pr = format!("{}{}7", n.app, n.change);
        world.forge.add_change(&pr, "feature", "abcdef1");
        world.forge.script_checks(
            n.app,
            "abcdef1",
            vec![vec![check("test", Conclusion::Success)]],
        );
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.app)));
        step.state = state;
        step.mr = vec![pr.clone()];
        step.head = vec!["abcdef1".to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        (world, pr)
    }

    /// What cargo leaves in `clone`: 4096 bytes, and its mark, empty.
    fn build(clone: &Path) {
        fs::create_dir_all(clone.join("target/debug")).expect("target");
        fs::write(clone.join("target/debug/larch"), vec![0_u8; 4096]).expect("binary");
        fs::write(clone.join("target/CACHEDIR.TAG"), "").expect("mark");
    }

    /// Write owner `brief` in a step directory, `age` seconds ago.
    fn owner_brief(step_dir: &Path, brief: &str, age: u64) {
        let path = step_dir.join(brief);
        fs::write(&path, "brief\n").expect("brief");
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| {
                file.set_modified(
                    std::time::SystemTime::now() - std::time::Duration::from_secs(age),
                )
            })
            .expect("time");
    }

    /// The checkpoint's lines on the step's clones.
    fn checkpoint_cleaning(world: &World) -> Vec<String> {
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            None,
            false,
            false,
        ))
        .expect("checkpoint");
        outcome
            .lines
            .into_iter()
            .filter(|line| {
                ["removed ", "freed ", "busy ", "kept "]
                    .iter()
                    .any(|word| line.starts_with(word))
            })
            .collect()
    }

    /// A clone whose build output is gone and whose rest is there.
    fn assert_only_build_output_gone(clone: &Path) {
        assert!(!clone.join("target").exists(), "{}", clone.display());
        assert!(clone.join(".git/HEAD").is_file());
        assert!(clone.join(".git/scratch").is_dir());
    }

    /// A clone with a build tree under a step directory, beside its records.
    fn clone_in(step_dir: &Path, word: &str) -> std::path::PathBuf {
        let clone = cleaning::new_clone_dir(step_dir, word).expect("clone dir");
        fs::create_dir_all(clone.join(".git/scratch")).expect("git");
        fs::write(clone.join(".git/HEAD"), "ref: refs/heads/feature\n").expect("head");
        build(&clone);
        for record in RECORDS {
            let path = step_dir.join(record);
            fs::create_dir_all(path.parent().expect("parent")).expect("record dir");
            if !path.exists() {
                fs::write(&path, "kept\n").expect("record");
            }
        }
        clone
    }

    fn args(world: &World) -> CleanArgs {
        CleanArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: Vec::new(),
        }
    }

    fn assert_records_kept(step_dir: &Path) {
        for record in RECORDS {
            assert!(step_dir.join(record).is_file(), "{record} was deleted");
        }
    }

    #[test]
    fn a_merged_hand_back_frees_the_clones_and_keeps_the_records() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = world(kind, StepState::Doing);
            let dir = world.run.step_dir("s1").expect("dir");
            let implement = clone_in(&dir, "implement");
            let review = clone_in(&dir, "review");
            assert!(implement.ends_with("clones/implement-1"));
            assert!(
                cleaning::clean(&args(&world)).is_err(),
                "a doing step with an open PR is no merged step"
            );
            assert!(implement.is_dir());
            let handback = format!(
                "step: s1\nverdict: merged\nmr: {pr}\nhead: abcdef1\nmerged: 0123abc\nlanding: merged s1\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\nescalate: none\nfound: none\n"
            );
            fs::write(dir.join("handback.md"), handback).expect("handback");
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
            }));
            assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
            let cleaned = lines(cleaning::clean(&args(&world)));
            assert!(
                cleaned.contains(&format!("removed {} 4120", implement.display())),
                "{cleaned:?}"
            );
            assert!(
                cleaned
                    .iter()
                    .any(|line| line.starts_with(&format!("removed {} ", review.display())))
            );
            assert_eq!(cleaned.last().map(String::as_str), Some("freed s1 8240"));
            assert!(!implement.exists() && !review.exists());
            assert_records_kept(&dir);
            let again = lines(cleaning::clean(&args(&world)));
            assert_eq!(again, ["freed s1 0"]);
        }
    }

    #[test]
    fn a_driver_landing_frees_every_session_s_clones_of_the_step() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _) = world(kind, StepState::Agreed);
            let dir = world.run.step_dir("s1").expect("dir");
            let fix = clone_in(&dir, "fix");
            // An earlier session of the same epic, and a run of another epic.
            let earlier = Run {
                dir: world.scratch().join("earlier"),
            };
            fs::create_dir_all(&earlier.dir).expect("earlier");
            earlier
                .write("epic", &world.run.read("epic"))
                .expect("epic");
            let earlier_dir = earlier.step_dir("s1").expect("dir");
            let old = clone_in(&earlier_dir, "implement");
            let other = Run {
                dir: world.scratch().join("other"),
            };
            fs::create_dir_all(&other.dir).expect("other");
            other.write("epic", "o/other#9\n").expect("epic");
            let foreign = clone_in(&other.step_dir("s1").expect("dir"), "implement");
            let output = block_on(land(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &FakeWorkspace::default(),
                "s1",
            ))
            .expect("land");
            assert_eq!(output.last().map(String::as_str), Some("merged s1"));
            block_on(record_landing(
                world.dyn_forge(),
                &world.run,
                "s1",
                &output.join("\n"),
            ))
            .expect("record");
            let cleaned = lines(cleaning::clean(&args(&world)));
            for gone in [&fix, &old] {
                assert!(!gone.exists(), "{cleaned:?}");
                assert!(
                    cleaned
                        .iter()
                        .any(|line| line.starts_with(&format!("removed {} ", gone.display())))
                );
            }
            assert!(foreign.is_dir(), "another epic's run is no scratch root");
            assert_records_kept(&dir);
            assert_records_kept(&earlier_dir);
        }
    }

    #[test]
    fn an_owner_landing_cleans_once_its_prs_read_merged() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = clone_in(&dir, "implement");
        assert!(cleaning::clean(&args(&world)).is_err());
        assert!(clone.is_dir());
        if let Some(change) = world.forge.state().changes.get_mut(&pr) {
            change.state = ChangeState::Merged;
        }
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_eq!(cleaned.last().map(String::as_str), Some("freed s1 4120"));
        assert!(!clone.exists());
    }

    #[test]
    fn clean_frees_the_clones_the_clone_verb_claims_for_the_step_alone() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Merged);
        let steps = world.run.dir.join("steps");
        let (claimed, name) = claim(&steps.join("s1/clones"), "s1").expect("claim");
        assert_eq!(name, "s1-1");
        fs::create_dir_all(claimed.join("target/debug")).expect("target");
        fs::write(claimed.join("target/debug/larch"), vec![0_u8; 4096]).expect("binary");
        let (decoy, _) = claim(&steps.join("s10/clones"), "s10").expect("claim");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert!(
            cleaned.contains(&format!("removed {} 4096", claimed.display())),
            "{cleaned:?}"
        );
        assert!(!claimed.exists());
        assert!(decoy.is_dir(), "step s10's clone is no clone of s1");
    }

    #[cfg(unix)]
    #[test]
    fn no_path_outside_the_recorded_clone_paths_is_deleted() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Merged);
        let outside = world.scratch().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("keep.txt"), "mine").expect("keep");
        // A clone directory that is a symlink out of the run is refused.
        let earlier = world.scratch().join("earlier");
        fs::create_dir_all(earlier.join("steps/s1")).expect("earlier");
        fs::write(earlier.join("epic"), world.run.read("epic")).expect("epic");
        std::os::unix::fs::symlink(&outside, earlier.join("steps/s1/clones")).expect("link");
        // A symlink inside the clones directory goes, but not what it names.
        let dir = world.run.step_dir("s1").expect("dir");
        fs::create_dir_all(dir.join("clones")).expect("clones");
        let link = dir.join("clones/link");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        // Files beside the clones directory are no clone.
        fs::create_dir_all(dir.join("notes")).expect("notes");
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert!(
            cleaned.contains(&format!(
                "kept {} not a directory of the run",
                earlier.join("steps/s1/clones").display()
            )),
            "{cleaned:?}"
        );
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).expect("kept"),
            "mine"
        );
        assert!(dir.join("notes").is_dir());
        let bad = CleanArgs {
            run: world.run.dir.clone(),
            step: "../s1".to_owned(),
            prs: Vec::new(),
        };
        assert!(cleaning::clean(&bad).is_err());
    }

    #[test]
    fn a_busy_clone_is_kept_and_the_next_checkpoint_frees_it() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Merged);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = clone_in(&dir, "check");
        let mut child = std::process::Command::new("sleep") // lint-subprocess-via-runner: ok test-only stand-in for a process working in a clone
            .arg("60")
            .current_dir(&clone)
            .spawn()
            .expect("sleep");
        let busy = block_on(clean_step(&world.run, "s1")).expect("clean");
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            busy.contains(&format!("busy {} process", clone.display())),
            "{busy:?}"
        );
        assert!(clone.is_dir());
        let outcome = block_on(checkpoint(
            world.dyn_forge(),
            &world.run,
            None,
            false,
            false,
        ))
        .expect("checkpoint");
        assert!(
            outcome
                .lines
                .iter()
                .any(|line| line.starts_with(&format!("removed {} ", clone.display()))),
            "{:?}",
            outcome.lines
        );
        assert!(!clone.exists());
        assert_records_kept(&dir);
    }

    #[test]
    fn a_checkpoint_frees_an_ended_owners_build_output_alone() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _) = world(kind, StepState::Review);
            let dir = world.run.step_dir("s1").expect("dir");
            let clone = clone_in(&dir, "s1");
            let fix = clone_in(&dir, "fix");
            let earlier = Run {
                dir: world.scratch().join("earlier"),
            };
            fs::create_dir_all(&earlier.dir).expect("earlier");
            earlier
                .write("epic", &world.run.read("epic"))
                .expect("epic");
            let earlier_dir = earlier.step_dir("s1").expect("dir");
            let old = clone_in(&earlier_dir, "s1");
            // Owner 2 here is newer than its predecessor's hand-back, and
            // the earlier session's owner handed nothing back.
            fs::remove_file(earlier_dir.join("handback.md")).expect("handback");
            owner_brief(&earlier_dir, "brief-own.md", 90);
            owner_brief(&dir, "brief-own.md", 90);
            fs::rename(dir.join("handback.md"), dir.join("earlier.md")).expect("move");
            owner_brief(&dir, "handback.md", 60);
            owner_brief(&dir, "brief-own-2.md", 30);
            world.run.write("running", "s1\n").expect("running");
            let old_kept = format!(
                "kept {} its owner may be at work",
                old.join("target").display()
            );
            assert_eq!(
                checkpoint_cleaning(&world),
                [old_kept.clone(), "freed s1 0".to_owned()]
            );
            // Given up, the owner may still be at work: kept, and said.
            world.run.write("running", "").expect("running");
            let kept = checkpoint_cleaning(&world);
            assert_eq!(kept.len(), 4, "{kept:?}");
            for path in [&clone, &fix] {
                let line = format!(
                    "kept {} its owner may be at work",
                    path.join("target").display()
                );
                assert!(kept.contains(&line), "{kept:?}");
                assert!(path.join("target/debug/larch").is_file());
            }
            // Handed back, but a fixer of it may still run.
            owner_brief(&dir, "handback.md", 10);
            fs::write(
                dir.join("log.md"),
                "- 2026-01-02T00:00:00Z start: s1 fix 2\n",
            )
            .expect("log");
            let kept = checkpoint_cleaning(&world);
            assert!(
                kept.contains(&format!(
                    "kept {} a fixer may be at work",
                    fix.join("target").display()
                )),
                "{kept:?}"
            );
            assert!(clone.join("target").is_dir() && fix.join("target").is_dir());
            fs::write(dir.join("fixer-2.md"), "round: 2\n").expect("fixer");
            assert_eq!(
                checkpoint_cleaning(&world),
                [
                    old_kept,
                    format!("removed {} 4096", fix.join("target").display()),
                    format!("removed {} 4096", clone.join("target").display()),
                    "freed s1 8192".to_owned(),
                ]
            );
            assert_only_build_output_gone(&clone);
            assert_only_build_output_gone(&fix);
            assert!(old.join("target/debug/larch").is_file());
            assert_records_kept(&dir);
            // An earlier session's owner that handed back ended too.
            fs::write(earlier_dir.join("handback.md"), "kept\n").expect("handback");
            assert_eq!(
                checkpoint_cleaning(&world).last().map(String::as_str),
                Some("freed s1 4096")
            );
            assert_only_build_output_gone(&old);
            assert!(checkpoint_cleaning(&world).is_empty());
        }
    }

    #[test]
    fn an_ended_owners_clone_a_process_works_in_keeps_its_build_output() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = clone_in(&dir, "s1");
        owner_brief(&dir, "brief-own.md", 30);
        // The process works beside `target`, not in it.
        let mut child = std::process::Command::new("sleep") // lint-subprocess-via-runner: ok test-only stand-in for a process working in a clone
            .arg("60")
            .current_dir(clone.join(".git"))
            .spawn()
            .expect("sleep");
        let busy = checkpoint_cleaning(&world);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            busy,
            [
                format!("busy {} process", clone.join("target").display()),
                "freed s1 0".to_owned(),
            ]
        );
        assert!(clone.join("target/debug/larch").is_file());
        assert_eq!(
            checkpoint_cleaning(&world).last().map(String::as_str),
            Some("freed s1 4096")
        );
        assert_only_build_output_gone(&clone);
    }

    #[cfg(unix)]
    #[test]
    fn a_clone_with_no_build_output_of_its_own_is_left_alone() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let outside = world.scratch().join("outside");
        build(&outside);
        // No `target`; a `target` of the repo's own; a `target` linked out of
        // the clone; and a clone linked out of the run.
        let plain = cleaning::new_clone_dir(&dir, "s1").expect("clone");
        let own = cleaning::new_clone_dir(&dir, "s1").expect("clone");
        fs::create_dir_all(own.join("target")).expect("target");
        fs::write(own.join("target/list.txt"), "source").expect("source");
        let linked = cleaning::new_clone_dir(&dir, "s1").expect("clone");
        std::os::unix::fs::symlink(outside.join("target"), linked.join("target")).expect("link");
        std::os::unix::fs::symlink(&outside, dir.join("clones/s1-9")).expect("link");
        owner_brief(&dir, "brief-own.md", 30);
        fs::write(dir.join("handback.md"), "back\n").expect("handback");
        assert!(checkpoint_cleaning(&world).is_empty());
        assert!(plain.is_dir());
        assert!(own.join("target/list.txt").is_file());
        assert!(fs::symlink_metadata(linked.join("target")).is_ok());
        assert!(outside.join("target/debug/larch").is_file());
        // A symlink inside build output goes; what it names stays.
        build(&own);
        std::os::unix::fs::symlink(&outside, own.join("target/link")).expect("link");
        let freed = checkpoint_cleaning(&world);
        assert_eq!(freed.len(), 2, "{freed:?}");
        assert!(!own.join("target").exists());
        assert!(outside.join("target/debug/larch").is_file());
    }

    #[test]
    fn worker_briefs_name_a_new_clone_directory_each() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        world.run.write("protocol", "2\n").expect("protocol");
        let dir = world.run.step_dir("s1").expect("dir");
        // Two fixers of round 1, past the fixer limit (#9212: protocol 1's
        // implementer is gone).
        fs::write(
            dir.join("findings-1.md"),
            "## 1. blocking: a\nsettled: blocking\n",
        )
        .expect("findings");
        fs::write(dir.join("decisions-1.md"), "").expect("decisions");
        fs::write(
            dir.join("log.md"),
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        )
        .expect("log");
        let template = world.scratch().join("fixer.md");
        fs::write(&template, "Clone into {{clone}}.\n").expect("template");
        let brief = BriefArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            work: None,
            role: "fixer".to_owned(),
            template,
            why: None,
            number: Some(1),
            context_file: None,
            findings_file: None,
            values: Vec::new(),
            size: None,
            reviewer: None,
        };
        for (clone, file) in [("fix-1", "brief-fix-1.md"), ("fix-2", "brief-fix-1-2.md")] {
            lines(steps::brief_at(&brief, Some("/tmp/x/larch/58.1.0")));
            let path = dir.join("clones").join(clone);
            assert!(path.is_dir(), "{clone}");
            let filled = fs::read_to_string(dir.join(file)).expect("brief");
            assert_eq!(filled, format!("Clone into {}.\n", path.display()));
        }
    }
}
