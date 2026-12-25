//! A GitHub repository with no CI and CI that is late (#9771): the wait, the
//! landing, `land --check` and a lift decide by the same evidence, and CI that
//! never starts asks for one owner, then for the operator.
#[cfg(test)]
mod late_ci_tests {
    use super::super::{
        FakeWorkspace, World, block_on, check,
        lifts_landing::lifts_landing_tests::{By, Lifting},
        names, reviewed_at,
    };
    use crate::implement_epic_commands::{
        gating::gated_wait,
        land_check::land_check,
        landing::{CiResult, CiStop, CiStopKind, land, record_landing},
        locks::set_test_locks,
        steps,
    };
    use larch_core::implement_epic::{
        ci::{CiVerdict, Conclusion},
        ci_absence::{Evidence, Expected},
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState, WaitingKind},
    };
    use larch_test_support::{CallHook, FakeRunForge};
    use std::sync::Arc;

    const START: i64 = 1_000_000;

    fn head() -> String {
        "a".repeat(40)
    }

    /// Step `s1` agreed on PR `7` with no check at its head, whose target
    /// requires none, and `expected` of it.
    fn world(expected: Expected) -> (World, String) {
        let n = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.lib);
        world.forge.add_issue(&format!("{}#2", n.lib), "Do it", "");
        let pr = format!("{}#7", n.lib);
        world.forge.add_change(&pr, "feature", &head());
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
        step.state = StepState::Agreed;
        step.mr = vec![pr.clone()];
        step.head = vec![head()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        reviewed_at(&world.run.step_dir("s1").expect("dir"), &head());
        without_checks(&world, &pr, expected);
        (world, pr)
    }

    fn without_checks(world: &World, pr: &str, expected: Expected) {
        let mut state = world.forge.state();
        state.checks.clear();
        let settings = state.settings.get_mut(names(ForgeKind::GitHub).lib);
        let settings = settings.expect("settings");
        (settings.requires_checks, settings.merge_without_checks) = (false, true);
        state.ci_evidence.insert(
            pr.to_owned(),
            Evidence {
                head: String::new(),
                target: String::new(),
                unread: None,
                refused: None,
                expected,
            },
        );
    }

    fn applies() -> Expected {
        Expected::Checks("the workflow ci.yml applies".to_owned())
    }

    fn unsure(quiet: bool) -> Expected {
        Expected::Unsure {
            what: "ci.yml".to_owned(),
            quiet,
        }
    }

    fn wait(world: &World, pr: &str) -> (Result<CiResult, CiStop>, Vec<String>, i64) {
        let mut notes = Vec::new();
        let result = block_on(gated_wait(
            world.dyn_forge(),
            &world.pace,
            pr,
            &head(),
            false,
            &mut notes,
        ));
        (result, notes, world.pace.now() - START)
    }

    fn landed(world: &World) -> Vec<String> {
        set_test_locks(Some(world.scratch().join("locks")));
        let lines = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
        ))
        .expect("land");
        set_test_locks(None);
        lines
    }

    fn checked(world: &World, pr: &str) -> String {
        let (prs, heads) = (vec![pr.to_owned()], vec![head()]);
        let lines = land_check(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            "s1",
            &prs,
            &heads,
        );
        block_on(lines).expect("check").remove(0)
    }

    /// The PR gets the target `release` at the read of it after `left` more.
    fn retarget(forge: &Arc<FakeRunForge>, pr: String, left: u32) {
        let next = forge.clone();
        let hook = move || {
            if left > 0 {
                retarget(&next, pr, left - 1);
            } else {
                let mut state = next.state();
                "release".clone_into(&mut state.changes.get_mut(&pr).expect("pr").base);
            }
        };
        let hook = CallHook(Box::new(hook));
        let mut state = forge.state();
        state.before.insert("read_change".to_owned(), hook);
    }

    #[test]
    fn a_workflow_that_registers_late_is_waited_for() {
        let late = |world: &World| {
            let mut looks = vec![Vec::new(); 3];
            looks.push(vec![check("build", Conclusion::Failure)]);
            let lib = names(ForgeKind::GitHub).lib;
            world.forge.script_checks(lib, &head(), looks);
        };
        let (world, pr) = self::world(applies());
        late(&world);
        let (result, _, waited) = wait(&world, &pr);
        assert_eq!(result.expect("red").verdict, CiVerdict::Red);
        assert_eq!(waited, 90);

        let (world, _) = self::world(applies());
        late(&world);
        let lines = landed(&world);
        assert!(
            lines.last().expect("end").starts_with("red "),
            "a landing waits for its result: {lines:?}"
        );
    }

    #[test]
    fn the_evidence_bounds_a_wait_with_no_check() {
        for (expected, bound, noted) in [
            (Expected::Nothing, 60, false),
            (unsure(true), 60, false),
            (unsure(false), 300, true),
        ] {
            let (world, pr) = world(expected);
            let (result, notes, waited) = wait(&world, &pr);
            assert_eq!(result.expect("none").lines, ["none - - -"]);
            assert_eq!(waited, bound);
            assert_eq!(notes.len(), usize::from(noted), "{notes:?}");
            let began = world.pace.now();
            let url = format!("https://forge.test/{pr}");
            assert_eq!(checked(&world, &pr), format!("mergeable - {url}"));
            assert_eq!(world.pace.now() - began, bound, "the check looks as long");
            assert_eq!(landed(&world).last().expect("end"), "merged s1");
        }
        let (world, pr) = world(applies());
        let (result, _, waited) = wait(&world, &pr);
        let stop = result.expect_err("never started");
        assert_eq!(stop.kind, CiStopKind::Unstarted);
        assert_eq!(stop.why, format!("CI never started {pr}"));
        assert_eq!(waited, 900);
        let line = checked(&world, &pr);
        assert!(line.starts_with("blocked pipeline missing "), "{line}");
        assert_eq!(world.pace.now() - START, 900, "at once");
    }

    #[test]
    fn a_new_target_is_looked_at_afresh() {
        let (world, pr) = world(unsure(false));
        // At 210 s into the wait.
        retarget(&world.forge, pr.clone(), 7);
        let (result, _, waited) = wait(&world, &pr);
        let shown = result.expect("none").absence.expect("evidence");
        assert_eq!(shown.target, "release");
        assert_eq!(waited, 210 + 300);
    }

    #[test]
    fn a_requirement_that_cannot_be_read_stops_the_wait_and_the_landing() {
        let (world, pr) = world(Expected::Nothing);
        let what = "what checks main requires can't be read";
        let mut state = world.forge.state();
        state.ci_evidence.get_mut(&pr).expect("evidence").unread = Some(what.to_owned());
        drop(state);
        let (result, _, _) = wait(&world, &pr);
        assert_eq!(result.expect_err("unread").why, format!("{what} {pr}"));
        let lines = landed(&world);
        assert_eq!(lines.last().expect("end"), &format!("blocked {what} {pr}"));
        let line = checked(&world, &pr);
        assert_eq!(line, format!("blocked {what} https://forge.test/{pr}"));

        // Evidence that fails is asked again, five times at most.
        for (failures, reads) in [(4, true), (5, false)] {
            let (world, pr) = self::world(Expected::Nothing);
            let mut state = world.forge.state();
            state.fail_times.insert("ci_evidence".to_owned(), failures);
            drop(state);
            let (result, notes, _) = wait(&world, &pr);
            assert_eq!(result.is_ok(), reads, "{result:?}");
            assert_eq!(notes.len(), 4, "{notes:?}");
        }
    }

    #[test]
    fn a_landing_that_never_sees_ci_asks_one_owner_then_the_operator() {
        let (world, pr) = world(applies());
        let record = |lines: &[String]| {
            let output = lines.join("\n");
            block_on(record_landing(world.dyn_forge(), &world.run, "s1", &output)).expect("record")
        };
        let agree = |head: &str| {
            let mut table = world.run.table().expect("table");
            let step = table.get_mut("s1").expect("s1");
            step.state = StepState::Agreed;
            step.head = vec![head.to_owned()];
            world.run.save_table(&table).expect("save");
        };
        let blocked = format!("blocked CI never started {pr}");
        let recorded = format!("blocked s1 CI never started {pr}");

        let lines = landed(&world);
        assert_eq!(world.pace.now() - START, 900, "one look, not five tries");
        assert_eq!(lines.last(), Some(&blocked));
        let lines = record(&lines);
        assert!(lines.contains(&recorded), "{lines:?}");
        assert_eq!(lines.last().expect("line"), "owner s1 why=other");
        let state = |world: &World| world.run.table().expect("t").get("s1").expect("s1").state;
        assert_eq!(state(&world), StepState::Review);

        // The owner changed nothing.
        agree(&head());
        let lines = landed(&world);
        assert_eq!(lines.last(), Some(&blocked));
        for _ in 0..2 {
            let again = record(&lines);
            assert_eq!(again, [recorded.clone(), "question s1 q1".to_owned()]);
        }
        let rows = world.run.waiting().expect("rows");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].kind, WaitingKind::Question);
        assert_eq!(rows[0].holds, ["s1"]);
        let next = steps::next(&world.run).expect("next").lines;
        let starts = |line: &String| line.starts_with("start ") || line.starts_with("land ");
        assert!(!next.iter().any(starts), "{next:?}");

        // Other evidence at the same head asks for an owner again.
        let other = Expected::Checks("an earlier head had the check lint".to_owned());
        without_checks(&world, &pr, other);
        agree(&head());
        let lines = record(&landed(&world));
        assert_eq!(lines.last().expect("line"), "owner s1 why=other");
        let calls = world.forge.state().calls.clone();
        assert!(!calls.iter().any(|call| call.starts_with("merge ")));
    }

    /// The landing waits for no CI once, and the check before the lift and
    /// the looks after it use what that wait saw.
    #[test]
    fn a_repository_without_ci_reaches_its_approval_lift() {
        let lifting = Lifting::of_github(StepKind::Issue, By::Answer);
        without_checks(&lifting.world, &lifting.pr, unsure(false));
        let lines = lifting.land();
        assert_eq!(lines.last().expect("end"), "merged s1", "{lines:?}");
        assert_eq!(lifting.world.pace.now() - START, 300);

        // A lift could bypass what the account can't read.
        let lifting = Lifting::of_github(StepKind::Issue, By::Answer);
        without_checks(&lifting.world, &lifting.pr, Expected::Nothing);
        let what = "the whole protection of main can't be read";
        let mut state = lifting.world.forge.state();
        let evidence = state.ci_evidence.get_mut(&lifting.pr).expect("evidence");
        evidence.refused = Some(what.to_owned());
        drop(state);
        let lines = lifting.land();
        let end = lines.last().expect("end");
        assert!(end.starts_with(&format!("blocked {what}")), "{lines:?}");
    }
}
