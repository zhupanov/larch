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

    /// `git` in `clone`.
    fn git(clone: &Path, args: &[&str]) {
        let done = std::process::Command::new("git") // lint-subprocess-via-runner: ok test fixture builds a throwaway repo
            .args(args)
            .current_dir(clone)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .expect("git runs");
        assert!(done.success(), "git {args:?}");
    }

    /// [`clone_in`] with a real, empty repository in it.
    fn repo_in(step_dir: &Path, word: &str) -> std::path::PathBuf {
        let clone = clone_in(step_dir, word);
        git(&clone, &["init", "-q"]);
        fs::create_dir_all(clone.join(".git/scratch")).expect("scratch");
        clone
    }

    /// Write `name` in a step directory with `text`, `age` seconds ago.
    fn put_aged(step_dir: &Path, name: &str, text: &str, age: u64) {
        let path = step_dir.join(name);
        fs::write(&path, text).expect(name);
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

    /// The forge shows `pr` merged, at the head it has.
    fn merge(world: &World, pr: &str) {
        let mut state = world.forge.state();
        let change = state.changes.get_mut(pr).expect("change");
        change.state = ChangeState::Merged;
        drop(state);
    }

    /// A clone, no repository, with a build tree under a step directory, beside its records.
    fn clone_in(step_dir: &Path, word: &str) -> std::path::PathBuf {
        let clone = cleaning::new_clone_dir(step_dir, word).expect("clone dir");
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
            merge(&world, &pr);
            let recorded = lines(steps::record(&StepOnlyArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
            }));
            assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
            let cleaned = lines(cleaning::clean(&args(&world)));
            assert!(
                cleaned.contains(&format!("removed {} 4096", implement.display())),
                "{cleaned:?}"
            );
            assert!(
                cleaned
                    .iter()
                    .any(|line| line.starts_with(&format!("removed {} ", review.display())))
            );
            assert_eq!(cleaned.last().map(String::as_str), Some("freed s1 8192"));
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
        merge(&world, &pr);
        let cleaned = lines(cleaning::clean(&args(&world)));
        assert_eq!(cleaned.last().map(String::as_str), Some("freed s1 4096"));
        assert!(!clone.exists());
    }

    #[test]
    fn clean_frees_the_clones_the_clone_verb_claims_for_the_step_alone() {
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let steps = world.run.dir.join("steps");
        let (claimed, name) = claim(
            &cleaning::clones_dir(&steps.join("s1")).expect("clones"),
            "s1",
        )
        .expect("claim");
        assert_eq!(name, "s1-1");
        fs::create_dir_all(claimed.join("target/debug")).expect("target");
        fs::write(claimed.join("target/debug/larch"), vec![0_u8; 4096]).expect("binary");
        let (decoy, _) = claim(
            &cleaning::clones_dir(&steps.join("s10")).expect("clones"),
            "s10",
        )
        .expect("claim");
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
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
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
        let (world, pr) = world(ForgeKind::GitHub, StepState::Merged);
        merge(&world, &pr);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = clone_in(&dir, "check");
        let mut child = std::process::Command::new("sleep") // lint-subprocess-via-runner: ok test-only stand-in for a process working in a clone
            .arg("60")
            .current_dir(&clone)
            .spawn()
            .expect("sleep");
        let busy = block_on(clean_step(world.dyn_forge(), &world.run, "s1")).expect("clean");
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

    fn kept(clone: &Path, who: &str) -> String {
        format!(
            "kept {} {who} may be at work",
            clone.join("target").display()
        )
    }

    fn removed(clone: &Path) -> String {
        format!("removed {} 4096", clone.join("target").display())
    }

    #[test]
    fn a_checkpoint_frees_an_ended_owners_build_output_alone() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, _) = world(kind, StepState::Review);
            let dir = world.run.step_dir("s1").expect("dir");
            let clone = repo_in(&dir, "s1");
            let fix = repo_in(&dir, "fix");
            let earlier = Run {
                dir: world.scratch().join("earlier"),
            };
            fs::create_dir_all(&earlier.dir).expect("earlier");
            earlier
                .write("epic", &world.run.read("epic"))
                .expect("epic");
            let earlier_dir = earlier.step_dir("s1").expect("dir");
            let old = repo_in(&earlier_dir, "s1");
            // The earlier session's owner handed nothing back, and owner 2
            // here is newer than its predecessor's hand-back.
            fs::remove_file(earlier_dir.join("handback.md")).expect("handback");
            put_aged(&earlier_dir, "brief-own.md", "brief\n", 90);
            put_aged(&dir, "brief-own.md", "brief\n", 90);
            put_aged(&dir, "handback.md", "kept\n", 60);
            put_aged(&dir, "brief-own-2.md", "brief\n", 30);
            // Every clone was made after these briefs.
            world.run.write("running", "s1\n").expect("running");
            assert_eq!(
                checkpoint_cleaning(&world),
                [kept(&old, "its owner"), "freed s1 0".to_owned()]
            );
            // Given up, the owner may still be at work: kept, and said.
            world.run.write("running", "").expect("running");
            let given_up = checkpoint_cleaning(&world);
            assert_eq!(given_up.len(), 4, "{given_up:?}");
            for path in [&clone, &fix] {
                assert!(given_up.contains(&kept(path, "its owner")), "{given_up:?}");
                assert!(path.join("target/debug/larch").is_file());
            }
            // Handed back for good, but a fixer of it may still run, in its
            // own clone or its owner's: its log says so, or cannot be read.
            put_aged(&dir, "handback.md", &handback("escalate"), 10);
            for log in [&b"- 2026-01-02T00:00:00Z start: s1 fix 2\n"[..], b"\xff\n"] {
                fs::write(dir.join("log.md"), log).expect("log");
                let open = checkpoint_cleaning(&world);
                assert!(open.contains(&kept(&fix, "a fixer")), "{open:?}");
                assert!(open.contains(&kept(&clone, "a fixer")), "{open:?}");
                assert!(fix.join("target/debug/larch").is_file());
                assert!(clone.join("target/debug/larch").is_file());
            }
            fs::write(dir.join("log.md"), "").expect("log");
            assert_eq!(
                checkpoint_cleaning(&world),
                [
                    kept(&old, "its owner"),
                    removed(&fix),
                    removed(&clone),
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
                checkpoint_cleaning(&world),
                [removed(&old), "freed s1 4096".to_owned()]
            );
            assert_only_build_output_gone(&old);
            assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        }
    }

    /// An owner's hand-back in form.
    fn handback(verdict: &str) -> String {
        let (escalate, next, left) = if verdict == "more" {
            ("none", "first review", "the review")
        } else {
            ("stuck no way on", "-", "none")
        };
        format!(
            "step: s1\nverdict: {verdict}\nmr: -\nhead: -\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: {escalate}\nfound: none\nnext: {next}\nleft: {left}\n"
        )
    }

    /// An owner that hands back `more` leaves its successor what it built:
    /// kept between the two and while the successor works, and freed once an
    /// owner hands back for good.
    #[test]
    fn a_checkpoint_keeps_the_build_output_a_successor_goes_on_with() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        put_aged(&dir, "brief-own.md", "brief\n", 90);
        world.run.write("running", "").expect("running");
        // One out of form ends no step either.
        for text in [handback("more"), "back\n".to_owned()] {
            fs::write(dir.join("handback.md"), text).expect("handback");
            assert_eq!(
                checkpoint_cleaning(&world),
                [kept(&clone, "a successor"), "freed s1 0".to_owned()]
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("brief-own-2.md"), "brief\n").expect("brief");
        world.run.write("running", "s1\n").expect("running");
        assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        assert!(clone.join("target/debug/larch").is_file());
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        world.run.write("running", "").expect("running");
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&clone), "freed s1 4096".to_owned()]
        );
        assert_only_build_output_gone(&clone);
    }

    /// A step whose name starts as a fixer's clone does keeps its owner's
    /// build output for the successor too.
    #[test]
    fn a_step_named_like_a_fixer_keeps_its_owners_build_output() {
        for name in ["fix", "fix-1", "fix-parser"] {
            let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
            let mut table = world.run.table().expect("table");
            let mut step = table.get("s1").expect("s1").clone();
            step.name = name.to_owned();
            table = StateTable::new(vec![step]);
            world.run.save_table(&table).expect("table");
            let dir = world.run.step_dir(name).expect("dir");
            let clone = repo_in(&dir, name);
            put_aged(&dir, "brief-own.md", "brief\n", 90);
            // Its clone was handed to round 1's fixer, whose work was taken in.
            put_aged(
                &dir,
                "brief-fix-1.md",
                &format!("in the clone at {}. When\n", clone.display()),
                80,
            );
            if name != "fix" {
                put_aged(&dir, "fixer-1.md", "round\n", 70);
                put_aged(&dir, "answers-1.md", "kept\n", 70);
            }
            let text = handback("more").replace("step: s1", &format!("step: {name}"));
            fs::write(dir.join("handback.md"), text).expect("handback");
            world.run.write("running", "").expect("running");
            assert_eq!(
                checkpoint_cleaning(&world),
                [kept(&clone, "a successor"), format!("freed {name} 0")],
                "{name}"
            );
        }
    }

    /// Briefing a successor frees its predecessor's fixers' clones, and in an
    /// earlier session's run its own, with no hand-back of the predecessor's;
    /// in this run the predecessor's own waits for the successor.
    #[test]
    fn a_checkpoint_frees_a_replaced_owners_build_output() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        let dir = world.run.step_dir("s1").expect("dir");
        let earlier = Run {
            dir: world.scratch().join("earlier"),
        };
        fs::create_dir_all(&earlier.dir).expect("earlier");
        earlier
            .write("epic", &world.run.read("epic"))
            .expect("epic");
        let earlier_dir = earlier.step_dir("s1").expect("dir");
        let old = repo_in(&earlier_dir, "s1");
        let first = repo_in(&dir, "s1");
        let fix = repo_in(&dir, "fix");
        for step_dir in [&dir, &earlier_dir] {
            fs::remove_file(step_dir.join("handback.md")).expect("handback");
            put_aged(step_dir, "brief-own.md", "brief\n", 90);
        }
        world.run.write("running", "s1\n").expect("running");
        assert_eq!(
            checkpoint_cleaning(&world),
            [kept(&old, "its owner"), "freed s1 0".to_owned()]
        );
        // Its fixer may still push: the fixer's clone alone waits.
        fs::write(
            dir.join("log.md"),
            "- 2026-01-02T00:00:00Z start: s1 fix 2\n",
        )
        .expect("log");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("brief-own-2.md"), "brief\n").expect("brief");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let successor = repo_in(&dir, "s1");
        fs::remove_file(dir.join("handback.md")).expect("handback");
        assert_eq!(
            checkpoint_cleaning(&world),
            [
                kept(&fix, "a fixer"),
                removed(&old),
                "freed s1 4096".to_owned(),
            ]
        );
        assert!(first.join("target/debug/larch").is_file());
        assert_only_build_output_gone(&old);
        fs::write(dir.join("log.md"), "").expect("log");
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&fix), "freed s1 4096".to_owned()]
        );
        assert!(successor.join("target/debug/larch").is_file());
    }

    /// A newer brief a symlink leads to, through an earlier session's step
    /// directory or as a brief file, does not end the owner at work.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_brief_ends_no_owner_at_work() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Doing);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        fs::remove_file(dir.join("handback.md")).expect("handback");
        put_aged(&dir, "brief-own.md", "brief\n", 90);
        world.run.write("running", "s1\n").expect("running");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let outside = world.scratch().join("outside");
        fs::create_dir_all(outside.join("clones")).expect("outside");
        fs::write(outside.join("brief-own.md"), "newer\n").expect("brief");
        let earlier = world.scratch().join("earlier");
        fs::create_dir_all(earlier.join("steps")).expect("earlier");
        fs::write(earlier.join("epic"), world.run.read("epic")).expect("epic");
        let link = earlier.join("steps/s1");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        assert_eq!(
            checkpoint_cleaning(&world),
            [
                format!("kept {} not a directory of the run", link.display()),
                "freed s1 0".to_owned(),
            ]
        );
        assert!(clone.join("target/debug/larch").is_file());
        fs::remove_file(&link).expect("unlink");
        std::os::unix::fs::symlink(outside.join("brief-own.md"), dir.join("brief-own-2.md"))
            .expect("link");
        assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        assert!(clone.join("target/debug/larch").is_file());
    }

    /// While the owner works, a checkpoint frees an ended fixer's clone that
    /// `fixer-check` left busy, and no other.
    #[test]
    fn a_checkpoint_frees_an_ended_fixers_build_output_while_its_owner_works() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Review);
        let dir = world.run.step_dir("s1").expect("dir");
        let own = repo_in(&dir, "s1");
        let ended = repo_in(&dir, "fix");
        let refused = repo_in(&dir, "fix");
        let carried = repo_in(&dir, "fix");
        let retried = repo_in(&dir, "fix");
        let brief = |clone: &Path| format!("a fresh clone at {}, an empty\n", clone.display());
        fs::remove_file(dir.join("handback.md")).expect("handback");
        put_aged(&dir, "brief-own.md", "brief\n", 90);
        world.run.write("running", "s1\n").expect("running");
        // Round 1 was taken in; round 2's answers were not; round 3's brief,
        // carried in, names an earlier session's clone of the same number;
        // round 4 got a second fixer after a first one's hand-back.
        put_aged(&dir, "brief-fix-1.md", &brief(&ended), 80);
        put_aged(&dir, "brief-fix-2.md", &brief(&refused), 80);
        put_aged(
            &dir,
            "brief-fix-3.md",
            "a fresh clone at /x/earlier/steps/s1/clones/fix-3, an empty\n",
            80,
        );
        assert!(carried.ends_with("steps/s1/clones/fix-3"));
        put_aged(&dir, "brief-fix-4-2.md", &brief(&retried), 60);
        for round in 1..=4 {
            put_aged(&dir, &format!("fixer-{round}.md"), "round\n", 70);
            if round != 2 {
                put_aged(&dir, &format!("answers-{round}.md"), "kept\n", 70);
            }
        }
        let mut child = std::process::Command::new("sleep") // lint-subprocess-via-runner: ok test-only stand-in for a process working in a clone
            .arg("60")
            .current_dir(&ended)
            .spawn()
            .expect("sleep");
        let busy = checkpoint_cleaning(&world);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            busy,
            [
                format!("busy {} process", ended.join("target").display()),
                "freed s1 0".to_owned(),
            ]
        );
        assert_eq!(
            checkpoint_cleaning(&world),
            [removed(&ended), "freed s1 4096".to_owned()]
        );
        assert_only_build_output_gone(&ended);
        for clone in [&own, &refused, &carried, &retried] {
            assert!(clone.join("target/debug/larch").is_file());
        }
    }

    #[test]
    fn an_ended_owners_clone_a_process_works_in_keeps_its_build_output() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let clone = repo_in(&dir, "s1");
        put_aged(&dir, "brief-own.md", "brief\n", 30);
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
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
            checkpoint_cleaning(&world),
            [removed(&clone), "freed s1 4096".to_owned()]
        );
        assert_only_build_output_gone(&clone);
    }

    #[cfg(unix)]
    #[test]
    fn a_clone_with_no_build_output_of_its_own_is_left_alone() {
        let (world, _) = world(ForgeKind::GitHub, StepState::Agreed);
        let dir = world.run.step_dir("s1").expect("dir");
        let outside = world.scratch().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        git(&outside, &["init", "-q"]);
        build(&outside);
        let empty = |step_dir: &Path| {
            let clone = cleaning::new_clone_dir(step_dir, "s1").expect("clone");
            git(&clone, &["init", "-q"]);
            clone
        };
        // No `target`; a `target` cargo did not mark; one the repo tracks a
        // file in, marked or not; a `target` linked out of the clone; and a
        // clone linked out of the run.
        empty(&dir);
        let unmarked = empty(&dir);
        fs::create_dir_all(unmarked.join("target")).expect("target");
        fs::write(unmarked.join("target/app.jar"), "jar").expect("jar");
        let tracked = empty(&dir);
        build(&tracked);
        fs::write(tracked.join("target/list.txt"), "source").expect("source");
        git(&tracked, &["add", "-f", "target/list.txt"]);
        // Tracked as `Target/`, which a file system that folds case puts in
        // the same directory.
        let folded = empty(&dir);
        build(&folded);
        fs::create_dir_all(folded.join("Target")).expect("target");
        fs::write(folded.join("Target/list.txt"), "source").expect("source");
        git(&folded, &["add", "-f", "Target/list.txt"]);
        let linked = empty(&dir);
        std::os::unix::fs::symlink(outside.join("target"), linked.join("target")).expect("link");
        std::os::unix::fs::symlink(&outside, dir.join("clones/s1-9")).expect("link");
        put_aged(&dir, "brief-own.md", "brief\n", 30);
        fs::write(dir.join("handback.md"), handback("escalate")).expect("handback");
        assert_eq!(checkpoint_cleaning(&world), [""; 0]);
        assert!(unmarked.join("target/app.jar").is_file());
        assert!(tracked.join("target/list.txt").is_file());
        assert!(folded.join("Target/list.txt").is_file());
        assert!(folded.join("target/debug/larch").is_file());
        assert!(fs::symlink_metadata(linked.join("target")).is_ok());
        assert!(outside.join("target/debug/larch").is_file());
        // A symlink inside build output goes; what it names stays.
        build(&unmarked);
        std::os::unix::fs::symlink(&outside, unmarked.join("target/link")).expect("link");
        let freed = checkpoint_cleaning(&world);
        assert_eq!(freed.len(), 2, "{freed:?}");
        assert!(!unmarked.join("target").exists());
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
