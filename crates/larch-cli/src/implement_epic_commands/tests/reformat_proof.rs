//! A reformat's exemption is tied to the head its recheck proved (#9789):
//! the real recheck's trees, the landing's gate, a second check of an agreed
//! step, and the note of each fallback, on both fake forges.
#[cfg(test)]
mod reformat_proof_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names};
    use crate::implement_epic_commands::{
        COUNTED_FILE, LIMIT_FILE, StepArgs,
        attempts::{record_reformat, reformat_check, reformat_do},
        land_check::land_check,
        landing::land_given,
        scripted::{Compared, Formatted, GitWorkspace, Workspace as _},
        steps,
    };
    use larch_core::implement_epic::{
        agreement::RECHECK_FILE,
        ci::Conclusion,
        forge::{ChangeState, ForgeKind},
        reformat::parse_command,
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::{CallHook, FakeChange, FakePipeline, GitFixture, GitRepository};
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const TIP: &str = "1111111111111111111111111111111111111111";
    const BLOCK: &str = "```reformat\nmake fmt\n```\n";

    /// Commit `files` on a new branch of `main`, `None` one removed.
    fn branch(repository: &GitRepository, name: &str, files: &[(&str, Option<&str>)]) -> String {
        let git = |arguments: &[&str]| {
            let output = repository.git(arguments).expect("run git");
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.success(), "git {arguments:?}: {error}");
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        git(&["checkout", "--quiet", "-B", name, "main"]);
        for (path, text) in files {
            match text {
                Some(text) => drop(repository.write(path, text.as_bytes()).expect("write")),
                None => fs::remove_file(repository.root().join(path)).expect("remove"),
            }
        }
        git(&["add", "-A"]);
        git(&["commit", "--quiet", "-m", name]);
        git(&["rev-parse", "HEAD"])
    }

    /// The real recheck names both paths of a rename, and digests the rest.
    #[test]
    fn the_recheck_compares_whole_trees() {
        let repository = GitRepository::builder(GitFixture::Refs)
            .build()
            .expect("fixture");
        let makefile = "fmt:\n\t@printf 'formatted\\n' > a.txt\n";
        let base = branch(
            &repository,
            "base",
            &[
                ("Makefile", Some(makefile)),
                ("a.txt", Some("raw\n")),
                ("old.txt", Some("one\ntwo\nthree\n")),
            ],
        );
        let output = repository.git(["branch", "-f", "main", "base"]);
        assert!(output.expect("git").success());
        let formatted = ("a.txt", Some("formatted\n"));
        let moved = [("old.txt", None), ("new.txt", Some("one\ntwo\nthree\n"))];
        let same = branch(&repository, "same", &[formatted]);
        let renamed = branch(&repository, "renamed", &[formatted, moved[0], moved[1]]);
        let raw = branch(&repository, "raw", &[moved[0], moved[1]]);
        let url = repository.root().display().to_string();
        let commands = [parse_command("make fmt").expect("command")];
        let recheck = |head: &str| -> Compared {
            block_on(GitWorkspace.recheck(&url, &base, head, &commands)).expect("recheck")
        };
        assert_eq!(recheck(&same).paths, Vec::<String>::new());
        assert_eq!(recheck(&renamed).paths, ["new.txt", "old.txt"]);
        assert_eq!(recheck(&raw).paths, ["a.txt", "new.txt", "old.txt"]);
        assert_eq!(recheck(&same).rest, recheck(&renamed).rest);
        assert_ne!(recheck(&same).rest, recheck(&raw).rest);
    }

    /// A protocol-2 run whose step `s1` is a reformat with its PR at `HEAD`.
    fn world(kind: ForgeKind, body: &str) -> (World, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.app);
        let issue = format!("{}#30", n.app);
        world.forge.add_issue(&issue, "Format", body);
        let pr = format!("{}{}7", n.app, n.change);
        world.forge.add_change(&pr, "30-reformat", HEAD);
        for head in [HEAD, TIP] {
            let green = vec![vec![check("test", Conclusion::Success)]];
            world.forge.script_checks(n.app, head, green);
        }
        if kind == ForgeKind::GitLab {
            let pipeline = FakePipeline {
                change: pr.clone(),
                project: n.app.to_owned(),
                sha: Some(HEAD.to_owned()),
                git_ref: "30-reformat".to_owned(),
                ..FakePipeline::default()
            };
            world.forge.set_head_pipeline(&pr, "95", pipeline);
        }
        let mut step = Step::new("s1", StepKind::Reformat, Some(&issue));
        step.state = StepState::Doing;
        step.mr = vec![pr.clone()];
        step.head = vec![HEAD.to_owned()];
        let table = StateTable::new(vec![step]);
        world.run.save_table(&table).expect("table");
        (world, pr)
    }

    /// Run `reformat-check` where `differs` do, and record it.
    fn checked(world: &World, differs: &[&str]) -> Vec<String> {
        let workspace = FakeWorkspace {
            differs: differs.iter().map(|path| (*path).to_owned()).collect(),
            ..FakeWorkspace::default()
        };
        record(world, &workspace)
    }

    /// Run `reformat-check` in `workspace`, and record it.
    fn record(world: &World, workspace: &FakeWorkspace) -> Vec<String> {
        let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
        let lines = block_on(reformat_check(forge, pace, run, workspace, "s1")).expect("check");
        let output = lines.join("\n");
        block_on(record_reformat(forge, pace, run, "s1", &output)).expect("record")
    }

    fn row(world: &World) -> Step {
        world.run.table().expect("table").steps[0].clone()
    }

    fn land(world: &World, given: Option<(&str, &str)>) -> Result<Vec<String>, String> {
        let given = given.map(|(pr, head)| (vec![pr.to_owned()], vec![head.to_owned()]));
        block_on(land_given(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
            given,
        ))
    }

    /// Acceptance 2: a push after the recheck lands neither as a given head
    /// nor as the recorded one.
    #[test]
    fn only_the_head_a_recheck_proved_lands() {
        for kind in KINDS {
            let (world, pr) = world(kind, BLOCK);
            let early = land(&world, Some((&pr, HEAD))).expect_err("not agreed");
            assert!(early.contains("lands only agreed"), "{early}");
            assert!(checked(&world, &[]).contains(&"step s1 agreed".to_owned()));
            let push = |head: &str| {
                let changes = &mut world.forge.state().changes;
                head.clone_into(&mut changes.get_mut(&pr).expect("pr").head);
            };
            push(TIP);
            let other = land(&world, Some((&pr, TIP))).expect_err("another head");
            assert!(
                other.contains("at the head its recheck recorded"),
                "{other}"
            );
            push(HEAD);
            let lines = land(&world, None).expect("land");
            assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
        }
    }

    /// A target taken back past the recheck's merge base while the landing
    /// waits ends it, with a push of the same tree or none; one that moved on
    /// does not.
    #[test]
    fn a_target_taken_back_during_the_landing_blocks_it() {
        const BASE: &str = "ba5e000";
        for kind in KINDS {
            for (rewound, head) in [(true, TIP), (true, HEAD), (false, TIP)] {
                let (world, pr) = world(kind, BLOCK);
                checked(&world, &[]);
                let project = names(kind).app;
                let mut state = world.forge.state();
                for made in [HEAD, TIP] {
                    state.trees.insert(made.to_owned(), "formatted".to_owned());
                }
                let common = if rewound { "older" } else { BASE };
                state
                    .merge_bases
                    .insert(format!("{project}:{BASE}:moved"), common.to_owned());
                let (forge, change) = (world.forge.clone(), pr.clone());
                let act = move || {
                    let mut state = forge.state();
                    let change = state.changes.get_mut(&change).expect("pr");
                    head.clone_into(&mut change.head);
                    change.merge_base = Some("moved".to_owned());
                    drop(state);
                };
                let hook = CallHook(Box::new(act));
                state.before.insert("gating_ci".to_owned(), hook);
                drop(state);
                if kind == ForgeKind::GitLab {
                    let pipeline = FakePipeline {
                        change: pr.clone(),
                        project: project.to_owned(),
                        sha: Some(head.to_owned()),
                        git_ref: "30-reformat".to_owned(),
                        ..FakePipeline::default()
                    };
                    world.forge.set_head_pipeline(&pr, "95", pipeline);
                }
                let lines = land(&world, None).expect("land");
                let last = lines.last().expect("line");
                if rewound {
                    assert!(
                        last.contains("the PR's merge base is not the one"),
                        "{head}: {lines:?}"
                    );
                    assert_eq!(row(&world).state, StepState::Agreed);
                } else {
                    assert_eq!(last, "merged s1", "{lines:?}");
                }
            }
        }
    }

    /// The landing's preview refuses another head as the landing does, though
    /// it makes the same change.
    #[test]
    fn the_landing_check_takes_no_other_head() {
        for kind in KINDS {
            let (world, pr) = world(kind, BLOCK);
            checked(&world, &[]);
            let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
            let preview = |head: &str| {
                let (prs, heads) = ([pr.clone()], [head.to_owned()]);
                block_on(land_check(forge, pace, run, "s1", &prs, &heads))
            };
            assert!(preview(HEAD).is_ok());
            let refused = preview(TIP).expect_err("another head");
            assert_eq!(land(&world, Some((&pr, TIP))), Err(refused));
        }
    }

    /// A landing that merged and was never recorded is recorded with no
    /// recheck, which no one can make of a merged PR on GitHub.
    #[test]
    fn a_merged_pr_with_no_proof_is_recorded() {
        for kind in KINDS {
            let (world, pr) = world(kind, BLOCK);
            checked(&world, &[]);
            let record = world.run.step_dir("s1").expect("dir").join(RECHECK_FILE);
            fs::remove_file(&record).expect("record");
            let merge = |change: &mut FakeChange| {
                change.state = ChangeState::Merged;
                change.merge_commit = Some("c".repeat(40));
                if kind == ForgeKind::GitHub {
                    change.merge_base = None;
                }
            };
            merge(world.forge.state().changes.get_mut(&pr).expect("pr"));
            let lines = land(&world, None).expect("land");
            let last = lines.last().expect("line");
            assert!(last.starts_with("already-merged"), "{lines:?}");
        }
    }

    /// Acceptance 4: an agreed step an older larch left with no record is
    /// blocked, then checked and recorded again on the PR it has.
    #[test]
    fn an_agreed_step_with_no_proof_is_checked_again() {
        for kind in KINDS {
            let (world, pr) = world(kind, BLOCK);
            checked(&world, &[]);
            let record = world.run.step_dir("s1").expect("dir").join(RECHECK_FILE);
            fs::write(&record, format!("match {pr} {HEAD}\n")).expect("older record");
            let blocked = land(&world, None).expect("land");
            let last = blocked.last().expect("line");
            assert!(last.contains("no recheck shows"), "{blocked:?}");
            assert_eq!(row(&world).state, StepState::Agreed);
            assert!(checked(&world, &[]).contains(&"step s1 agreed".to_owned()));
            assert_eq!(row(&world).mr, [pr]);
            let lines = land(&world, None).expect("land");
            assert_eq!(lines.last().map(String::as_str), Some("merged s1"));
        }
    }

    /// Acceptance 3: only a recheck that ran whole and found paths leaves the
    /// note that can limit a review.
    #[test]
    fn each_fallback_leaves_its_own_note() {
        for kind in KINDS {
            for (body, conclusion, differs, note) in [
                (
                    BLOCK,
                    Conclusion::Success,
                    "src/a.rs",
                    "reformat paths: src/a.rs",
                ),
                (BLOCK, Conclusion::Failure, "", "reformat failed: red CI"),
                (
                    BLOCK,
                    Conclusion::Success,
                    "a b",
                    "reformat failed: check differs in",
                ),
                ("No block.", Conclusion::Success, "", "reformat failed: "),
                (
                    "```reformat\nrm -rf x\n```\n",
                    Conclusion::Success,
                    "",
                    "reformat failed: ",
                ),
            ] {
                let (world, _) = world(kind, body);
                let checks = vec![vec![check("test", conclusion)]];
                world.forge.script_checks(names(kind).app, HEAD, checks);
                let differs: Vec<&str> = Some(differs)
                    .filter(|path| !path.is_empty())
                    .into_iter()
                    .collect();
                checked(&world, &differs);
                let step = row(&world);
                assert!(step.note.starts_with(note), "{note}: {}", step.note);
                assert_eq!(
                    (step.kind, step.state),
                    (StepKind::Issue, StepState::Review)
                );
            }
            // A formatter that starts and fails, whatever else CI says.
            let (failed, _) = world(kind, BLOCK);
            let workspace = FakeWorkspace {
                recheck_fails: Some("make fmt: exit 2".to_owned()),
                ..FakeWorkspace::default()
            };
            record(&failed, &workspace);
            let step = row(&failed);
            let note = "reformat failed: a command failed: make fmt: exit 2";
            assert_eq!(step.note, note);
            assert_eq!(
                (step.kind, step.state),
                (StepKind::Issue, StepState::Review)
            );
            let proof = failed.run.step_dir("s1").expect("dir").join(RECHECK_FILE);
            assert!(!proof.exists(), "it proves nothing");

            // With no PR the started step goes back to be started as an
            // issue, which a limited run has counted already.
            let (world, _) = world(kind, "No block.");
            let mut table = world.run.table().expect("table");
            table.protocol = 2;
            table.steps[0].state = StepState::Todo;
            table.steps[0].mr.clear();
            table.steps[0].head.clear();
            world.run.save_table(&table).expect("table");
            let limit = |name: &str, text: &str| world.run.write(name, text).expect("limit");
            limit(LIMIT_FILE, "1/20260102T030405Z\n");
            limit(COUNTED_FILE, "");
            let start = || {
                lines(steps::step(&StepArgs {
                    run: world.run.dir.clone(),
                    operation: "start".to_owned(),
                    step: "s1".to_owned(),
                    argument: None,
                }));
                assert_eq!(row(&world).state, StepState::Doing);
            };
            let counted = || {
                let kept = world.run.allowance().expect("allowance");
                kept.expect("limited").counted
            };
            start();
            assert_eq!(counted(), ["s1"]);
            let workspace = FakeWorkspace {
                formatted: Formatted::default(),
                ..FakeWorkspace::default()
            };
            let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
            let made = block_on(reformat_do(forge, pace, run, &workspace, "s1")).expect("do");
            block_on(record_reformat(forge, pace, run, "s1", &made.join("\n"))).expect("record");
            let step = row(&world);
            assert!(step.note.starts_with("reformat failed: "), "{}", step.note);
            assert_eq!((step.kind, step.state), (StepKind::Issue, StepState::Todo));
            assert_eq!(counted(), ["s1"], "the count stays");
            start();
            assert_eq!(counted(), ["s1"], "counted once");
        }
    }
}
