//! A landing's and a reformat's result is taken only from the attempt that
//! printed it (#9780), on both forges.
#[cfg(test)]
mod attempts_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names, reviewed_at};
    use crate::implement_epic_commands::{
        attempts::{land, record_landing, record_reformat, reformat_check, reformat_do},
        bindings::set_test_var,
        scripted::{Formatted, claim_script},
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{ChangeState, ChildStatus, ForgeKind, Mergeability},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::CallHook;
    use std::{fs, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// The full head of PR `number`.
    fn sha(number: u32) -> String {
        format!("{number:040}")
    }

    /// Protocol-2 steps `s1` and `s2`, each reviewed and agreed on its own two PRs, all green.
    fn stacks(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.lib);
        let green = vec![vec![check("test", Conclusion::Success)]];
        let mut steps = Vec::new();
        for (name, issue) in [("s1", 10), ("s2", 20)] {
            let reference = format!("{}#{issue}", n.lib);
            world.forge.add_issue(&reference, "Do it", "");
            let mut step = Step::new(name, StepKind::Issue, Some(&reference));
            step.state = StepState::Agreed;
            for number in [issue + 1, issue + 2] {
                let (pr, head) = (pr(&world, number), sha(number));
                world.forge.add_change(&pr, &format!("b{number}"), &head);
                world.forge.script_checks(n.lib, &head, green.clone());
                let config = format!("{}:{head}:.gitlab-ci.yml", n.lib);
                let contents = &mut world.forge.state().contents;
                contents.insert(config, b"test: {}".to_vec());
                step.mr.push(pr);
                step.head.push(head);
            }
            let dir = world.run.step_dir(name).expect("dir");
            reviewed_at(&dir, &step.head.join(","));
            steps.push(step);
        }
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world
    }

    fn pr(world: &World, number: u32) -> String {
        let n = names(world.dyn_forge().kind());
        format!("{}{}{number}", n.lib, n.change)
    }

    fn landed(world: &World, step: &str) -> String {
        let (forge, workspace) = (world.dyn_forge(), FakeWorkspace::default());
        let lines = land(forge, &world.pace, &world.run, &workspace, step, None);
        block_on(lines).expect("land").join("\n")
    }

    fn record(world: &World, step: &str, output: &str) -> Result<Vec<String>, String> {
        block_on(record_landing(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            step,
            output,
        ))
    }

    /// `output` is refused for `s1`, whose row stays as it is.
    fn refused(world: &World, output: &str) -> String {
        let before = world.run.read("state.tsv");
        let why = record(world, "s1", output).expect_err(output);
        assert_eq!(world.run.read("state.tsv"), before, "{why}");
        why
    }

    fn state(world: &World, step: &str) -> StepState {
        world
            .run
            .table()
            .expect("table")
            .get(step)
            .expect("s")
            .state
    }

    fn unnamed(output: &str) -> String {
        output.split_once('\n').expect("lines").1.to_owned()
    }

    /// A finished job of an older larch in the step's directory.
    fn job(world: &World, step: &str, name: &str, output: &str) {
        let dir = world.run.step_dir(step).expect("dir").join("bgjob");
        fs::create_dir_all(&dir).expect("bgjob");
        fs::write(dir.join(format!("{name}.stdout.log")), output).expect("log");
        fs::write(dir.join(format!("{name}.result.env")), "BGJOB_RC=0\n").expect("env");
    }

    #[test]
    fn only_the_current_landing_of_the_step_is_recorded() {
        for kind in KINDS {
            let world = stacks(kind);
            let one = pr(&world, 11);
            let conflict = |state| {
                let changes = &mut world.forge.state().changes;
                changes.get_mut(&one).expect("pr").mergeable = state;
            };
            conflict(Mergeability::Conflict);
            let older = landed(&world, "s1");
            conflict(Mergeability::Clean);
            let other = landed(&world, "s2");
            // Another step's success, by its own name and renamed.
            assert!(refused(&world, &other).contains("attempt") && other.ends_with("merged s2"));
            refused(&world, &other.replace("s2", "s1"));
            let step_dir = world.run.step_dir("s1").expect("dir");
            let job = step_dir.join("land-7");
            set_test_var("LARCH_BGJOB_JOB", &job.display().to_string());
            let own = landed(&world, "s1");
            // An older attempt, and the current one's result changed.
            let why = refused(&world, &older);
            assert!(why.contains("job land-7") && !why.contains("conflict"));
            refused(&world, &unnamed(&own));
            let lines: Vec<&str> = own.lines().collect();
            refused(&world, &[lines[0], lines[1], lines[3]].join("\n"));
            refused(&world, &own.replace(&one, &pr(&world, 21)));
            assert_eq!(
                record(&world, "s1", &own).expect("own")[0],
                "step s1 merged"
            );
        }
    }

    #[test]
    fn a_partial_landing_and_an_early_block_keep_their_meaning() {
        for kind in KINDS {
            let world = stacks(kind);
            let two = pr(&world, 12);
            world
                .forge
                .state()
                .changes
                .get_mut(&two)
                .expect("pr")
                .mergeable = Mergeability::Conflict;
            let partial = landed(&world, "s1");
            assert!(partial.contains(&format!("conflict {two}")), "{partial}");
            // A landing that found the first one running replaces nothing.
            let dir = world.run.step_dir("s1").expect("dir");
            let lock = format!("{} s1 of e\n", std::process::id());
            fs::write(dir.join("landing.lock"), lock).expect("lock");
            let held = landed(&world, "s1");
            fs::remove_file(dir.join("landing.lock")).expect("unlock");
            assert_eq!(
                record(&world, "s1", &held).expect("held"),
                ["blocked s1 a landing of this step runs"]
            );
            assert_eq!(state(&world, "s1"), StepState::Agreed);
            let lines = record(&world, "s1", &partial).expect("partial");
            assert_eq!(
                lines.last().map(String::as_str),
                Some("owner s1 why=conflict")
            );
            assert_eq!(state(&world, "s1"), StepState::Review);
        }
    }

    #[test]
    fn an_older_larchs_landing_is_known_only_by_its_job() {
        for kind in KINDS {
            let world = stacks(kind);
            let one = pr(&world, 11);
            let red = format!("head {one} {} -\nred {one} failed u", sha(11));
            // No job of the step printed it, then another step's did.
            refused(&world, &red);
            job(&world, "s2", "land-1", &red);
            refused(&world, &red);
            let success = format!(
                "head {one} {} -\nhead {} {} -\nmerged s1",
                sha(11),
                pr(&world, 12),
                sha(12)
            );
            assert!(refused(&world, &success).contains("no job"));
            job(&world, "s1", "land-1", &red);
            let lines = record(&world, "s1", &red).expect("job");
            assert_eq!(lines.last().map(String::as_str), Some("owner s1 why=red"));

            let world = stacks(kind);
            for number in [11, 12] {
                let merged = pr(&world, number);
                let changes = &mut world.forge.state().changes;
                changes.get_mut(&merged).expect("pr").state = ChangeState::Merged;
            }
            // All merged, yet nothing shows that a landing printed it.
            assert!(refused(&world, &success).contains("no job"));
            job(&world, "s1", "land-1", &success);
            let recorded = record(&world, "s1", &success).expect("all merged");
            assert_eq!(recorded[0], "step s1 merged");
        }
    }

    /// An earlier landing brought the base into the first PR, merged it and
    /// died: the row still holds the reviewed head.
    #[test]
    fn a_pr_merged_at_an_adopted_head_is_landed_and_recorded() {
        for kind in KINDS {
            for same in [true, false] {
                let world = stacks(kind);
                let (one, moved) = (pr(&world, 11), sha(99));
                let mut fake = world.forge.state();
                let change = fake.changes.get_mut(&one).expect("pr");
                change.state = ChangeState::Merged;
                change.head.clone_from(&moved);
                change.merge_commit = Some(sha(98));
                change.base_commit = Some(sha(1));
                fake.trees.insert(sha(11), "reviewed".to_owned());
                let tree = if same { "reviewed" } else { "other" };
                fake.trees.insert(moved.clone(), tree.to_owned());
                drop(fake);
                let output = landed(&world, "s1");
                if same {
                    let head = format!("head {one} {moved} {}", sha(98));
                    assert!(output.lines().any(|line| line == head), "{output}");
                    let lines = record(&world, "s1", &output).expect("recorded");
                    assert_eq!(lines[0], "step s1 merged");
                    let table = world.run.table().expect("table");
                    assert_eq!(table.get("s1").expect("s1").head[0], moved);
                } else {
                    let why = format!("blocked {one} merged at {moved}, not at {}", sha(11));
                    assert!(output.ends_with(&why), "{output}");
                    record(&world, "s1", &output).expect("blocked");
                    assert_eq!(state(&world, "s1"), StepState::Agreed);
                }
            }
        }
    }

    #[test]
    fn a_landing_is_recorded_whole_and_only_for_the_step_it_landed() {
        for kind in KINDS {
            let world = stacks(kind);
            let own = landed(&world, "s1");
            refused(&world, &own.replace("\nmerged", " \nmerged"));
            refused(&world, &format!("{own}\n "));
            for private in ["attempt private words", "attempt s1 1.private1"] {
                assert!(!refused(&world, private).contains("private"));
            }
            let why = refused(&world, "head private a b\nblocked private");
            assert!(!why.contains("private"), "{why}");
            // The step is given another issue meanwhile.
            let edit = |issue: &str| {
                let mut table = world.run.table().expect("table");
                table.get_mut("s1").expect("s1").issue = Some(issue.to_owned());
                world.run.save_table(&table).expect("table");
            };
            let lib = names(kind).lib;
            edit(&format!("{lib}#20"));
            assert!(refused(&world, &own).contains(&format!("{lib}#10")));
            edit(&format!("{lib}#10"));
            record(&world, "s1", &format!("{own}\n")).expect("own");
        }
    }

    #[test]
    fn an_attempt_starts_and_a_result_is_recorded_one_at_a_time() {
        for kind in KINDS {
            let world = stacks(kind);
            let own = landed(&world, "s1");
            let dir = world.run.step_dir("s1").expect("dir");
            let lock = dir.join("attempts.lock");
            assert!(!lock.exists());
            let line = format!("{} s1 of e\n", std::process::id());
            fs::write(&lock, line).expect("lock");
            assert!(refused(&world, &own).contains("another command"));
            let (forge, workspace) = (world.dyn_forge(), FakeWorkspace::default());
            let next = land(forge, &world.pace, &world.run, &workspace, "s1", None);
            block_on(next).expect_err("held");
            let count = || {
                fs::read_dir(dir.join("attempts"))
                    .expect("attempts")
                    .count()
            };
            assert_eq!(count(), 1);
            // A dead holder's is taken over.
            fs::write(&lock, "999999999 s1 of e\n").expect("dead");
            record(&world, "s1", &own).expect("own");
            assert!(!lock.exists());
        }
    }

    /// Reformat steps `r1` and `r2`, their formatters changing files.
    fn reformats(kind: ForgeKind) -> (World, FakeWorkspace) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.app);
        let made = sha(77);
        world.forge.state().created_head = Some(made.clone());
        let mut steps = Vec::new();
        for (name, issue) in [("r1", 30), ("r2", 40)] {
            let reference = format!("{}#{issue}", n.app);
            let block = "```reformat\nmake fmt\n```\n";
            world.forge.add_issue(&reference, "Format", block);
            steps.push(Step::new(name, StepKind::Reformat, Some(&reference)));
        }
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        let green = vec![vec![check("test", Conclusion::Success)]];
        world.forge.script_checks(n.app, &made, green);
        let workspace = FakeWorkspace {
            formatted: Formatted {
                changed: true,
                files: 1,
                lines: 2,
                head: made,
            },
            ..FakeWorkspace::default()
        };
        (world, workspace)
    }

    fn reformat(world: &World, workspace: &FakeWorkspace, step: &str, recheck: bool) -> String {
        let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
        let lines = if recheck {
            block_on(reformat_check(forge, pace, run, workspace, step))
        } else {
            block_on(reformat_do(forge, pace, run, workspace, step))
        };
        lines.expect("reformat").join("\n")
    }

    fn settle(world: &World, step: &str, output: &str) -> Result<Vec<String>, String> {
        let before = world.run.read("state.tsv");
        let (forge, run) = (world.dyn_forge(), &world.run);
        let settled = block_on(record_reformat(forge, &world.pace, run, step, output));
        assert!(settled.is_ok() || world.run.read("state.tsv") == before);
        settled
    }

    #[test]
    fn a_reformat_installs_only_its_own_pr_at_the_head_it_checked() {
        for kind in KINDS {
            let (world, workspace) = reformats(kind);
            let other = reformat(&world, &workspace, "r2", false);
            settle(&world, "r1", &other).expect_err("another step's");
            settle(&world, "r1", &unnamed(&other)).expect_err("unnamed");
            let made = reformat(&world, &workspace, "r1", false);
            // One that found a job running replaces nothing.
            let claim = claim_script(&world.run, "r1").expect("claim");
            let held = reformat(&world, &workspace, "r1", false);
            drop(claim);
            assert_eq!(settle(&world, "r1", &held), Ok(vec!["held r1".to_owned()]));
            assert_eq!(
                settle(&world, "r1", &made),
                Ok(vec!["next check r1".to_owned()])
            );
            let old = reformat(&world, &workspace, "r1", true);
            let checked = reformat(&world, &workspace, "r1", true);
            settle(&world, "r1", &old).expect_err("an old recheck");
            settle(&world, "r1", &made).expect_err("the do again");
            let pr = world.run.table().expect("table").get("r1").expect("r1").mr[0].clone();
            let push = |head: &str| {
                let changes = &mut world.forge.state().changes;
                head.clone_into(&mut changes.get_mut(&pr).expect("pr").head);
            };
            push(&sha(9));
            settle(&world, "r1", &checked).expect_err("a head it never checked");
            push(&sha(77));
            let child = format!("{}#30", names(kind).app);
            let status = || world.forge.state().issues[&child].status;
            assert_ne!(status(), Some(ChildStatus::InProgress));
            let lines = settle(&world, "r1", &checked).expect("its own");
            assert_eq!(lines, ["step r1 agreed", "next land r1"]);
            assert_eq!(status(), Some(ChildStatus::InProgress));
        }
    }

    #[test]
    fn an_older_larchs_reformat_is_known_only_by_its_job() {
        for kind in KINDS {
            let (world, workspace) = reformats(kind);
            let made = unnamed(&reformat(&world, &workspace, "r1", false));
            let attempts = world.run.step_dir("r1").expect("dir").join("attempts");
            fs::remove_dir_all::<&Path>(attempts.as_ref()).expect("an older larch");
            settle(&world, "r1", &made).expect_err("no job");
            job(&world, "r1", "reformat-do-1", &made);
            assert_eq!(
                settle(&world, "r1", &made),
                Ok(vec!["next check r1".to_owned()])
            );
            // Run again, it takes up the PR it has: none is made twice.
            let again = reformat(&world, &workspace, "r1", false);
            assert!(again.ends_with(made.lines().last().expect("verdict")));
            let forge = world.forge.state();
            let made = |call: &&String| call.starts_with("create-change");
            assert_eq!(forge.calls.iter().filter(made).count(), 1);
        }
    }

    #[test]
    fn a_reformat_takes_only_the_projects_own_branch_at_the_pushed_commit() {
        for kind in KINDS {
            let n = names(kind);
            let (world, workspace) = reformats(kind);
            let fork = format!("{}{}5", n.app, n.change);
            world.forge.add_change(&fork, "30-reformat", &sha(77));
            let from = |project: Option<&str>| {
                let changes = &mut world.forge.state().changes;
                changes.get_mut(&fork).expect("pr").source_project = project.map(str::to_owned);
            };
            for project in [Some("fork/app"), None] {
                from(project);
                let made = reformat(&world, &workspace, "r1", false);
                let why = "full its open PR is from a branch of another project";
                assert!(made.ends_with(why) && !made.contains("mr "), "{made}");
            }
            from(Some(n.app));
            let made = reformat(&world, &workspace, "r1", false);
            from(Some("fork/app"));
            settle(&world, "r1", &made).expect_err("another project's now");
            from(Some(n.app));
            settle(&world, "r1", &made).expect("its own");

            // Someone pushed to the new branch before the PR was read.
            world.forge.state().created_head = Some(sha(78));
            let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
            let made = block_on(reformat_do(forge, pace, run, &workspace, "r2"));
            assert!(made.expect_err("moved").contains(&sha(77)));
        }
    }

    #[test]
    fn a_recheck_compares_one_read_with_its_own_merge_base() {
        for kind in KINDS {
            let (world, workspace) = reformats(kind);
            let made = reformat(&world, &workspace, "r1", false);
            settle(&world, "r1", &made).expect("made");
            // The same record again finds the PR its first try wrote.
            settle(&world, "r1", &made).expect("again");
            let row = || {
                world
                    .run
                    .table()
                    .expect("table")
                    .get("r1")
                    .expect("r1")
                    .clone()
            };
            let pr = row().mr[0].clone();
            let base = |base: &str, head: Option<String>| {
                let changes = &mut world.forge.state().changes;
                let change = changes.get_mut(&pr).expect("pr");
                change.merge_base = Some(base.to_owned());
                change.merge_base_head = head;
            };
            base("ba5e000", Some(sha(5)));
            let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
            let lagging = block_on(reformat_check(forge, pace, run, &workspace, "r1"));
            assert!(lagging.expect_err("lagging").contains("no merge base"));
            base("ba5e000", None);
            let checked = reformat(&world, &workspace, "r1", true);
            base("ba5e000", Some(sha(5)));
            settle(&world, "r1", &checked).expect_err("an unverified base");
            base("ba5e111", None);
            settle(&world, "r1", &checked).expect_err("another base");
            base("ba5e000", None);
            // The step's PR and issue are the attempt's.
            let kept = row();
            let edit = |step: Step| {
                let mut table = world.run.table().expect("table");
                *table.get_mut("r1").expect("r1") = step;
                world.run.save_table(&table).expect("table");
            };
            let mut other = kept.clone();
            other.issue = Some(format!("{}#40", names(kind).app));
            edit(other);
            settle(&world, "r1", &checked).expect_err("another issue");
            let mut other = kept.clone();
            other.mr.clear();
            other.head.clear();
            edit(other);
            settle(&world, "r1", &checked).expect_err("no PR");
            edit(kept);
            settle(&world, "r1", &checked).expect("its own");
        }
    }

    #[test]
    fn a_recheck_with_no_mr_line_is_held_to_the_pr_it_judged() {
        for kind in KINDS {
            let (world, workspace) = reformats(kind);
            let made = reformat(&world, &workspace, "r1", false);
            settle(&world, "r1", &made).expect("made");
            let pr = world.run.table().expect("table").get("r1").expect("r1").mr[0].clone();
            let issue = format!("{}#30", names(kind).app);
            let block = |body: &str| {
                let issues = &mut world.forge.state().issues;
                body.clone_into(&mut issues.get_mut(&issue).expect("issue").body);
            };
            block("no commands");
            let checked = reformat(&world, &workspace, "r1", true);
            assert!(
                checked.contains("\nfull ") && !checked.contains("mr "),
                "{checked}"
            );
            let edit = |head: &str, base: &str| {
                let changes = &mut world.forge.state().changes;
                let change = changes.get_mut(&pr).expect("pr");
                let old = (change.head.clone(), change.merge_base.clone());
                head.clone_into(&mut change.head);
                change.merge_base = Some(base.to_owned());
                old
            };
            let (head, base) = edit(&sha(9), "ba5e000");
            settle(&world, "r1", &checked).expect_err("another head");
            edit(&head, "ba5e111");
            settle(&world, "r1", &checked).expect_err("another base");
            let change = |base| {
                let changes = &mut world.forge.state().changes;
                changes.get_mut(&pr).expect("pr").merge_base = base;
            };
            change(base);
            let lines = settle(&world, "r1", &checked).expect("its own");
            assert!(
                lines
                    .last()
                    .is_some_and(|line| line.starts_with("fallback r1"))
            );
        }
    }

    #[test]
    fn a_step_changed_during_the_forge_read_takes_no_result() {
        for kind in KINDS {
            let n = names(kind);
            let (world, workspace) = reformats(kind);
            let made = reformat(&world, &workspace, "r1", false);
            settle(&world, "r1", &made).expect("made");
            let checked = reformat(&world, &workspace, "r1", true);
            let landings = stacks(kind);
            let own = landed(&landings, "s1");
            let issue = format!("{}#99", n.app);
            let other = format!("{}{}99", n.app, n.change);
            let changes: [fn(&mut Step, &str, &str); 2] = [
                |step, issue, _| step.issue = Some(issue.to_owned()),
                |step, _, pr| step.mr[0] = pr.to_owned(),
            ];
            for (world, name, output) in [(&world, "r1", &checked), (&landings, "s1", &own)] {
                let before = world.run.table().expect("table");
                for change in changes {
                    let mut table = before.clone();
                    change(table.get_mut(name).expect("step"), &issue, &other);
                    let (run, given) = (world.run.clone(), table.clone());
                    let hook = move || run.save_table(&given).expect("set");
                    let hook = CallHook(Box::new(hook));
                    let read = "read_change".to_owned();
                    world.forge.state().before.insert(read, hook);
                    let forge = world.dyn_forge();
                    let (pace, run) = (&world.pace, &world.run);
                    let why = if name == "r1" {
                        block_on(record_reformat(forge, pace, run, name, output))
                    } else {
                        block_on(record_landing(forge, pace, run, name, output))
                    };
                    let why = why.expect_err("changed meanwhile");
                    assert!(why.contains("changed while"), "{why}");
                    assert_eq!(world.run.table().expect("table"), table);
                    world.run.save_table(&before).expect("table");
                }
                assert!(!world.run.exists("state.lock"));
            }
            settle(&world, "r1", &checked).expect("its own");
            record(&landings, "s1", &own).expect("its own");
        }
    }
}
