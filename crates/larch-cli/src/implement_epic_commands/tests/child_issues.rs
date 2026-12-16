//! Child issues and the epic's end under protocol 2 (#9167): `step done`,
//! `reopen --person`, the children counts, the child limit, `finish`, and the
//! continuation of a closed epic, on both fake forges; and a protocol-1 run
//! of the same fixtures, unchanged.
#[cfg(test)]
mod child_issues_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        AddArgs, FoundArgs, Outcome, ReopenArgs, SplitArgs, StepArgs,
        checkpoint::{checkpoint, finish_epic, reopen, sync_children},
        steps,
    };
    use larch_core::implement_epic::{
        blocks,
        forge::{Closer, FailureKind, ForgeKind, Resolution},
        ops::ChildStatus,
        sync::unadopted_marker,
        table::{FoundRow, StateTable, Step, StepKind, StepState},
    };

    use larch_test_support::CallHook;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const WHY: &str = "answered on the issue: the old API is unused";

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    /// An epic with children `#2` to `#9` in the app project, and a run of
    /// `protocol`.
    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        for number in 2..=9 {
            child(&world, kind, number);
        }
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        world
    }

    fn child(world: &World, kind: ForgeKind, number: u32) {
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
            .parent = Some(names(kind).epic.to_owned());
    }

    /// Steps `(name, issue number or none, state, PR)`.
    fn table(world: &World, kind: ForgeKind, steps: &[(&str, Option<u32>, StepState, bool)]) {
        let steps = steps
            .iter()
            .map(|(name, number, state, pr)| {
                let reference = number.map(|number| issue(kind, number));
                let mut step = Step::new(name, StepKind::Issue, reference.as_deref());
                step.state = *state;
                if *pr {
                    step.mr = vec![format!("{}{}50", names(kind).app, names(kind).change)];
                }
                step.decided_alone = Some(0);
                step
            })
            .collect();
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
    }

    fn step(
        world: &World,
        operation: &str,
        name: &str,
        argument: Option<&str>,
    ) -> Result<Outcome, String> {
        steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: operation.to_owned(),
            step: name.to_owned(),
            argument: argument.map(str::to_owned),
        })
    }

    fn log(world: &World, name: &str) -> String {
        std::fs::read_to_string(world.run.dir.join("steps").join(name).join("log.md"))
            .unwrap_or_default()
    }

    fn comments(world: &World, reference: &str) -> Vec<String> {
        world.forge.state().issues[reference]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    fn state_of(world: &World, name: &str) -> StepState {
        world
            .run
            .table()
            .expect("table")
            .get(name)
            .expect("step")
            .state
    }

    fn done_with_no_pr(kind: ForgeKind) {
        let world = world(kind, 2);
        table(
            &world,
            kind,
            &[
                ("s2", Some(2), StepState::Todo, false),
                ("s5", Some(5), StepState::Doing, true),
                ("s6", None, StepState::Todo, false),
                ("s7", Some(7), StepState::Doing, false),
                ("s3", Some(7), StepState::Todo, false),
            ],
        );
        let s2 = issue(kind, 2);
        let comment = format!(
            "Step s2 is done with no PR or review of its own: its Done-when holds with no change to make. {WHY} (/implement-epic)"
        );

        // A failure before the close: the note, the state, and the comment
        // are written; the issue stays open.
        world.forge.state().denied.insert("set_status".to_owned());
        let first = lines(step(&world, "done", "s2", Some(WHY)));
        assert_eq!(first[0], "step s2 done");
        assert!(
            first[1].starts_with(&format!("differs - {s2} status not written")),
            "{first:?}"
        );
        assert_eq!(state_of(&world, "s2"), StepState::Done);
        assert_eq!(comments(&world, &s2), std::slice::from_ref(&comment));
        assert!(world.forge.state().issues[&s2].open);

        // The retry logs and comments nothing more, and closes the issue Done.
        world.forge.state().denied.clear();
        let second = lines(step(&world, "done", "s2", Some(WHY)));
        assert_eq!(
            second,
            ["step s2 done".to_owned(), format!("status {s2} done")]
        );
        assert_eq!(
            log(&world, "s2")
                .matches(&format!(" note: done with no PR: {WHY}"))
                .count(),
            1,
            "{}",
            log(&world, "s2")
        );
        assert_eq!(comments(&world, &s2), [comment]);
        let closed = world.forge.state().issues[&s2].clone();
        assert!(!closed.open);
        assert_eq!(closed.status, Some(ChildStatus::Done));
        let table = world.run.table().expect("table");
        let row = table.get("s2").expect("s2");
        assert!(
            row.mr.is_empty() && row.head.is_empty(),
            "no review recorded"
        );
        assert_eq!(row.review.to_string(), "-");

        // A step with a PR, with no issue, or a blank or long why: refused,
        // nothing written.
        let before = world.run.read("state.tsv");
        for (name, why) in [("s5", WHY), ("s6", WHY), ("s7", " "), ("s7", "a\nb")] {
            assert!(
                step(&world, "done", name, Some(why)).is_err(),
                "{name} {why:?}"
            );
            assert_eq!(log(&world, name), "", "{name}");
        }
        assert!(step(&world, "done", "s7", None).is_err());
        assert_eq!(world.run.read("state.tsv"), before);

        // Two steps share an issue: it stays open In progress.
        let s7 = issue(kind, 7);
        let shared = lines(step(&world, "done", "s7", Some(WHY)));
        assert_eq!(
            shared,
            [
                "step s7 done".to_owned(),
                format!("status {s7} in-progress"),
                format!("kept {s7} s3"),
            ]
        );
        let kept = world.forge.state().issues[&s7].clone();
        assert!(kept.open);
        assert_eq!(kept.status, Some(ChildStatus::InProgress));
    }

    #[test]
    fn done_closes_a_step_with_no_pr_once_on_both_forges() {
        done_with_no_pr(ForgeKind::GitHub);
        done_with_no_pr(ForgeKind::GitLab);
    }

    fn reopened_on_the_operators_word(kind: ForgeKind) {
        let world = world(kind, 2);
        table(
            &world,
            kind,
            &[
                ("s4", Some(4), StepState::Doing, false),
                ("s8", Some(8), StepState::Merged, false),
            ],
        );
        let s4 = issue(kind, 4);
        {
            let mut state = world.forge.state();
            let item = state.issues.get_mut(&s4).expect("s4");
            item.open = false;
            item.closer = Some(Closer::Other(Some("alice".to_owned())));
            drop(state);
        }
        let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            synced.contains(&format!("differs s4 {s4} closed, step is doing")),
            "{synced:?}"
        );
        assert_eq!(world.run.waiting().expect("waiting").len(), 1);

        let args = |person: Option<&str>| ReopenArgs {
            run: world.run.dir.clone(),
            person: person.map(str::to_owned),
        };
        assert!(reopen(&args(None)).is_err());
        assert!(world.run.read("waiting.tsv").contains("question"));
        assert!(reopen(&args(Some("s8"))).is_err(), "a merged step's issue");

        // A refused reopen: an error, the issue still closed, the question
        // still listed; the retry posts no second comment.
        world.forge.state().denied.insert("set_status".to_owned());
        assert!(reopen(&args(Some("s4"))).is_err(), "a refused reopen");
        assert!(!world.forge.state().issues[&s4].open);
        assert_eq!(world.run.waiting().expect("waiting").len(), 1);
        world.forge.state().denied.clear();
        assert_eq!(
            lines(reopen(&args(Some("s4")))),
            [
                format!("reopened {s4} alice"),
                format!("status {s4} in-progress"),
            ]
        );
        let reopened = world.forge.state().issues[&s4].clone();
        assert!(reopened.open);
        assert_eq!(reopened.status, Some(ChildStatus::InProgress));
        assert_eq!(
            comments(&world, &s4),
            [
                "Reopened on the operator's word: step s4 of the epic is doing; it was closed by alice."
            ]
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "the question is settled"
        );
        assert_eq!(lines(reopen(&args(Some("s4")))), [format!("open {s4}")]);
    }

    #[test]
    fn reopen_carries_out_the_operators_word_on_both_forges() {
        reopened_on_the_operators_word(ForgeKind::GitHub);
        reopened_on_the_operators_word(ForgeKind::GitLab);
    }

    fn counted(kind: ForgeKind, protocol: u8) -> String {
        let world = world(kind, protocol);
        table(
            &world,
            kind,
            &[
                ("s2", Some(2), StepState::Done, false),
                ("s3", Some(3), StepState::Dropped, false),
                ("s4", Some(4), StepState::Dropped, false),
                ("s5", Some(5), StepState::Doing, false),
                ("s6", Some(6), StepState::Todo, false),
            ],
        );
        {
            let mut state = world.forge.state();
            for (number, resolution) in [
                (2, Resolution::Completed),
                (3, Resolution::NotPlanned),
                (4, Resolution::Duplicate),
                (7, Resolution::Completed),
            ] {
                let item = state.issues.get_mut(&issue(kind, number)).expect("child");
                item.open = false;
                item.resolution = Some(resolution);
            }
            state.issues.get_mut(&issue(kind, 5)).expect("s5").status =
                Some(ChildStatus::InProgress);
            for number in [8, 9] {
                state.issues.remove(&issue(kind, number));
            }
        }
        let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        synced
            .into_iter()
            .find(|line| line.starts_with("children "))
            .expect("children line")
    }

    #[test]
    fn children_count_by_their_status_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            assert_eq!(counted(kind, 2), "children 6 2 1 1 2 1");
            assert_eq!(
                counted(kind, 1),
                "children 6 4 1 1 0 0",
                "protocol 1 as today"
            );
        }
    }

    fn at_the_child_limit(kind: ForgeKind) {
        let world = world(kind, 2);
        let epic = names(kind).epic;
        for number in 10..102 {
            child(&world, kind, number);
        }
        world.forge.state().child_limit = Some(100);
        let (found, transient, planned) = (issue(kind, 200), issue(kind, 201), issue(kind, 202));
        for reference in [&found, &transient, &planned] {
            world.forge.add_issue(reference, "Filed", "Found.\n");
        }
        table(&world, kind, &[("s9", Some(202), StepState::Todo, false)]);
        world
            .run
            .save_found(&[FoundRow::new(&found, "s9", None)])
            .expect("found");

        let first = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            first.contains(&format!("differs - {found} not adopted: child limit")),
            "{first:?}"
        );
        assert!(
            first.contains(&format!("differs s9 {planned} not adopted: child limit")),
            "{first:?}"
        );
        assert!(world.run.found().expect("found")[0].child_limit);
        let marked = |world: &World, issue: &str| {
            comments(world, epic)
                .iter()
                .filter(|body| body.lines().any(|line| line == unadopted_marker(issue)))
                .count()
        };
        assert_eq!(marked(&world, &found), 1);
        assert_eq!(marked(&world, &planned), 1);
        assert!(
            comments(&world, epic).contains(&format!(
                "{}\nIn the plan and not a child: the epic is at the forge's limit of children. {planned}",
                unadopted_marker(&planned)
            )),
            "a plan issue's comment says so"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "a child-limit refusal asks nothing (#9356)"
        );

        // The next checkpoint tries no add, even with room, and posts nothing.
        world.forge.state().child_limit = None;
        let second = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        for issue in [&found, &planned] {
            assert!(
                second.contains(&format!("unadopted {issue} child limit")),
                "{second:?}"
            );
            assert_eq!(world.forge.state().issues[issue].parent, None);
            assert_eq!(marked(&world, issue), 1);
        }

        // A transient refusal keeps `adopt` at `-`, asks, and is retried.
        world
            .run
            .save_found(&[FoundRow::new(&transient, "s9", None)])
            .expect("found");
        world.forge.state().failing.insert("add_child".to_owned());
        let refused = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            refused
                .iter()
                .any(|line| line.starts_with(&format!("differs - {transient} not adopted: failed"))),
            "{refused:?}"
        );
        assert!(!world.run.found().expect("found")[0].child_limit);
        assert_eq!(world.run.waiting().expect("waiting").len(), 1);
        world.forge.state().failing.clear();
        let retried = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            retried.contains(&format!("adopted {transient}")),
            "{retried:?}"
        );
    }

    #[test]
    fn a_found_issue_at_the_child_limit_is_left_alone_on_both_forges() {
        at_the_child_limit(ForgeKind::GitHub);
        at_the_child_limit(ForgeKind::GitLab);
    }

    fn added(world: &World, name: &str, reference: &str) {
        let added = steps::add(&AddArgs {
            run: world.run.dir.clone(),
            step: name.to_owned(),
            kind: "issue".to_owned(),
            issue: Some(reference.to_owned()),
            blocked_by: None,
            merge_after: None,
            note: None,
            first: false,
        });
        assert_eq!(lines(added), [format!("added {name}")]);
    }

    /// #9356: at the child limit, a step's issue added with `add` and an
    /// issue with another parent are refused once and ask nothing, and no
    /// later checkpoint tries them again; any other refusal still asks.
    fn refused_once(kind: ForgeKind, protocol: u8) {
        let world = world(kind, protocol);
        for number in 10..102 {
            child(&world, kind, number);
        }
        world.forge.state().child_limit = Some(100);
        let (limited, parented, rejected) = (issue(kind, 300), issue(kind, 301), issue(kind, 302));
        for reference in [&limited, &parented, &rejected] {
            world.forge.add_issue(reference, "Added", "A leaf.\n");
        }
        let elsewhere = issue(kind, 400);
        world
            .forge
            .state()
            .issues
            .get_mut(&parented)
            .expect("parented")
            .parent = Some(elsewhere.clone());
        table(&world, kind, &[("s1", Some(2), StepState::Todo, false)]);
        added(&world, "s2", &limited);
        added(&world, "s3", &parented);

        let first = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            first.contains(&format!("differs s2 {limited} not adopted: child limit")),
            "{first:?}"
        );
        assert!(
            first.contains(&format!(
                "differs s3 {parented} not adopted: another parent"
            )),
            "{first:?}"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "{first:?}"
        );
        assert!(
            comments(&world, names(kind).epic).contains(&format!(
                "{}\nIn the plan and not a child: the issue already has another parent. {parented}",
                unadopted_marker(&parented)
            )),
            "the epic says so once"
        );

        // The next checkpoint tries no add, even with room, and asks nothing.
        world.forge.state().child_limit = None;
        let tried = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&tried);
        world.forge.state().before.insert(
            "add_child".to_owned(),
            CallHook(Box::new(move || flag.store(true, Ordering::SeqCst))),
        );
        let second = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(!tried.load(Ordering::SeqCst), "{second:?}");
        assert!(
            second.contains(&format!("unadopted {limited} child limit")),
            "{second:?}"
        );
        assert!(
            second.contains(&format!("unadopted {parented} another parent")),
            "{second:?}"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "{second:?}"
        );
        assert_eq!(world.forge.state().issues[&limited].parent, None);
        assert_eq!(
            world.forge.state().issues[&parented].parent,
            Some(elsewhere)
        );
        let marks = comments(&world, names(kind).epic)
            .iter()
            .filter(|body| body.starts_with("<!-- implement-epic:unadopted:"))
            .count();
        assert_eq!(marks, 2, "no second comment");

        // Any other refusal still asks, as before.
        added(&world, "s4", &rejected);
        world
            .forge
            .script_refusal("add_child", FailureKind::Rejected, "refused");
        let third = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            third.contains(&format!(
                "differs s4 {rejected} not adopted: rejected: refused"
            )),
            "{third:?}"
        );
        let questions = world.run.waiting().expect("waiting");
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert_eq!(questions[0].holds, ["s4"]);
    }

    #[test]
    fn a_plan_issue_the_forge_will_not_make_a_child_is_refused_once_under_both_protocols() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            refused_once(kind, 2);
            refused_once(kind, 1);
        }
    }

    /// An epic at its limit of 100 children, with step s1 on issue 2.
    fn at_the_limit(kind: ForgeKind, protocol: u8) -> World {
        let world = world(kind, protocol);
        for number in 10..102 {
            child(&world, kind, number);
        }
        world.forge.state().child_limit = Some(100);
        table(&world, kind, &[("s1", Some(2), StepState::Todo, false)]);
        world
    }

    /// The epic's comments marking `issue` as no child.
    fn marks(world: &World, issue: &str) -> usize {
        comments(world, &world.run.epic())
            .iter()
            .filter(|body| body.lines().any(|line| line == unadopted_marker(issue)))
            .count()
    }

    /// #9356: a refused add whose mark can't be read or posted (the epic's
    /// comments fail to read) asks nothing and fails no sync; the next sync
    /// tries the add and the mark again.
    fn unmarked(kind: ForgeKind, protocol: u8) {
        let world = at_the_limit(kind, protocol);
        let limited = issue(kind, 300);
        world.forge.add_issue(&limited, "Added", "A leaf.\n");
        added(&world, "s2", &limited);
        world.forge.state().failing.insert("comments".to_owned());
        let first = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            first.iter().any(|line| line.starts_with(&format!(
                "differs s2 {limited} not adopted: child limit; not marked: "
            ))),
            "{first:?}"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "{first:?}"
        );
        assert_eq!(marks(&world, &limited), 0);

        world.forge.state().failing.clear();
        let second = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            second.contains(&format!("differs s2 {limited} not adopted: child limit")),
            "{second:?}"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "{second:?}"
        );
        assert_eq!(marks(&world, &limited), 1);
    }

    #[test]
    fn a_refusal_whose_mark_fails_asks_nothing_and_is_tried_again() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            unmarked(kind, 2);
            unmarked(kind, 1);
        }
    }

    /// #9356: protocol 1's `found` at the child limit marks the epic once and
    /// adds no question row; the next sync tries no add.
    fn found_at_the_limit(kind: ForgeKind) {
        let world = at_the_limit(kind, 1);
        let body = world.scratch().join("finding.md");
        std::fs::write(&body, "A bug.").expect("body");
        let printed = lines(steps::found(&FoundArgs {
            run: world.run.dir.clone(),
            kind: "bug".to_owned(),
            step: "s1".to_owned(),
            // Another project: the fake numbers a new issue past the app's children.
            project: names(kind).lib.to_owned(),
            title: "Base leaks".to_owned(),
            body_file: body,
            ..FoundArgs::default()
        }));
        let filed = world.run.found().expect("found");
        assert_eq!(filed.len(), 1, "{printed:?}");
        let found = filed[0].issue.clone();
        // Protocol 1's found.tsv has no `adopt` column: the epic's mark records it.
        assert!(
            printed.contains(&format!("differs s1 {found} not adopted: child limit")),
            "{printed:?}"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "no question holds s1: {printed:?}"
        );
        assert_eq!(marks(&world, &found), 1);
        assert_eq!(world.forge.state().issues[&found].parent, None);

        let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            synced.contains(&format!("unadopted {found} child limit")),
            "{synced:?}"
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "{synced:?}"
        );
        assert_eq!(marks(&world, &found), 1);
    }

    #[test]
    fn protocol_ones_found_at_the_child_limit_holds_no_step() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            found_at_the_limit(kind);
        }
    }

    /// #9356: `split` at the child limit records the new issue on the step,
    /// marks the epic once, and succeeds, so a rerun files no duplicate.
    fn split_at_the_limit(kind: ForgeKind, protocol: u8) {
        let world = at_the_limit(kind, protocol);
        let body = world.scratch().join("part.md");
        std::fs::write(&body, "A part.").expect("body");
        let printed = lines(steps::split(&SplitArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            // Another project: the fake numbers a new issue past the app's children.
            project: names(kind).lib.to_owned(),
            title: "Part 2".to_owned(),
            body_file: body,
        }));
        let table = world.run.table().expect("table");
        let part = table
            .get("s1")
            .expect("s1")
            .issue
            .clone()
            .expect("the step names the new issue");
        assert_ne!(part, issue(kind, 2));
        assert_eq!(
            printed,
            [
                format!("split s1 {part}"),
                format!("differs s1 {part} not adopted: child limit"),
            ]
        );
        assert!(
            world.run.waiting().expect("waiting").is_empty(),
            "{printed:?}"
        );
        assert_eq!(marks(&world, &part), 1);
        assert_eq!(world.forge.state().issues[&part].parent, None);
    }

    #[test]
    fn split_at_the_child_limit_records_the_issue_and_marks_it_once() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            split_at_the_limit(kind, 2);
            split_at_the_limit(kind, 1);
        }
    }

    fn close(world: &World, reference: &str) {
        world
            .forge
            .state()
            .issues
            .get_mut(reference)
            .expect("issue")
            .open = false;
    }

    fn finished(kind: ForgeKind, protocol: u8) -> (World, Vec<String>, u8) {
        let world = world(kind, protocol);
        for number in 2..=9 {
            close(&world, &issue(kind, number));
        }
        table(&world, kind, &[("s9", Some(9), StepState::Todo, false)]);
        let outcome =
            block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
        (world, outcome.lines, outcome.code)
    }

    #[test]
    fn finish_lists_open_work_before_anything_else_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let epic = names(kind).epic;
            // An open epic with a todo step: the step, exit 1, nothing closed.
            let (world, open, code) = finished(kind, 2);
            assert_eq!((open, code), (vec!["open step s9 todo".to_owned()], 1));
            assert!(world.forge.state().issues[epic].open);

            // A closed epic with a todo step is reported, never already-closed.
            close(&world, epic);
            let outcome =
                block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
            assert_eq!(
                (outcome.lines, outcome.code),
                (vec!["open step s9 todo".to_owned()], 1)
            );

            // An open child and a waiting row are listed too.
            world
                .forge
                .state()
                .issues
                .get_mut(&issue(kind, 3))
                .expect("child")
                .open = true;
            steps::add_question(&world.run, &["s9".to_owned()], "which way?").expect("question");
            let outcome =
                block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
            assert_eq!(
                outcome.lines,
                [
                    "open step s9 todo".to_owned(),
                    format!("open child {} todo", issue(kind, 3)),
                    "open waiting question q1 s9".to_owned(),
                ]
            );

            // Nothing open: already-closed on a closed epic, closed on an open one.
            close(&world, &issue(kind, 3));
            world.run.save_waiting(&[]).expect("waiting");
            table(&world, kind, &[("s9", Some(9), StepState::Done, false)]);
            let outcome =
                block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
            assert_eq!(outcome.code, 0);
            assert_eq!(outcome.lines[0], format!("already-closed {epic}"));
            assert!(
                outcome.lines[1].starts_with("summary "),
                "{:?}",
                outcome.lines
            );
            world.forge.state().issues.get_mut(epic).expect("epic").open = true;
            let outcome =
                block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
            assert_eq!(outcome.lines[0], format!("closed {epic}"));
            assert!(!world.forge.state().issues[epic].open);

            // Protocol 1 says already-closed on a closed epic with a todo step, as today.
            let (world, _, _) = finished(kind, 1);
            close(&world, epic);
            let outcome =
                block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
            assert_eq!(outcome.lines[0], "already-closed");
            assert_eq!(outcome.code, 0);
        }
    }

    fn continuation_of_a_closed_epic(kind: ForgeKind, protocol: u8) -> (Vec<String>, bool) {
        let world = world(kind, protocol);
        let epic = names(kind).epic;
        table(&world, kind, &[("s2", Some(2), StepState::Todo, false)]);
        world
            .run
            .write(
                "continue.md",
                "#### Where the run stands\n\nGoing.\n\n#### First\n\nNext.\n\n#### Instructions\n\nNone.\n",
            )
            .expect("continuation");
        let transcripts = world.scratch().join("transcripts");
        std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        let run = |world: &World| {
            block_on(checkpoint(
                world.dyn_forge(),
                &world.run,
                Some(&transcripts),
                false,
                false,
            ))
            .expect("checkpoint")
            .lines
        };
        run(&world);
        assert!(
            blocks::read_block(&world.forge.state().issues[epic].body, "continuation").is_some()
        );
        close(&world, epic);
        let written = run(&world);
        let kept =
            blocks::read_block(&world.forge.state().issues[epic].body, "continuation").is_some();
        (written, kept)
    }

    #[test]
    fn a_checkpoint_drops_a_closed_epics_continuation_under_protocol_two() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (written, kept) = continuation_of_a_closed_epic(kind, 2);
            assert!(
                written.contains(&"continuation dropped".to_owned()),
                "{written:?}"
            );
            assert!(!kept);
            let (written, kept) = continuation_of_a_closed_epic(kind, 1);
            assert!(
                written.contains(&"continuation written".to_owned()),
                "{written:?}"
            );
            assert!(kept, "protocol 1 keeps the block without --epic-closed");
        }
    }

    #[test]
    fn done_is_an_unknown_operation_under_protocol_one() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind, 1);
            table(&world, kind, &[("s2", Some(2), StepState::Todo, false)]);
            assert_eq!(
                step(&world, "done", "s2", Some(WHY)).map(|outcome| outcome.lines),
                Err("unknown operation `done`".to_owned())
            );
        }
    }
}
