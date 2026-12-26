//! A landing's and a reformat's result is taken only from the attempt that
//! printed it (#9780), on both forges.
#[cfg(test)]
mod attempts_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names, reviewed_at};
    use crate::implement_epic_commands::{
        BriefArgs, RoundArgs,
        attempts::{land, record_landing, record_reformat, reformat_check, reformat_do},
        binding::Pace,
        bindings::set_test_var,
        recording::unrecorded_lines,
        round_files::{reserve_kept, round},
        scripted::{Formatted, claim_script},
        steps, unfinished, waitlist,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{Branch, ChangeState, ChildStatus, ForgeKind, Mergeability},
        handback::recording::digest,
        table::{StateTable, Step, StepKind, StepState, WaitingKind},
    };
    use larch_test_support::CallHook;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt as _, symlink},
        path::Path,
    };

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

    /// The state as saved, an unfinished recording's too.
    fn saved(world: &World) -> Step {
        let table = StateTable::parse_for(&world.run.read("state.tsv"), 2).expect("table");
        table.get("s1").expect("s1").clone()
    }

    fn set(world: &World, edit: impl FnOnce(&mut Step)) {
        let mut table = world.run.table().expect("table");
        edit(table.get_mut("s1").expect("s1"));
        world.run.save_table(&table).expect("save");
    }

    fn next(world: &World) -> Vec<String> {
        steps::next(&world.run).expect("next").lines
    }

    fn file(world: &World, name: &str) -> std::path::PathBuf {
        world.run.step_dir("s1").expect("dir").join(name)
    }

    /// The first PR's CI is red from now on. The step's review was round 1.
    fn redden(world: &World) {
        let checks = vec![vec![check("test", Conclusion::Failure)]];
        let lib = names(world.dyn_forge().kind()).lib;
        world.forge.script_checks(lib, &sha(11), checks);
    }

    fn merge_all(world: &World) {
        for number in [11, 12] {
            let merged = pr(world, number);
            let mut fake = world.forge.state();
            let change = fake.changes.get_mut(&merged).expect("pr");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(sha(number + 80));
            drop(fake);
        }
    }

    /// Nothing acts on `s1`, half recorded: `next` says how to go on.
    fn held(world: &World) {
        assert_eq!(state(world, "s1"), StepState::Agreed);
        let lines = next(world);
        let of_step = |line: &&String| line.split(' ').nth(1) == Some("s1");
        let own: Vec<_> = lines.iter().filter(of_step).collect();
        let way = "run land-record --step s1 --file ";
        assert!(
            matches!(own[..], [line] if line.starts_with("recording s1 ") && line.contains(way)),
            "{lines:?}"
        );
        unfinished::refuse(&world.run, "s1").expect_err("held");
        // `record` is not the way on, and no command that waited goes ahead.
        let table = world.run.saved_table().expect("table");
        assert_eq!(unrecorded_lines(&world.run, &table).len(), 0);
        let attempts = || {
            let dir = fs::read_dir(file(world, "attempts"));
            dir.map_or(0, Iterator::count)
        };
        let before = attempts();
        let (forge, workspace) = (world.dyn_forge(), FakeWorkspace::default());
        let late = land(forge, &world.pace, &world.run, &workspace, "s1", None);
        block_on(late).expect_err("held since it asked");
        assert_eq!(attempts(), before);
        let why = round(&RoundArgs {
            dir: None,
            run: Some(world.run.dir.clone()),
            step: Some("s1".to_owned()),
            prs: Vec::new(),
        });
        let why = why.map(|_| ()).expect_err("its number is kept");
        assert!(why.starts_with("no round was reserved: "), "{why}");
    }

    fn age(world: &World, name: &str) {
        let open = fs::File::options().append(true).open(file(world, name));
        let hour = std::time::Duration::from_secs(3600);
        open.expect(name)
            .set_modified(std::time::SystemTime::now() - hour)
            .expect("age");
    }

    /// An older larch's red on the first PR, printed by its job.
    fn older_red(world: &World) -> String {
        let one = pr(world, 11);
        let red = format!(
            "head {one} {} -\nfailed test u\nred {one} failed u",
            sha(11)
        );
        job(world, "s1", "land-1", &red);
        red
    }

    #[test]
    fn equal_heads_are_recorded_with_no_comparison() {
        for kind in KINDS {
            let world = stacks(kind);
            let (project, two) = (names(kind).lib, pr(&world, 12));
            let base = format!("{project}:b11");
            let tip = Branch {
                head: sha(11),
                protected: false,
                default: false,
            };
            let mut fake = world.forge.state();
            fake.changes.get_mut(&two).expect("pr").base = "b11".to_owned();
            fake.branches.insert(base.clone(), tip);
            drop(fake);
            let output = landed(&world, "s1");
            assert!(output.ends_with("merged s1"), "{output}");
            // The first PR's branch, the second one's base, is gone.
            let mut fake = world.forge.state();
            fake.branches.remove(&base);
            fake.changes.get_mut(&two).expect("pr").base = "b11".to_owned();
            drop(fake);
            for read in ["diff", "merge_base", "first_same"] {
                world.forge.state().failing.insert(read.to_owned());
            }
            let lines = record(&world, "s1", &output).expect("recorded");
            assert_eq!(lines[0], "step s1 merged");
            // A head that moved is compared, so the reads do fail.
            let world = stacks(kind);
            let (one, moved) = (pr(&world, 11), sha(99));
            for read in ["diff", "merge_base", "first_same"] {
                world.forge.state().failing.insert(read.to_owned());
            }
            let mut fake = world.forge.state();
            let change = fake.changes.get_mut(&one).expect("pr");
            change.head.clone_from(&moved);
            change.base_commit = Some(sha(1));
            drop(fake);
            let red = format!("head {one} {moved} -\nred {one} failed u");
            job(&world, "s1", "land-1", &red);
            assert!(refused(&world, &red).contains("can't be compared"));
        }
    }

    #[test]
    fn a_red_at_an_adopted_head_has_its_findings_there() {
        for kind in KINDS {
            let world = stacks(kind);
            let (one, moved) = (pr(&world, 11), sha(99));
            let mut fake = world.forge.state();
            let change = fake.changes.get_mut(&one).expect("pr");
            change.state = ChangeState::Merged;
            change.head.clone_from(&moved);
            change.merge_commit = Some(sha(98));
            change.base_commit = Some(sha(1));
            fake.trees.insert(sha(11), "reviewed".to_owned());
            fake.trees.insert(moved.clone(), "reviewed".to_owned());
            drop(fake);
            let (two, merged) = (pr(&world, 12), sha(98));
            let red = format!(
                "head {one} {moved} {merged}\nhead {two} {} -\nfailed test u\nred {two} failed u",
                sha(12)
            );
            job(&world, "s1", "land-1", &red);
            record(&world, "s1", &red).expect("red");
            let text = fs::read_to_string(file(&world, "findings-2.md")).expect("findings");
            let heads = format!("heads: {moved},{}", sha(12));
            assert!(text.lines().any(|line| line == heads), "{text}");
            assert_eq!(saved(&world).head, [moved, sha(12)]);
        }
    }

    #[test]
    fn a_repair_owner_starts_at_every_prs_tested_head() {
        for kind in KINDS {
            let world = stacks(kind);
            let (one, two, moved) = (pr(&world, 11), pr(&world, 12), sha(99));
            let mut fake = world.forge.state();
            let change = fake.changes.get_mut(&two).expect("pr");
            change.head.clone_from(&moved);
            change.base_commit = Some(sha(1));
            fake.trees.insert(sha(12), "reviewed".to_owned());
            fake.trees.insert(moved.clone(), "reviewed".to_owned());
            drop(fake);
            let red = format!(
                "head {one} {} -\nhead {two} {moved} -\nfailed test u\nred {two} failed u",
                sha(11)
            );
            job(&world, "s1", "land-1", &red);
            record(&world, "s1", &red).expect("red");
            let template = file(&world, "template.md");
            fs::write(&template, "{{start_line}}\n").expect("template");
            let args = BriefArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                work: None,
                role: "owner".to_owned(),
                template,
                why: Some("red".to_owned()),
                number: None,
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: None,
            };
            let brief = steps::brief_at(&args, Some("/tmp/x/larch/60.0.0")).expect("brief");
            let path = brief.lines[0].strip_prefix("brief ").expect("path");
            let text = fs::read_to_string(path).expect("text");
            let start = format!("Agreed on {one} at {}, {two} at {moved}, then red", sha(11));
            assert!(text.contains(&start), "{text}");
        }
    }

    #[test]
    fn a_blocked_landing_that_changed_the_step_is_recorded_once() {
        for kind in KINDS {
            let world = stacks(kind);
            let (one, two) = (pr(&world, 11), pr(&world, 12));
            merge_all(&world);
            let mut fake = world.forge.state();
            for (pr, head, tree) in [(&one, 98, "reviewed"), (&two, 99, "other")] {
                let change = fake.changes.get_mut(pr).expect("pr");
                change.head = sha(head);
                change.base_commit = Some(sha(1));
                fake.trees.insert(sha(head), tree.to_owned());
            }
            for head in [11, 12] {
                fake.trees.insert(sha(head), "reviewed".to_owned());
            }
            drop(fake);
            let output = landed(&world, "s1");
            assert!(
                output.contains(&format!("blocked {two} merged at")),
                "{output}"
            );
            let lines = record(&world, "s1", &output).expect("blocked");
            assert!(
                matches!(&lines[..], [line, asked] if line.starts_with("blocked s1 ") && asked.contains("q1")),
                "{lines:?}"
            );
            assert_eq!(saved(&world).head, [sha(98), sha(12)]);
            let again = record(&world, "s1", &output).expect("replay");
            assert!(matches!(&again[..], [line] if line.starts_with("replay s1: ")));
        }
    }

    #[test]
    fn a_question_settled_while_its_recording_was_cut_off_is_not_asked_again() {
        for kind in KINDS {
            let world = stacks(kind);
            let one = pr(&world, 11);
            let output = format!(
                "head {one} {} -\nunstarted {one} x\nblocked CI never started {one}",
                sha(11)
            );
            job(&world, "s1", "land-1", &output);
            let lines = record(&world, "s1", &output).expect("an owner");
            assert_eq!(lines.last().expect("line"), "owner s1 why=other");
            set(&world, |step| step.state = StepState::Agreed);
            job(&world, "s1", "land-2", &output);
            let receipts = file(&world, "landings.tsv");
            let first = fs::read(&receipts).expect("receipts");
            let adds = world.run.dir.join("adds");
            fs::create_dir(&adds).expect("cut");
            record(&world, "s1", &output).expect_err("cut before its question");
            held(&world);
            fs::remove_dir(&adds).expect("uncut");
            let halves = ["recording.json", "recording.md"];
            let half = halves.map(|name| fs::read(file(&world, name)).expect(name));
            let lines = record(&world, "s1", &output).expect("the operator");
            assert_eq!(lines.last().expect("line"), "question s1 q1");
            settle_row(&world, "q1");
            // Its receipt lost, as this larch and then an older one leave it.
            for older in [false, true] {
                fs::write(&receipts, &first).expect("receipts");
                for (name, bytes) in halves.iter().zip(&half).filter(|_| !older) {
                    fs::write(file(&world, name), bytes).expect("half");
                }
                let lines = record(&world, "s1", &output).expect("gone on with");
                if older {
                    assert!(lines.len() == 1 && lines[0].starts_with("replay s1: "));
                } else {
                    assert_eq!(lines.last().expect("line"), "question s1 q1");
                }
                assert_eq!(world.run.waiting().expect("waiting").len(), 0);
            }
            assert_eq!(state(&world, "s1"), StepState::Agreed);
        }
    }

    fn settle_row(world: &World, reference: &str) {
        steps::settle_two(&world.run, reference, None, Some("moot"), &Pace::fake(0))
            .map(|_| ())
            .expect("settled");
    }

    #[test]
    fn an_older_larchs_approval_is_not_asked_for_again() {
        for kind in KINDS {
            let world = stacks(kind);
            let one = pr(&world, 11);
            let output = format!("head {one} {} -\nreview-required {one} a review", sha(11));
            job(&world, "s1", "land-1", &output);
            let holds = ["s1".to_owned()];
            waitlist::add_row(&world.run, WaitingKind::Approval, &one, &holds, "a review")
                .expect("row");
            let rows = world.run.waiting().expect("waiting");
            let lines = record(&world, "s1", &output).expect("whole");
            assert!(lines.len() == 1 && lines[0].starts_with("replay s1: an earlier larch"));
            assert_eq!(world.run.waiting().expect("waiting"), rows);
            // A row that this landing did not leave shows nothing of it.
            let other = output.replace("a review", "lift withdrawn: x");
            job(&world, "s1", "land-1", &other);
            for _ in 0..2 {
                let why = refused(&world, &other);
                assert!(why.contains("not what this landing leaves"), "{why}");
                assert_eq!(world.run.waiting().expect("waiting").len(), 2);
            }
            settle_row(&world, "q1");
            job(&world, "s1", "land-1", &output);
            settle_row(&world, &one);
            for _ in 0..2 {
                let why = refused(&world, &output);
                assert!(why.contains("settled already"), "{why}");
                let rows = world.run.waiting().expect("waiting");
                assert!(matches!(&rows[..], [row] if row.kind == WaitingKind::Question));
            }
        }
    }

    /// Each effect of an approval but its row's reason is checked as well: the
    /// row's kind, the head adopted, one that makes another change, and the note.
    #[test]
    fn an_approval_row_alone_shows_no_whole_recording() {
        for kind in KINDS {
            for part in ["kind", "head", "change", "note"] {
                let world = stacks(kind);
                let (one, moved) = (pr(&world, 11), sha(99));
                let mut head = sha(11);
                if ["head", "change"].contains(&part) {
                    let mut fake = world.forge.state();
                    let change = fake.changes.get_mut(&one).expect("pr");
                    change.head.clone_from(&moved);
                    change.base_commit = Some(sha(1));
                    fake.trees.insert(head, "reviewed".to_owned());
                    let tree = if part == "head" {
                        "reviewed"
                    } else {
                        "another"
                    };
                    fake.trees.insert(moved.clone(), tree.to_owned());
                    drop(fake);
                    head = moved;
                }
                let lifted = if part == "note" {
                    format!("approvals\trestored\t1 rule\t{one}\t5\n")
                } else {
                    String::new()
                };
                let output = format!("{lifted}head {one} {head} -\nreview-required {one} x");
                job(&world, "s1", "land-1", &output);
                let row = if part == "kind" {
                    WaitingKind::Author
                } else {
                    WaitingKind::Approval
                };
                waitlist::add_row(&world.run, row, &one, &["s1".to_owned()], "x").expect("row");
                let why = refused(&world, &output);
                assert!(
                    why.contains("not what this landing leaves"),
                    "{part}: {why}"
                );
            }
        }
    }

    /// A conflict's rounds are told apart whatever state the step went to.
    #[test]
    fn an_older_larchs_conflict_reserves_no_further_round() {
        for kind in KINDS {
            for rounds in [vec![2], vec![2, 3]] {
                let world = stacks(kind);
                let one = pr(&world, 11);
                let output = format!("head {one} {} -\nconflict {one} it conflicts", sha(11));
                job(&world, "s1", "land-1", &output);
                record(&world, "s1", &output).expect("recorded");
                let text = fs::read(file(&world, "findings-2.md")).expect("findings");
                for name in ["landings.tsv", "fix-round"] {
                    fs::remove_file(file(&world, name)).expect("an older larch");
                }
                for number in &rounds {
                    fs::write(file(&world, &format!("round-{number}")), "x").expect("round");
                    let findings = file(&world, &format!("findings-{number}.md"));
                    fs::write(findings, &text).expect("findings");
                }
                set(&world, |step| step.state = StepState::Agreed);
                if let [number] = rounds[..] {
                    let lines = record(&world, "s1", &output).expect("gone on with");
                    assert_eq!(lines[1], format!("findings s1 findings-{number}.md"));
                    assert!(!file(&world, "round-3").exists());
                } else {
                    let why = refused(&world, &output);
                    assert!(why.contains("rounds 2, 3 were reserved since"), "{why}");
                    assert!(!file(&world, "round-4").exists());
                }
            }
        }
    }

    /// An older larch adopted a head, then wrote its findings at the old one.
    #[test]
    fn an_older_larchs_findings_get_the_heads_it_tested() {
        let at = |head| format!("heads: {},{}\n", sha(head), sha(12));
        for kind in KINDS {
            for (top, taken) in [
                (at(98), true),
                (at(98) + "target: x\n", false),
                (String::new(), false),
                (at(98) + &at(98), false),
                (format!("\n{}", at(98)), false),
                (format!("heads: {}\n", sha(98)), false),
                (format!("heads: x,{}\n", sha(12)), false),
            ] {
                let world = stacks(kind);
                let red = older_red(&world);
                record(&world, "s1", &red).expect("recorded");
                let findings = file(&world, "findings-2.md");
                let own = fs::read_to_string(&findings).expect("findings");
                for name in ["landings.tsv", "fix-round"] {
                    fs::remove_file(file(&world, name)).expect("an older larch");
                }
                let items = own.strip_prefix(&at(11)).expect("its heads");
                let stale = format!("{top}{items}");
                fs::write(&findings, &stale).expect("stale");
                if taken {
                    // Cut off once the recording has the digest of what was
                    // found, before that is written over.
                    let cut = file(&world, "findings-2-codex.md");
                    fs::write(&cut, "x").expect("cut");
                    let why = record(&world, "s1", &red).expect_err("cut");
                    assert!(why.contains("has findings-2-codex.md, not of it"), "{why}");
                    fs::remove_file(&cut).expect("uncut");
                    assert_eq!(fs::read_to_string(&findings).expect("text"), stale);
                    let dir = world.run.step_dir("s1").expect("dir");
                    let half = unfinished::read(&dir).expect("read").expect("half");
                    let kept = half.landing.expect("a landing's").stale;
                    assert_eq!(kept, Some(digest(stale.as_bytes())));
                    // One put there since is not what was found.
                    fs::write(&findings, at(97) + items).expect("replaced");
                    let why = record(&world, "s1", &red).expect_err("replaced");
                    assert!(why.contains("has findings-2.md, not of it"), "{why}");
                    fs::write(&findings, &stale).expect("as found");
                    let lines = record(&world, "s1", &red).expect("resumed");
                    assert_eq!(lines[1], "findings s1 findings-2.md");
                    assert_eq!(fs::read_to_string(&findings).expect("text"), own);
                    assert_eq!(saved(&world).red_after, 1);
                } else {
                    let why = record(&world, "s1", &red).expect_err(&top);
                    assert!(why.contains("has findings-2.md, not of it"), "{why}");
                    assert_eq!(fs::read_to_string(&findings).expect("text"), stale);
                }
                assert!(!file(&world, "round-3").exists());
            }
        }
    }

    #[test]
    fn a_step_directory_that_cant_be_listed_gives_no_round() {
        for kind in KINDS {
            for kept in [None, Some(2)] {
                let world = stacks(kind);
                let dir = world.run.step_dir("s1").expect("dir");
                let mode = |bits| {
                    let mode = fs::Permissions::from_mode(bits);
                    fs::set_permissions(&dir, mode).expect("mode");
                };
                mode(0o300);
                // Root lists it all the same.
                if fs::read_dir(&dir).is_err() {
                    let own = ["x".to_owned()];
                    reserve_kept(&world.run, "s1", kept, &own, |_| Ok(()))
                        .expect_err("its owner can't be told");
                }
                mode(0o700);
                assert!(!file(&world, "round-2").exists());
            }
        }
    }

    #[test]
    fn an_older_larchs_second_red_is_not_its_first() {
        for kind in KINDS {
            for bare in [false, true] {
                let world = stacks(kind);
                let red = older_red(&world);
                record(&world, "s1", &red).expect("first");
                let first = fs::read(file(&world, "findings-2.md")).expect("findings");
                fs::write(file(&world, "answers-2.md"), "x").expect("answers");
                fs::remove_file(file(&world, "landings.tsv")).expect("an older larch");
                age(&world, "round-2");
                // The second was counted and moved, then its record died.
                job(&world, "s1", "land-2", &red);
                set(&world, |step| step.red_after = 2);
                if bare {
                    fs::write(file(&world, "round-3"), "kept").expect("round");
                }
                let lines = record(&world, "s1", &red).expect("second");
                assert_eq!(lines[1], "findings s1 findings-3.md");
                assert_eq!(saved(&world).red_after, 2);
                assert!(!file(&world, "round-4").exists());
                assert_eq!(fs::read(file(&world, "findings-2.md")).expect("one"), first);
                let round = fs::read_to_string(file(&world, "round-3")).expect("round");
                assert_eq!(round == "kept", bare);
                // Two rounds with its findings since: which is its own?
                fs::remove_file(file(&world, "landings.tsv")).expect("no receipt");
                fs::write(file(&world, "round-4"), "x").expect("round");
                fs::write(file(&world, "findings-4.md"), &first).expect("findings");
                let why = refused(&world, &red);
                assert!(why.contains("rounds 3, 4 were reserved since"), "{why}");
                // The state it went to since tells no more.
                set(&world, |step| step.state = StepState::Agreed);
                let why = refused(&world, &red);
                assert!(why.contains("rounds 3, 4 were reserved since"), "{why}");
            }
        }
    }

    #[test]
    fn a_kept_round_with_anothers_file_is_not_written_over() {
        for kind in KINDS {
            let world = stacks(kind);
            redden(&world);
            let output = landed(&world, "s1");
            fs::create_dir(file(&world, "fix-round")).expect("cut");
            record(&world, "s1", &output).expect_err("cut");
            fs::remove_dir(file(&world, "fix-round")).expect("uncut");
            let own = fs::read(file(&world, "findings-2.md")).expect("findings");
            for name in ["findings-2.md", "answers-2.md"] {
                fs::write(file(&world, name), "another's").expect("file");
                let why = record(&world, "s1", &output).expect_err(name);
                assert!(why.contains(name), "{why}");
                assert_eq!(fs::read(file(&world, name)).expect(name), b"another's");
                fs::remove_file(file(&world, name)).expect(name);
                fs::write(file(&world, "findings-2.md"), &own).expect("own");
            }
            record(&world, "s1", &output).expect("resumed");
        }
    }

    #[test]
    fn an_interrupted_red_is_one_red_and_one_round() {
        for kind in KINDS {
            for red in [true, false] {
                let world = stacks(kind);
                if red {
                    redden(&world);
                } else {
                    let two = pr(&world, 11);
                    let changes = &mut world.forge.state().changes;
                    changes.get_mut(&two).expect("pr").mergeable = Mergeability::Conflict;
                }
                let output = landed(&world, "s1");
                fs::create_dir(file(&world, "fix-round")).expect("cut");
                for _ in 0..2 {
                    record(&world, "s1", &output).expect_err("cut");
                    assert_eq!(saved(&world).red_after, u32::from(red));
                    held(&world);
                }
                fs::remove_dir(file(&world, "fix-round")).expect("uncut");
                let halves = ["recording.json", "recording.md"];
                let kept = halves.map(|name| fs::read(file(&world, name)).expect(name));
                let other = output.replace("test", "other") + " more";
                record(&world, "s1", &other).expect_err("another output");
                let why = if red { "red" } else { "conflict" };
                // Cut off before the round it kept was reserved, then before
                // its receipt.
                for undone in [["round-2", "findings-2.md"], ["landings.tsv", "fix-round"]] {
                    for name in undone {
                        fs::remove_file(file(&world, name)).expect(name);
                    }
                    for (name, bytes) in halves.iter().zip(&kept) {
                        fs::write(file(&world, name), bytes).expect("half");
                    }
                    assert_eq!(
                        record(&world, "s1", &output).expect("resumed"),
                        [
                            "step s1 review".to_owned(),
                            "findings s1 findings-2.md".to_owned(),
                            format!("owner s1 why={why}")
                        ]
                    );
                }
                assert_eq!(saved(&world).red_after, u32::from(red));
                assert!(!file(&world, "round-3").exists());
                let marked = fs::read_to_string(file(&world, "fix-round")).expect("fix-round");
                assert_eq!(marked, "2\n");
                assert!(!file(&world, "recording.json").exists());
                let before = world.run.read("state.tsv");
                let again = record(&world, "s1", &output).expect("replay");
                assert!(matches!(&again[..], [line] if line.starts_with("replay s1: ")));
                assert_eq!(world.run.read("state.tsv"), before);
                // The next landing ends the same way: it is another one.
                set(&world, |step| step.state = StepState::Agreed);
                fs::remove_file(file(&world, "findings-2.md")).expect("settled");
                let second = landed(&world, "s1");
                assert_eq!(second.lines().last(), output.lines().last());
                record(&world, "s1", &second).expect("second");
                assert_eq!(saved(&world).red_after, 2 * u32::from(red));
                assert!(file(&world, "findings-3.md").exists());
            }
        }
    }

    #[test]
    fn a_later_session_goes_on_with_a_red_half_recorded() {
        for kind in KINDS {
            let world = stacks(kind);
            redden(&world);
            let start = world.run.read("state.tsv");
            let output = landed(&world, "s1");
            fs::create_dir(file(&world, "fix-round")).expect("cut");
            record(&world, "s1", &output).expect_err("cut");
            fs::remove_dir(file(&world, "fix-round")).expect("uncut");
            // The checkpoint published the step as it was before.
            let half = file(&world, "recording.json");
            let here = world.run.dir.display().to_string();
            let text = fs::read_to_string(&half).expect("half");
            fs::write(&half, text.replace(&here, "/earlier")).expect("carried");
            fs::write(world.run.dir.join("state.tsv"), start).expect("state");
            held(&world);
            let copy = fs::read_to_string(file(&world, "recording.md")).expect("copy");
            let lines = record(&world, "s1", &copy).expect("resumed");
            assert_eq!(lines.last().expect("line"), "owner s1 why=red");
            assert_eq!(saved(&world).red_after, 1);
            assert!(file(&world, "findings-2.md").exists());
            assert!(!file(&world, "round-3").exists());
        }
    }

    #[test]
    fn a_withdrawn_lift_holds_the_step_and_asks_for_no_approval() {
        for kind in KINDS {
            for (why, asked) in [
                ("lift withdrawn: a new commit", false),
                ("lift not carried: x", true),
                ("a review", true),
            ] {
                let world = stacks(kind);
                let one = pr(&world, 11);
                let output = format!("head {one} {} -\nreview-required {one} {why}", sha(11));
                job(&world, "s1", "land-1", &output);
                let lines = record(&world, "s1", &output).expect("recorded");
                let line = asked.then(|| format!("approval {one}"));
                assert_eq!(lines, Vec::from_iter(line));
                let rows = world.run.waiting().expect("waiting");
                assert!(matches!(&rows[..], [row] if row.reference == one && row.why == why));
                let again = record(&world, "s1", &output).expect("replay");
                assert!(again.len() == 1 && again[0].starts_with("replay "));
                assert_eq!(world.run.waiting().expect("waiting"), rows);
            }
        }
    }

    #[test]
    fn an_older_larchs_partial_red_goes_on_or_is_asked_about() {
        for kind in KINDS {
            // It counted the red, and reserved its round.
            let world = stacks(kind);
            let red = older_red(&world);
            set(&world, |step| {
                step.red_after = 1;
                step.state = StepState::Review;
            });
            fs::write(file(&world, "round-2"), "2026-01-01T00:00:00Z\t-\n").expect("round");
            let lines = record(&world, "s1", &red).expect("resumed");
            assert_eq!(lines[1], "findings s1 findings-2.md");
            assert_eq!(saved(&world).red_after, 1);
            assert!(!file(&world, "round-3").exists());

            // It got to the end: its receipt is what it left.
            fs::remove_file(file(&world, "landings.tsv")).expect("no receipt");
            let lines = record(&world, "s1", &red).expect("whole");
            assert!(lines.len() == 1 && lines[0].starts_with("replay s1: an earlier larch"));

            // Whether it counted the red can't be told.
            let world = stacks(kind);
            let red = older_red(&world);
            set(&world, |step| step.red_after = 1);
            for _ in 0..2 {
                let why = refused(&world, &red);
                assert!(why.contains("Is this red counted?"), "{why}");
                assert_eq!(world.run.waiting().expect("waiting").len(), 1);
                assert!(!file(&world, "round-2").exists());
            }
        }
    }

    #[test]
    fn a_result_lost_after_the_merge_is_read_from_the_forge() {
        for kind in KINDS {
            let world = stacks(kind);
            landed(&world, "s1");
            let calls = world.forge.state().calls.clone();
            let lines = record(&world, "s1", "").expect("reconciled");
            assert_eq!(lines[0], "step s1 merged");
            assert_eq!(world.forge.state().calls, calls, "no second merge");
            let lines_after = calls.len();
            // What merged is named again, for a record that died unheard.
            let again = record(&world, "s1", "error: x").expect("replay");
            assert!(again[0].starts_with("replay "));
            let lib = names(kind).lib;
            let commits: Vec<String> = [11, 12]
                .map(|number| {
                    let commit = &world.forge.state().changes[&pr(&world, number)].merge_commit;
                    format!("landed {lib} {}", commit.as_deref().expect("commit"))
                })
                .into();
            assert_eq!(again[1..], commits);
            assert_eq!(world.forge.state().calls.len(), lines_after);
        }
    }

    /// A job that was lost never wrote its `result.env`.
    #[test]
    fn an_older_larchs_lost_landing_is_read_from_the_forge() {
        for kind in KINDS {
            let world = stacks(kind);
            job(&world, "s1", "land-1", "");
            fs::remove_file(file(&world, "bgjob/land-1.result.env")).expect("lost");
            let lines = record(&world, "s1", "").expect("open");
            assert!(lines[0].starts_with("blocked s1 its landing has no result: "));
            merge_all(&world);
            let lines = record(&world, "s1", "").expect("reconciled");
            assert_eq!(lines[0], "step s1 merged");
        }
    }

    #[test]
    fn a_replay_names_only_what_the_receipt_vouches_for() {
        for kind in KINDS {
            let world = stacks(kind);
            let output = landed(&world, "s1");
            record(&world, "s1", &output).expect("merged");
            let receipts = file(&world, "landings.tsv");
            let receipt = fs::read_to_string(&receipts).expect("receipt");
            let digest = receipt.split(['\t', '/']).next().expect("digest");
            let kept = file(&world, &format!("landed-{digest}.md"));
            let text = fs::read_to_string(&kept).expect("kept");
            fs::write(&kept, text.replace("head ", "head x")).expect("changed");
            let why = record(&world, "s1", &output).expect_err("changed");
            assert!(why.contains("is not the output recorded"), "{why}");
            fs::remove_file(&kept).expect("gone");
            let why = record(&world, "s1", &output).expect_err("gone");
            assert!(why.contains("is gone"), "{why}");
            // Nothing merged by any other landing is named.
            fs::write(&kept, text).expect("there");
            fs::write(&receipts, receipt.replace("merged", "blocked")).expect("receipt");
            let lines = record(&world, "s1", &output).expect("replay");
            assert_eq!(lines.len(), 1, "{lines:?}");
        }
    }

    #[test]
    fn a_result_cut_off_after_its_attempt_line_is_read_from_the_forge() {
        for kind in KINDS {
            for whole in [1, 2] {
                let world = stacks(kind);
                let output = landed(&world, "s1");
                let cut: Vec<&str> = output.lines().take(whole).collect();
                refused(&world, &format!("{output}\nmore"));
                refused(&world, &cut.join("\n").replace("s1 1.", "s1 2."));
                let lines = record(&world, "s1", &cut.join("\n")).expect("reconciled");
                assert_eq!(lines[0], "step s1 merged");
                let again = record(&world, "s1", &output).expect("replay");
                assert_eq!(again.len(), 3, "{again:?}");
            }
        }
    }

    #[test]
    fn a_landing_with_no_result_blocks_with_its_cause() {
        for kind in KINDS {
            let world = stacks(kind);
            // No landing of the step ran.
            refused(&world, "error: x");
            let (forge, workspace) = (world.dyn_forge(), FakeWorkspace::default());
            world.forge.state().failing.insert("read_change".to_owned());
            let died = land(forge, &world.pace, &world.run, &workspace, "s1", None);
            let why = block_on(died).expect_err("no result");
            world.forge.state().failing.clear();
            let cause = |want: &str| {
                let before = world.run.read("state.tsv");
                let lines = record(&world, "s1", &why).expect("blocked");
                assert!(
                    matches!(&lines[..], [line] if line.starts_with("blocked s1 its landing has no result: ") && line.contains(want)),
                    "{want}: {lines:?}"
                );
                assert_eq!(world.run.read("state.tsv"), before);
                assert!(next(&world).contains(&"land s1".to_owned()), "land again");
            };
            cause("#11 is open, not merged: land again".trim_start_matches("#11 "));
            fs::write(file(&world, "merge-sent.tsv"), "x").expect("sent");
            cause("is still to be checked");
            fs::remove_file(file(&world, "merge-sent.tsv")).expect("sent");
            world.forge.state().failing.insert("read_change".to_owned());
            cause("can't be read");
            world.forge.state().failing.clear();
            merge_all(&world);
            let one = pr(&world, 11);
            let moved = |head: String| {
                let mut fake = world.forge.state();
                fake.trees.insert(sha(11), "reviewed".to_owned());
                fake.trees.insert(sha(99), "other".to_owned());
                let change = fake.changes.get_mut(&one).expect("pr");
                change.base_commit = Some(sha(1));
                change.head = head;
                drop(fake);
            };
            moved(sha(99));
            cause(&format!("not at {}", sha(11)));
            moved(sha(11));
            let lock = format!("{} s1 of {}\n", std::process::id(), world.run.epic());
            fs::write(file(&world, "landing.lock"), lock).expect("lock");
            cause("still runs");
            fs::remove_file(file(&world, "landing.lock")).expect("unlock");
            // A lock that doesn't tell its holder is no ended landing.
            let locks = world.scratch().join("locks");
            fs::create_dir_all(&locks).expect("locks");
            for lock in [file(&world, "landing.lock"), locks.join("h_o_r.lock")] {
                fs::write(&lock, "?").expect("lock");
                cause("names no holder");
                fs::remove_file(&lock).expect("lock");
                fs::create_dir(&lock).expect("unreadable");
                cause("can't be told");
                fs::remove_dir(&lock).expect("lock");
                symlink("/nowhere/lock", &lock).expect("dangling");
                cause("it is no regular file");
                fs::remove_file(&lock).expect("lock");
            }
            fs::remove_dir_all(&locks).expect("locks");
            symlink("/nowhere/locks", &locks).expect("dangling");
            cause("it leads to no directory");
            fs::remove_file(&locks).expect("locks");
            fs::write(&locks, "").expect("no directory");
            cause("can't be told");
            fs::remove_file(&locks).expect("locks");
            let lines = record(&world, "s1", &why).expect("reconciled");
            assert_eq!(lines[0], "step s1 merged");
        }
    }
}
