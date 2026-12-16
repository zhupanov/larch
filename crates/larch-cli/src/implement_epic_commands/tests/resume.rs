//! Resuming an epic that the retired `/complete-umbrella` left partly done
//! (#9114): a legacy `[UMBRELLA]` parent with two closed `[DONE]` leaves, one
//! open `[IMPLEMENTING]` leaf, and one idle leaf blocked by it. The session
//! agent's draft plays the judgment the brief asks for ("Closed children
//! count as done"); every deterministic step runs through the verbs.
#[cfg(test)]
mod resume_tests {
    use super::super::{World, lines};
    use crate::implement_epic_commands::{
        DraftArgs, RunArgs, StartRunArgs,
        checkpoint::{start_run, sync_verb},
        steps,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        ops::ChildStatus,
        table::{STATE_COLUMNS, StepState},
    };
    use larch_core::{DONE_PREFIX, IMPLEMENTING_PREFIX};

    const EPIC: &str = "a/app#1";

    /// One direct leaf as `/complete-umbrella` left it.
    fn leaf(world: &World, number: u32, title: &str, status: ChildStatus) {
        let reference = format!("a/app#{number}");
        world.forge.add_issue(
            &reference,
            title,
            "This is a leaf of epic #1. Read the epic in full before acting.\n",
        );
        let mut state = world.forge.state();
        let issue = state.issues.get_mut(&reference).expect("leaf");
        // A closed GitHub issue reads with no status, as in production.
        issue.open = !status.is_closed();
        issue.status = issue.open.then_some(status);
        issue.parent = Some(EPIC.to_owned());
        drop(state);
    }

    fn partly_done() -> World {
        let world = World::new(ForgeKind::GitHub, EPIC);
        world.forge.add_project("a/app");
        world.forge.add_issue(
            EPIC,
            &format!("{IMPLEMENTING_PREFIX}[UMBRELLA] Ship it"),
            "Ship it in four leaves.\n\n## Exit\n- all closed\n",
        );
        leaf(
            &world,
            2,
            &format!("{DONE_PREFIX}[LEAF OF 1] Base"),
            ChildStatus::Done,
        );
        leaf(
            &world,
            3,
            &format!("{DONE_PREFIX}[LEAF OF 1] Left"),
            ChildStatus::Done,
        );
        leaf(
            &world,
            4,
            &format!("{IMPLEMENTING_PREFIX}[LEAF OF 1] Join"),
            ChildStatus::InProgress,
        );
        leaf(&world, 5, "[LEAF OF 1] Docs", ChildStatus::ToDo);
        world
    }

    /// The driver's draft: closed leaves `done`, the active leaf `doing`.
    fn draft() -> String {
        let row = |step: &str, issue: u32, blocked: &str, state: &str| {
            format!(
                "{step}\tissue\ta/app#{issue}\t{blocked}\t-\t{state}\t-\t-\t-\t0\t0\t0\t0\t0\t-"
            )
        };
        [
            STATE_COLUMNS.join("\t"),
            row("s1", 2, "-", "done"),
            row("s2", 3, "s1", "done"),
            row("s3", 4, "s1,s2", "doing"),
            row("s4", 5, "s3", "todo"),
        ]
        .join("\n")
            + "\n"
    }

    fn titles(world: &World, numbers: [u32; 2]) -> Vec<(String, bool)> {
        let state = world.forge.state();
        numbers
            .iter()
            .map(|number| {
                let issue = &state.issues[&format!("a/app#{number}")];
                (issue.title.clone(), issue.open)
            })
            .collect()
    }

    #[test]
    fn a_partly_done_complete_umbrella_epic_resumes_without_redoing_closed_leaves() {
        let world = partly_done();
        world.claude_session("0b6fd1c2");
        let closed_before = titles(&world, [2, 3]);

        let started = lines(start_run(&StartRunArgs {
            scratch: world.scratch().join("session-1"),
            epic: EPIC.to_owned(),
            session: 1,
            protocol: 1,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }));
        assert!(started.contains(&"state none".to_owned()), "{started:?}");
        let run_dir = started[0].strip_prefix("run ").expect("run line");
        assert_eq!(
            std::fs::read_to_string(std::path::Path::new(run_dir).join("protocol"))
                .expect("protocol"),
            "1\n"
        );
        let second = lines(start_run(&StartRunArgs {
            scratch: world.scratch().join("session-1b"),
            epic: EPIC.to_owned(),
            session: 1,
            protocol: 2,
            transcript: None,
            session_id: None,
            loop_dir: None,
            limit: None,
        }));
        let second_dir = second[0].strip_prefix("run ").expect("run line");
        assert_eq!(
            std::fs::read_to_string(std::path::Path::new(second_dir).join("protocol"))
                .expect("protocol"),
            "2\n"
        );

        let file = world.run.dir.join("draft.tsv");
        std::fs::write(&file, draft()).expect("draft");
        let drafted = lines(steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            no_skill_steps: false,
        }));
        assert_eq!(drafted, ["draft 4 0"]);

        // Only the leaf under way restarts; the closed leaves are not redone.
        assert_eq!(lines(steps::next(&world.run)), ["start s3 issue", "go"]);

        // The child sync leaves the closed leaves closed and untouched.
        let synced = lines(sync_verb(&RunArgs {
            run: world.run.dir.clone(),
        }));
        assert_eq!(synced, ["children 4 2 1 1 0 0"]);
        assert_eq!(titles(&world, [2, 3]), closed_before);
        assert!(
            world
                .forge
                .state()
                .calls
                .iter()
                .all(|call| !call.contains("a/app#2") && !call.contains("a/app#3")),
            "{:?}",
            world.forge.state().calls
        );

        // Once the active leaf lands, the idle leaf starts and nothing else.
        let mut table = world.run.table().expect("table");
        table.get_mut("s3").expect("s3").state = StepState::Done;
        world.run.save_table(&table).expect("save");
        assert_eq!(lines(steps::next(&world.run)), ["start s4 issue", "go"]);
    }
}
