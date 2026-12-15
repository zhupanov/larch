//! `show` (#9164): the plan table and the state block exactly as the next
//! checkpoint writes them, from the run directory alone, on both fake
//! forges; `<step>:agreed` placed as `<step>`, a cycle refused, and a row's
//! What kept from the run's `epic.md` or shown as its note.
#[cfg(test)]
mod show_tests {
    use super::super::{Pace, World, block_on, lines, names};
    use crate::implement_epic_commands::{
        DraftArgs, Outcome, RunArgs,
        checkpoint::checkpoint_with,
        steps::{self, SHOW_CYCLE},
    };
    use larch_core::implement_epic::{
        blocks,
        forge::ForgeKind,
        table::{STATE_COLUMNS, StateTable, Step, StepKind},
    };
    use std::fmt::Write as _;
    use std::fs;

    fn show(world: &World) -> Result<Outcome, String> {
        steps::show(&RunArgs {
            run: world.run.dir.clone(),
        })
    }

    /// The epic's own Plan table, giving each of `s1` to `s5` its What.
    fn epic_body(kind: ForgeKind) -> String {
        let app = names(kind).app;
        let mut body = "Plan.\n\n| Step | Issue | What |\n|---|---|---|\n".to_owned();
        for (step, number, what) in [
            ("s1", 2, "Base parser"),
            ("s2", 3, "Left side"),
            ("s3", 4, "Right side"),
            ("s4", 5, "Join them"),
            ("s5", 6, "An old idea"),
        ] {
            let _ = writeln!(body, "| {step} | {app}#{number} | {what} |");
        }
        body
    }

    /// An epic with children `#2` to `#6` and a run of `protocol` whose
    /// `epic.md` is the epic as `start-run` read it.
    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world
            .forge
            .add_issue(n.epic, "[EPIC] Ship it", &epic_body(kind));
        for number in 2..=6 {
            let child = format!("{}#{number}", n.app);
            world
                .forge
                .add_issue(&child, &format!("Leaf {number}"), "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&child)
                .expect("child")
                .parent = Some(n.epic.to_owned());
        }
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        world
            .run
            .write("epic.md", &epic_body(kind))
            .expect("epic.md");
        world
            .run
            .log("-", "- 2026-01-01T00:00:00Z note: a line")
            .expect("log");
        world
    }

