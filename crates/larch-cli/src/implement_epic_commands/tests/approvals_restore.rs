//! Restore always (#9200): protocol 2's `start-run` and `checkpoint` put
//! back a lift a killed or failed landing left, on both fake forges, and
//! print each restore line as `approvals`, a tab, and the line; a restore
//! that can't run is `approvals failed`; protocol 1 restores nothing.
//! `land-record` notes a restored lift and prints the MRs merged in the
//! window.
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod approvals_restore_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        CheckpointArgs, StartRunArgs, Verb,
        checkpoint::{checkpoint_verb, start_run},
        landing::record_landing,
    };
    use larch_core::implement_epic::{
        forge::{ApprovalSetting, ForgeKind, RunForge as _},
        lift::{LiftState, RecordedSetting, disk, state_path},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::FakeLiftProject;
    use std::path::PathBuf;

    const PR: &str = "g/p!12";

    fn head() -> String {
        "a".repeat(40)
    }

    /// A world with an epic and one child, and the GitLab project `g/p`
    /// whose rule `Security` reads `value`.
    fn lift_world(kind: ForgeKind, value: &str) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let child = format!("{}#2", n.app);
        world.forge.add_issue(&child, "Base", "A leaf.\n");
        world
            .forge
            .state()
            .issues
            .get_mut(&child)
            .expect("child")
            .parent = Some(n.epic.to_owned());
        world.forge.add_change(PR, "feature", &head());
        let project = lift_project(value);
        let mut state = world.forge.state();
        state.lift_projects.insert("g/p".to_owned(), project);
        drop(state);
        world
    }

    /// `g/p` with its `rule Security` at `value`.
    fn lift_project(value: &str) -> FakeLiftProject {
        FakeLiftProject {
            host: "forge.test".to_owned(),
            id: 42,
            settings: vec![ApprovalSetting {
                name: "rule Security".to_owned(),
                value: value.to_owned(),
                lifted: "0".to_owned(),
                rest: "users=alice".to_owned(),
                branches: vec!["main".to_owned()],
                mr_rule: false,
                satisfied: false,
            }],
            ..FakeLiftProject::default()
        }
    }

    /// The lift state directory, as the world's `HOME` puts it.
    fn state_dir(world: &World) -> PathBuf {
        world
            .scratch()
            .join("home/.local/state/larch-implement-epic-approvals")
    }

    /// A state file a lift killed in its window left: `rule Security`
    /// lifted from 2 to 0, no outcome yet, its process gone.
    pub(in crate::implement_epic_commands::tests) fn killed_lift(world: &World) -> PathBuf {
        let mut state = world.forge.state();
        let projects = &mut state.lift_projects;
        projects
            .entry("g/p".to_owned())
            .or_insert_with(|| lift_project("0"));
        drop(state);
        let dir = state_dir(world);
        std::fs::create_dir_all(&dir).expect("state dir");
        let mut state = LiftState::new("forge.test".to_owned(), 42, 12, head(), 999_999_999);
        PR.clone_into(&mut state.change);
        state.settings.push(RecordedSetting {
            name: "rule Security".to_owned(),
            original: "2".to_owned(),
            lifted: "0".to_owned(),
            rest: "users=alice".to_owned(),
            mr_rule: false,
            outcome: None,
        });
        state.noted = true;
        state.window_opened = Some(1_800_000_000);
        let path = state_path(&dir, "forge.test", 42, "20261217T000000Z", 999_999_999);
        disk::write_state(&path, &state).expect("state");
        path
    }

    fn value(world: &World) -> String {
        world.forge.state().lift_projects["g/p"].settings[0]
            .value
            .clone()
    }

    fn start(world: &World, name: &str, protocol: u8) -> Vec<String> {
        lines(start_run(&StartRunArgs {
            scratch: world.scratch().join(name),
            epic: names(world.forge.kind()).epic.to_owned(),
            session: 2,
            protocol,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }))
    }

    /// A `checkpoint` of the world's run under `protocol`, through its verb.
    fn checkpoint(world: &World, protocol: u8) -> Vec<String> {
        lines(checkpoint_of(world, protocol, false))
    }

    /// The verb's result of a `checkpoint` of the world's run, `--late` or
    /// not.
    fn checkpoint_of(world: &World, protocol: u8, late: bool) -> Verb {
        let n = names(world.forge.kind());
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let table = StateTable::new(vec![Step::new(
            "s1",
            StepKind::Issue,
            Some(&format!("{}#2", n.app)),
        )]);
        world.run.save_table(&table).expect("table");
        let transcripts = world.scratch().join("transcripts");
        std::fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        checkpoint_verb(&CheckpointArgs {
            run: world.run.dir.clone(),
            transcripts: Some(transcripts),
            late,
            epic_closed: false,
            note: None,
        })
    }

    fn approvals(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .filter(|line| line.starts_with("approvals"))
            .cloned()
            .collect()
    }

    #[test]
    fn a_killed_lift_is_restored_at_the_next_start() {
        let world = lift_world(ForgeKind::GitLab, "0");
        world.claude_session("0b6fd1c2");
        let file = killed_lift(&world);
        let printed = start(&world, "first", 2);
        assert_eq!(
            approvals(&printed),
            [format!("approvals\trestored {}", file.display())],
            "{printed:?}"
        );
        assert_eq!(value(&world), "2");
        assert_eq!(disk::unrestored(&state_dir(&world), None), Ok(Vec::new()));
        // Restored once: the next start prints nothing.
        assert_eq!(approvals(&start(&world, "second", 2)), Vec::<String>::new());
    }

    #[test]
    fn a_restore_that_can_t_write_a_setting_is_left_at_the_checkpoint() {
        let world = lift_world(ForgeKind::GitLab, "0");
        let file = killed_lift(&world);
        world
            .forge
            .state()
            .failing
            .insert("write_approval".to_owned());
        let printed = checkpoint(&world, 2);
        assert!(printed[0].starts_with("checkpoint "), "{printed:?}");
        assert_eq!(
            approvals(&printed),
            [format!("approvals\tleft {} rule Security", file.display())],
            "{printed:?}"
        );
        assert_eq!(value(&world), "0");
    }

    #[test]
    fn a_restore_that_can_t_run_is_failed_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = lift_world(kind, "2");
            world.claude_session("0b6fd1c2");
            let dir = state_dir(&world);
            std::fs::create_dir_all(dir.parent().expect("parent")).expect("parent");
            // A state directory that can't be read: a file stands there.
            std::fs::write(&dir, "").expect("file");
            let printed = start(&world, "first", 2);
            let found = approvals(&printed);
            assert_eq!(found.len(), 1, "{printed:?}");
            assert!(
                found[0].starts_with(&format!("approvals\tfailed {}: ", dir.display())),
                "{found:?}"
            );
            let printed = checkpoint(&world, 2);
            assert_eq!(approvals(&printed).len(), 1, "{printed:?}");
        }
    }

    #[test]
    fn a_run_with_nothing_left_prints_no_approvals_line_on_both_forges() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = lift_world(kind, "2");
            world.claude_session("0b6fd1c2");
            assert_eq!(approvals(&start(&world, "first", 2)), Vec::<String>::new());
            let printed = checkpoint(&world, 2);
            assert!(printed[0].starts_with("checkpoint "), "{printed:?}");
            assert!(approvals(&printed).is_empty(), "{printed:?}");
        }
    }

    #[test]
    fn a_failing_start_or_checkpoint_still_carries_its_restore_lines() {
        // A refused checkpoint: `--late` is protocol 1's.
        let world = lift_world(ForgeKind::GitLab, "0");
        let file = killed_lift(&world);
        let why = checkpoint_of(&world, 2, true).expect_err("refused");
        assert!(
            why.starts_with("checkpoint --late is protocol 1's"),
            "{why}"
        );
        assert!(
            why.ends_with(&format!("\napprovals\trestored {}", file.display())),
            "{why}"
        );
        assert_eq!(value(&world), "2");
        // A start whose epic can't be read.
        let world = lift_world(ForgeKind::GitLab, "0");
        world.claude_session("0b6fd1c2");
        let file = killed_lift(&world);
        world
            .forge
            .state()
            .issues
            .remove(names(ForgeKind::GitLab).epic);
        let why = start_run(&StartRunArgs {
            scratch: world.scratch().join("first"),
            epic: names(ForgeKind::GitLab).epic.to_owned(),
            session: 2,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        })
        .expect_err("unreadable epic");
        assert!(
            why.ends_with(&format!("\napprovals\trestored {}", file.display())),
            "{why}"
        );
        assert_eq!(value(&world), "2");
    }

    #[test]
    fn protocol_one_restores_nothing() {
        let world = lift_world(ForgeKind::GitLab, "0");
        let file = killed_lift(&world);
        assert_eq!(approvals(&start(&world, "first", 1)), Vec::<String>::new());
        let printed = checkpoint(&world, 1);
        assert!(printed[0].starts_with("checkpoint "), "{printed:?}");
        assert!(approvals(&printed).is_empty(), "{printed:?}");
        assert_eq!(value(&world), "0");
        assert_eq!(disk::unrestored(&state_dir(&world), None), Ok(vec![file]));
    }

    /// A protocol-2 run whose step `s1` is agreed at PR 12, its note `note`.
    fn agreed_step(world: &World, note: &str) {
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_issue("g/p#7", "Do it", "");
        let mut step = Step::new("s1", StepKind::Issue, Some("g/p#7"));
        step.state = StepState::Agreed;
        step.mr = vec![PR.to_owned()];
        step.head = vec![head()];
        note.clone_into(&mut step.note);
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
    }

    #[test]
    fn recording_a_restored_landing_notes_it_and_prints_the_window() {
        let world = lift_world(ForgeKind::GitLab, "2");
        agreed_step(&world, "x");
        let output = format!(
            "approvals\tpaused\t!14\napprovals\trestored\trule r (1)\t12\napprovals\tmerged in the window\t!15\nhead {PR} {} 0a00001\nmerged s1\n",
            head()
        );
        let printed =
            block_on(record_landing(world.dyn_forge(), &world.run, "s1", &output)).expect("record");
        let table = world.run.table().expect("table");
        let step = table.get("s1").expect("s1");
        assert_eq!(step.note, "x; approvals restored rule r (1), lifted 12s");
        assert_eq!(step.state, StepState::Merged);
        assert!(
            printed.contains(&"approvals\tmerged in the window\t!15".to_owned()),
            "{printed:?}"
        );
        // A `|` in what was restored is written as `/`.
        let other = lift_world(ForgeKind::GitLab, "2");
        agreed_step(&other, "-");
        let output = format!(
            "approvals\trestored\trule a|b\t3\nhead {PR} {} 0a00001\nmerged s1\n",
            head()
        );
        block_on(record_landing(other.dyn_forge(), &other.run, "s1", &output)).expect("record");
        let table = other.run.table().expect("table");
        assert_eq!(
            table.get("s1").expect("s1").note,
            "approvals restored rule a/b, lifted 3s"
        );
    }
}
