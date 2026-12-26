//! A step's own close (#9270): under protocol 2 the sync leaves an issue
//! closed when its step is `merged`, when one of the step's merged PRs closed
//! it, or when the step's owner or a landing of it is under way; on both fake
//! forges, and a protocol-1 run of the same fixture, unchanged.
#[cfg(test)]
mod own_closes_tests {
    use super::super::{World, block_on, check, lines, names};
    use crate::implement_epic_commands::{
        StepArgs, StepOnlyArgs, checkpoint::sync_children, landing::post_merge, locks::lock_dir,
        steps,
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::{ChangeState, Closer, ForgeKind},
        landing::{lock_line, lock_name},
        ops::ChildStatus,
        table::{StateTable, Step, StepKind, StepState},
    };

    const COMMIT: &str = "c0ffee1c0ffee1c0ffee1c0ffee1c0ffee1c0ffe";

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        format!("{}{}{number}", names(kind).app, names(kind).change)
    }

    /// A merged change `pr`, and how the forge names it as a closer: GitHub
    /// by its page, GitLab by its global id.
    fn merged(world: &World, pr: &str) -> Closer {
        world
            .forge
            .add_change(pr, &format!("{pr}-branch"), "abc1234");
        {
            let mut state = world.forge.state();
            let change = state.changes.get_mut(pr).expect("change");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(COMMIT.to_owned());
            drop(state);
        }
        let change = block_on(world.dyn_forge().read_change(pr)).expect("change");
        Closer::Change(change.global_id.unwrap_or(change.url))
    }

    fn closed_by(world: &World, reference: &str, closer: &Closer) {
        let mut state = world.forge.state();
        let item = state.issues.get_mut(reference).expect("issue");
        item.open = false;
        item.closer = Some(closer.clone());
        drop(state);
    }

    fn name(closer: &Closer) -> &str {
        match closer {
            Closer::Change(pr) => pr,
            Closer::Other(_) => "-",
        }
    }

    /// An epic with children `#2` to `#8`, closed: s2 merged and closed by
    /// its PR; s3 doing and running, closed by its owner's landing; s4 doing,
    /// not running, closed by s2's PR; s5 in review, closed by its own merged
    /// PR; s6 agreed, its landing holding the project's lock; s7 doing and
    /// running, closed by a person; s8 in review and running with its PR
    /// still open, closed by a person. A forge names only a merged change
    /// as a closer, so s8's open PR is none.
    fn fixture(kind: ForgeKind, protocol: u8) -> (World, Vec<Closer>) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        for number in 2..=8 {
            let reference = issue(kind, number);
            world
                .forge
                .add_issue(&reference, &format!("Leaf {number}"), "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&reference)
                .expect("child")
                .parent = Some(n.epic.to_owned());
        }
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let closers = vec![
            merged(&world, &pr(kind, 50)),
            merged(&world, &pr(kind, 51)),
            merged(&world, &pr(kind, 52)),
        ];
        let person = Closer::Other(Some("alice".to_owned()));
        let open = pr(kind, 53);
        world
            .forge
            .add_change(&open, &format!("{open}-branch"), "abc1234");
        let mut steps = Vec::new();
        for (step, number, state, mr, closer) in [
            ("s2", 2, StepState::Merged, Some(50), &closers[0]),
            ("s3", 3, StepState::Doing, None, &closers[1]),
            ("s4", 4, StepState::Doing, None, &closers[0]),
            ("s5", 5, StepState::Review, Some(52), &closers[2]),
            ("s6", 6, StepState::Agreed, None, &closers[0]),
            ("s7", 7, StepState::Doing, None, &person),
            ("s8", 8, StepState::Review, Some(53), &person),
        ] {
            let reference = issue(kind, number);
            let mut row = Step::new(step, StepKind::Issue, Some(&reference));
            row.state = state;
            row.mr = mr.map(|number| pr(kind, number)).into_iter().collect();
            row.decided_alone = Some(0);
            steps.push(row);
            closed_by(&world, &reference, closer);
        }
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world.run.write("running", "s3\ns7\ns8\n").expect("running");
        let locks = lock_dir(
            &crate::implement_epic_commands::Run::settings().expect("settings"),
            &world.run.dir,
        );
        std::fs::create_dir_all(&locks).expect("locks");
        std::fs::write(
            locks.join(lock_name("forge.test", n.app)),
            lock_line(std::process::id(), "s6", n.epic),
        )
        .expect("lock");
        (world, closers)
    }

    fn comments(world: &World, reference: &str) -> Vec<String> {
        world.forge.state().issues[reference]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    /// PR 51 is shown to be s3's: its branch and description name the issue.
    fn made_for_s3(world: &World, kind: ForgeKind) {
        if let Some(change) = world.forge.state().changes.get_mut(&pr(kind, 51)) {
            change.branch = "3-leaf".to_owned();
            change.description = format!("Part of {}.", issue(kind, 3));
            change.head = "abc1234abc1234abc1234abc1234abc1234abc12".to_owned();
        }
    }

    fn own_closes(kind: ForgeKind) {
        let (world, closers) = fixture(kind, 2);
        let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        let (c50, c51, c52) = (name(&closers[0]), name(&closers[1]), name(&closers[2]));
        let s = |number| issue(kind, number);
        for line in [
            format!(
                "differs s2 {} closed by {c50}, step is merged: left closed",
                s(2)
            ),
            format!(
                "differs s3 {} closed by {c51}, step is doing: left closed",
                s(3)
            ),
            format!("differs s4 {} closed, step is doing", s(4)),
            format!("repaired s4 {} in-progress", s(4)),
            format!(
                "differs s5 {} closed by {c52}, step is review: left closed",
                s(5)
            ),
            format!(
                "differs s6 {} closed by {c50}, step is agreed: left closed",
                s(6)
            ),
            format!("differs s7 {} closed, step is doing", s(7)),
            format!("differs s8 {} closed, step is review", s(8)),
        ] {
            assert!(synced.contains(&line), "{line}: {synced:?}");
        }
        for number in [2, 3, 5, 6, 7, 8] {
            assert!(!world.forge.state().issues[&s(number)].open, "{number}");
            assert!(comments(&world, &s(number)).is_empty(), "{number}");
        }
        // Another step's PR closed s4 early: reopened with today's comment.
        let reopened = world.forge.state().issues[&s(4)].clone();
        assert!(reopened.open);
        assert_eq!(reopened.status, Some(ChildStatus::InProgress));
        assert_eq!(
            comments(&world, &s(4)),
            [format!(
                "Reopened: {c50} closed this issue through a closing keyword, but step `s4` of the epic is doing."
            )]
        );
        // A person's close is a question, even while the owner runs, and
        // while the step's PR is open.
        let waiting = world.run.waiting().expect("waiting");
        assert_eq!(waiting.len(), 2, "{waiting:?}");
        for (entry, number) in waiting.iter().zip([7, 8]) {
            assert!(
                entry
                    .why
                    .starts_with(&format!("{} was closed by a person", s(number))),
                "{waiting:?}"
            );
        }

        // s3's owner hands back merged; post-merge runs; the step closes
        // with no reopen.
        made_for_s3(&world, kind);
        let dir = world.run.step_dir("s3").expect("dir");
        super::super::reviewed_at(&dir, "abc1234abc1234abc1234abc1234abc1234abc12");
        std::fs::write(
            dir.join("handback.md"),
            format!(
                "step: s3\nverdict: merged\nmr: {}\nhead: {}\nmerged: {COMMIT}\nlanding: merged s3\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n",
                pr(kind, 51),
                "abc1234abc1234abc1234abc1234abc1234abc12"
            ),
        )
        .expect("handback");
        let recorded = lines(steps::record(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: "s3".to_owned(),
        }));
        assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
        let again = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            again.contains(&format!(
                "differs s3 {} closed by {c51}, step is merged: left closed",
                s(3)
            )),
            "{again:?}"
        );
        world.forge.script_checks(
            names(kind).app,
            COMMIT,
            vec![vec![check("test", Conclusion::Success)]],
        );
        let pipeline = block_on(post_merge(
            world.dyn_forge(),
            &world.pace,
            names(kind).app,
            COMMIT,
        ))
        .expect("post-merge");
        assert_eq!(pipeline[0], "pipeline green success https://ci/test");
        lines(steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: "close".to_owned(),
            step: "s3".to_owned(),
            argument: None,
        }));
        let last = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(!last.iter().any(|line| line.contains(&s(3))), "{last:?}");
        let closed = world.forge.state().issues[&s(3)].clone();
        assert!(!closed.open);
        assert_eq!(comments(&world, &s(3)), Vec::<String>::new());
    }

    #[test]
    fn a_steps_own_close_is_left_closed_on_both_forges() {
        own_closes(ForgeKind::GitHub);
        own_closes(ForgeKind::GitLab);
    }

    #[test]
    fn protocol_one_reopens_every_early_close_as_before() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, closers) = fixture(kind, 1);
            let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
            assert!(
                !synced.iter().any(|line| line.ends_with("left closed")),
                "{synced:?}"
            );
            let s2 = issue(kind, 2);
            assert!(synced.contains(&format!("differs s2 {s2} closed, step is merged")));
            assert!(world.forge.state().issues[&s2].open);
            assert_eq!(
                comments(&world, &s2),
                [format!(
                    "Reopened: {} closed this issue through a closing keyword, but step `s2` of the epic is merged.",
                    name(&closers[0])
                )]
            );
        }
    }
}