    /// Draft five steps in table order `s1 s4 s2 s3 s5`: a diamond `s1` to
    /// `s2`, `s3` to `s4`, and `s5` dropped.
    fn draft(world: &World, kind: ForgeKind) {
        let app = names(kind).app;
        let mut text = STATE_COLUMNS.join("\t") + "\n";
        for (step, number, blocked, state) in [
            ("s1", 2, "-", "todo"),
            ("s4", 5, "s2,s3", "todo"),
            ("s2", 3, "s1", "todo"),
            ("s3", 4, "s1", "todo"),
            ("s5", 6, "-", "dropped"),
        ] {
            let _ = writeln!(
                text,
                "{step}\tissue\t{app}#{number}\t{blocked}\t-\t{state}\t-\t-\t-\t0\t0\t0\t0\t0\t-"
            );
        }
        let file = world.run.dir.join("draft.tsv");
        fs::write(&file, text).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            no_skill_steps: false,
        }));
    }

    /// Acceptance 1: after `draft`, `show` prints the plan rows in blocker
    /// order with the dropped step left out, an empty line, and the state
    /// block, making no forge call; its output is the plan and state blocks
    /// of the body the next checkpoint writes.
    fn equals_the_checkpoint(kind: ForgeKind, protocol: u8) {
        let world = world(kind, protocol);
        draft(&world, kind);
        let watch = world.scratch().join("watched");
        world.forge.state().watch = Some(watch);
        let calls = world.forge.state().calls.clone();
        let shown = lines(show(&world));
        assert!(world.forge.state().watched.is_empty(), "no epic read");
        assert_eq!(world.forge.state().calls, calls, "no forge call");

        let app = names(kind).app;
        assert_eq!(
            shown[..7],
            [
                "| Step | Status | Issue | Blocked by | What |".to_owned(),
                "|---|---|---|---|---|".to_owned(),
                format!("| s1 | Todo | {app}#2 | - | Base parser |"),
                format!("| s2 | Todo | {app}#3 | s1 | Left side |"),
                format!("| s3 | Todo | {app}#4 | s1 | Right side |"),
                format!("| s4 | Todo | {app}#5 | s2, s3 | Join them |"),
                String::new(),
            ]
        );
        let state = shown[7..].join("\n") + "\n";
        if protocol == 2 {
            assert!(
                state.starts_with("<!-- implement-epic:writer 20260101T000000Z "),
                "{state}"
            );
        }
        assert!(state.contains("```state.tsv\n"), "{state}");

        world.forge.state().watch = None;
        let transcripts = world.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        block_on(checkpoint_with(
            world.dyn_forge(),
            &Pace::fake(0),
            &world.run,
            Some(&transcripts),
            false,
            false,
            None,
        ))
        .expect("checkpoint");
        let body = world.forge.state().issues[names(kind).epic].body.clone();
        let written = format!(
            "{}\n{}",
            blocks::read_block(&body, "plan").expect("plan"),
            blocks::read_block(&body, "state").expect("state")
        );
        assert_eq!(shown.join("\n") + "\n", written);
    }

    #[test]
    fn show_equals_the_checkpoint_on_github() {
        equals_the_checkpoint(ForgeKind::GitHub, 2);
        equals_the_checkpoint(ForgeKind::GitHub, 1);
    }

    #[test]
    fn show_equals_the_checkpoint_on_gitlab() {
        equals_the_checkpoint(ForgeKind::GitLab, 2);
        equals_the_checkpoint(ForgeKind::GitLab, 1);
    }

    fn step(name: &str, issue: &str, blocked_by: &[&str], note: &str) -> Step {
        let mut step = Step::new(name, StepKind::Issue, Some(issue));
        step.blocked_by = blocked_by.iter().map(|item| (*item).to_owned()).collect();
        step.note = note.to_owned();
        step
    }

    fn table(steps: Vec<Step>) -> StateTable {
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        table
    }

    /// The plan rows `show` prints, as `<step> <What>`.
    fn rows(world: &World) -> Vec<String> {
        lines(show(world))
            .iter()
            .skip(2)
            .take_while(|line| !line.is_empty())
            .map(|line| {
                let row = blocks::parse_plan(&format!("h\nh\n{line}\n"));
                format!("{} {}", row[0].step, row[0].what)
            })
            .collect()
    }

    /// Acceptance 2: `s3` blocked by `s2:agreed` comes after `s2`; a cyclic
    /// table written straight into the run directory exits 1 with nothing
    /// on stdout.
    fn agreed_and_cycles(kind: ForgeKind) {
        let world = world(kind, 2);
        world
            .run
            .save_table(&table(vec![
                step("s1", "acme/widgets#1", &[], "one"),
                step("s3", "acme/widgets#3", &["s2:agreed"], "three"),
                step("s2", "acme/widgets#2", &[], "two"),
            ]))
            .expect("table");
        let order: Vec<String> = rows(&world)
            .iter()
            .map(|row| row.split(' ').next().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(order, ["s1", "s2", "s3"]);

        let cyclic = table(vec![
            step("s1", "acme/widgets#1", &["s2"], "one"),
            step("s2", "acme/widgets#2", &["s1:agreed"], "two"),
        ]);
        world
            .run
            .write("state.tsv", &cyclic.render_for(2))
            .expect("cyclic");
        let outcome = show(&world).expect("show");
        assert_eq!((outcome.code, outcome.lines), (1, Vec::new()));
        assert_eq!(SHOW_CYCLE, "show: the steps wait for each other in a cycle");
    }

    #[test]
    fn show_places_agreed_blockers_and_refuses_a_cycle_on_github() {
        agreed_and_cycles(ForgeKind::GitHub);
    }

    #[test]
    fn show_places_agreed_blockers_and_refuses_a_cycle_on_gitlab() {
        agreed_and_cycles(ForgeKind::GitLab);
    }

    /// Acceptance 3: a new row shows its note marked as the checkpoint marks
    /// it; a row the epic's Plan table already has keeps its What. A run
    /// with no `epic.md` shows every row's note.
    fn what_text(kind: ForgeKind) {
        let world = world(kind, 2);
        world
            .run
            .save_table(&table(vec![
                step("s1", &format!("{}#2", names(kind).app), &[], "base"),
                step("s9", "acme/widgets#4", &[], "parser first"),
            ]))
            .expect("table");
        assert_eq!(
            rows(&world),
            ["s1 Base parser", "s9 parser first (the note: no title yet)"]
        );
        fs::remove_file(world.run.dir.join("epic.md")).expect("no epic.md");
        assert_eq!(
            rows(&world),
            [
                "s1 base (the note: no title yet)",
                "s9 parser first (the note: no title yet)"
            ]
        );
    }

    #[test]
    fn show_keeps_or_marks_what_on_github() {
        what_text(ForgeKind::GitHub);
    }

    #[test]
    fn show_keeps_or_marks_what_on_gitlab() {
        what_text(ForgeKind::GitLab);
    }
}
