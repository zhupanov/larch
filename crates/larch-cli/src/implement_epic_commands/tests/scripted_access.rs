//! Who may ask for a scripted step (#9778): the author and last editor of a
//! chore or reformat block need write access to every project it acts on, and
//! so does the author of a done comment to the step's project.
#[cfg(test)]
mod scripted_access_tests {
    use super::super::{FakeWorkspace, World, block_on, lines, names};
    use crate::implement_epic_commands::{
        WaitingSettleArgs,
        scripted::{reformat_make, reformat_recheck, run_chore},
        steps::waiting_settle,
    };
    use larch_core::implement_epic::{
        chore,
        forge::{AccessTier, Account, Branch, Comment, ForgeKind},
        table::{StateTable, Step, StepKind},
    };
    use std::sync::atomic::Ordering;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn named(login: &str) -> Account {
        Account {
            id: format!("id-{login}"),
            login: login.to_owned(),
        }
    }

    /// Step `s1` on issue 8 of the app project by `ann`, who can write there
    /// and only read the lib project. The run is of protocol 1, which settles
    /// a question on the answer the test gives.
    fn world(kind: ForgeKind, step: StepKind, body: &str) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        let forge = &world.forge;
        for project in [n.app, n.lib] {
            forge.add_project(project);
        }
        forge.set_tier(n.app, "ann", AccessTier::Write);
        forge.set_tier(n.lib, "ann", AccessTier::Read);
        let issue = format!("{}#8", n.app);
        forge.add_issue(&issue, "Clean up", body);
        forge.state().issues.get_mut(&issue).expect("issue").author = Some(named("ann"));
        world
            .run
            .save_table(&StateTable::new(vec![Step::new("s1", step, Some(&issue))]))
            .expect("table");
        world
    }

    /// A chore that deletes a branch of the lib project and closes an issue
    /// of it.
    fn chore_world(kind: ForgeKind) -> World {
        let lib = names(kind).lib;
        let world = world(
            kind,
            StepKind::Chore,
            &format!(
                "{}\n```chore\ndelete-branch {lib} old\nclose-issue {lib}#9 stale\n```\n",
                chore::CHORE_MARKER
            ),
        );
        world.forge.add_issue(&format!("{lib}#9"), "Old", "");
        world.forge.state().branches.insert(
            format!("{lib}:old"),
            Branch {
                head: "a11ce".repeat(8),
                protected: false,
                default: false,
            },
        );
        world
    }

    fn edited(world: &World, editor: Option<Account>) {
        let mut state = world.forge.state();
        let issue = state
            .issues
            .values_mut()
            .find(|issue| issue.title == "Clean up");
        issue.expect("issue").edits = vec![editor];
        drop(state);
    }

    fn chore_run(world: &World) -> (Vec<String>, u8) {
        let outcome = block_on(run_chore(world.dyn_forge(), &world.run, "s1")).expect("chore");
        (outcome.lines, outcome.code)
    }

    /// The step is held with a question and the forge was not written to: the
    /// question.
    fn held(world: &World, lines: &[String]) -> String {
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("held q") && lines[0].ends_with(" untrusted block"),
            "{lines:?}"
        );
        assert_eq!(world.forge.state().calls, Vec::<String>::new());
        let rows = world.run.waiting().expect("waiting");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].holds, ["s1"]);
        rows[0].why.clone()
    }

    #[test]
    fn a_source_writer_without_target_access_runs_nothing_until_it_is_given() {
        for kind in KINDS {
            let n = names(kind);
            let world = chore_world(kind);
            let (lines_out, code) = chore_run(&world);
            assert_eq!(code, 1);
            let why = held(&world, &lines_out);
            for part in [
                "the author `ann` (id id-ann) has read access only to",
                n.lib,
                "Answering yes does not authorize it",
                "replace the step",
                "abandon the step",
            ] {
                assert!(why.contains(part), "{part}: {why}");
            }
            // The operator says yes: the unchanged block still does nothing.
            let settled = lines(waiting_settle(&WaitingSettleArgs {
                run: world.run.dir.clone(),
                reference: "q1".to_owned(),
                answer: Some("yes".to_owned()),
                lift: None,
                withdrawn: None,
            }));
            assert_eq!(settled, ["settled q1"]);
            held(&world, &chore_run(&world).0);

            world.forge.set_tier(n.lib, "ann", AccessTier::Write);
            let (done, code) = chore_run(&world);
            assert_eq!(
                (done.last().map(String::as_str), code),
                (Some("chore s1 2 0"), 0)
            );
            let state = world.forge.state();
            assert!(!state.branches.contains_key(&format!("{}:old", n.lib)));
            assert!(!state.issues[&format!("{}#9", n.lib)].open);
            drop(state);
        }
    }

    #[test]
    fn an_author_or_editor_not_shown_to_write_holds_the_chore() {
        type Set = fn(&World);
        let cases: [(&str, Set); 6] = [
            ("the last editor `eve` (id id-eve) has no access", |world| {
                edited(world, Some(named("eve")));
            }),
            ("no account for the last editor", |world| {
                edited(world, None);
            }),
            ("no account for the author", |world| {
                let mut state = world.forge.state();
                for issue in state.issues.values_mut() {
                    issue.author = None;
                }
            }),
            ("author and last editor could not be read", |world| {
                world.forge.state().failing.insert("issue_text".to_owned());
            }),
            ("could not be read (", |world| {
                world
                    .forge
                    .state()
                    .failing
                    .insert("access_level".to_owned());
            }),
            ("could not be read (", |world| {
                // The login now belongs to another account.
                let mut state = world.forge.state();
                state.login_holders.insert("ann".to_owned(), "9".to_owned());
            }),
        ];
        for kind in KINDS {
            for (part, set) in cases {
                let world = chore_world(kind);
                world
                    .forge
                    .set_tier(names(kind).lib, "ann", AccessTier::Write);
                set(&world);
                let why = held(&world, &chore_run(&world).0);
                assert!(why.contains(part), "{part}: {why}");
            }
        }
    }

    #[test]
    fn a_done_comment_counts_only_from_an_account_that_can_write() {
        for kind in KINDS {
            let n = names(kind);
            let world = chore_world(kind);
            world.forge.set_tier(n.lib, "ann", AccessTier::Write);
            let issue = format!("{}#8", n.app);
            let body = world.forge.state().issues[&issue].body.clone();
            let actions = chore::parse_block(&body).expect("actions");
            // Marked trusted, though the GitHub binding reports every comment
            // untrusted: the permission answer decides, not this mark.
            let comment = Comment {
                id: "41".to_owned(),
                author: "mel".to_owned(),
                author_id: "id-mel".to_owned(),
                trusted: true,
                body: chore::done_marker("s1", 1, &actions[0]),
                created_at: String::new(),
                system: false,
            };
            world
                .forge
                .state()
                .issues
                .get_mut(&issue)
                .expect("issue")
                .comments
                .push(comment);
            // Unread, the action may be done or not: nothing runs.
            world
                .forge
                .state()
                .login_holders
                .insert("mel".to_owned(), "9".to_owned());
            let why = held(&world, &chore_run(&world).0);
            assert!(why.contains("done comment 41, by `mel`"), "{why}");
            world.forge.state().login_holders.clear();
            world.run.save_waiting(&[]).expect("waiting");
            // So is one by an account the forge does not name.
            let author_of = |id: &str| {
                let mut state = world.forge.state();
                let issue = state.issues.get_mut(&issue).expect("issue");
                id.clone_into(&mut issue.comments[0].author_id);
                drop(state);
            };
            author_of("");
            let why = held(&world, &chore_run(&world).0);
            assert!(
                why.contains("no account for the author of action 1's done comment 41"),
                "{why}"
            );
            author_of("id-mel");

            for tier in [AccessTier::Write, AccessTier::Read] {
                world.forge.set_tier(n.app, "mel", tier);
                let (out, _) = chore_run(&world);
                // A reader's marker is none: the branch, still there, is
                // deleted then, and the first pass did the other action.
                assert_eq!(out.last().map(String::as_str), Some("chore s1 1 1"));
                let first = if tier == AccessTier::Write {
                    "already 1"
                } else {
                    "done 1"
                };
                assert!(out[0].starts_with(first), "{out:?}");
                // The run's own markers count by the same rule.
                world.forge.set_tier(n.app, "run-bot", AccessTier::Write);
            }
        }
    }

    #[test]
    fn a_reformat_runs_only_with_write_access_where_it_runs() {
        for kind in KINDS {
            let n = names(kind);
            let world = world(kind, StepKind::Reformat, "```reformat\nmake fmt\n```\n");
            let workspace = FakeWorkspace::default();
            let make = || {
                block_on(reformat_make(
                    world.dyn_forge(),
                    &world.pace,
                    &world.run,
                    &workspace,
                    "s1",
                ))
                .expect("make")
            };
            assert_eq!(make(), ["full nothing changed"]);
            // The title and labels are read before the branch is pushed.
            let failing = |set: bool| {
                let mut state = world.forge.state();
                if set {
                    state.failing.insert("read_issue".to_owned());
                } else {
                    state.failing.remove("read_issue");
                }
            };
            let pushed = workspace.pushed.load(Ordering::Relaxed);
            failing(true);
            block_on(reformat_make(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &workspace,
                "s1",
            ))
            .expect_err("no title");
            failing(false);
            assert_eq!(workspace.pushed.load(Ordering::Relaxed), pushed);
            world.forge.set_tier(n.app, "ann", AccessTier::Read);
            let why = held(&world, &make());
            assert!(why.contains("has read access only to"), "{why}");
            world.run.save_waiting(&[]).expect("waiting");

            // The check runs the commands in the PR's project.
            world.forge.set_tier(n.app, "ann", AccessTier::Write);
            let pr = format!("{}{}5", n.lib, n.change);
            world.forge.add_change(&pr, "8-reformat", "abc");
            let mut table = world.run.table().expect("table");
            table.get_mut("s1").expect("s1").mr = vec![pr];
            world.run.save_table(&table).expect("table");
            let checked = block_on(reformat_recheck(
                world.dyn_forge(),
                &world.pace,
                &world.run,
                &workspace,
                "s1",
            ))
            .expect("check");
            let why = held(&world, &checked);
            assert!(why.contains(n.lib), "{why}");
        }
    }
}
