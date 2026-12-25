//! Protocol 2's tables (#9142): `decided_alone`, the found table's five
//! columns, `author` waiting rows and `<step>:agreed` references, on both
//! fake forges; and protocol 1 refusing them as before.
#[cfg(test)]
mod tables_v2_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        DraftArgs, FoundArgs, Outcome, SetArgs, WaitingAddArgs, checkpoint::check_waiting, steps,
    };
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::ForgeKind,
        table::{FOUND_COLUMNS_V2, FoundRow, STATE_COLUMNS, STATE_COLUMNS_V2},
    };
    use std::fmt::Write as _;
    use std::path::Path;

    /// An epic with children `#2` to `#5` in the app project, and a run of
    /// `protocol`.
    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        for number in 2..=5 {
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
        if protocol == 2 {
            world.run.write("protocol", "2\n").expect("protocol");
        }
        world
    }

    /// Draft `s1` to `s4` on `#2` to `#5` from a table with version 58's
    /// columns; `s2` and `s3` are blocked by `s1`, `s4` by `s2,s3`.
    fn draft(world: &World, kind: ForgeKind) -> Vec<String> {
        let app = names(kind).app;
        let mut text = STATE_COLUMNS.join("\t") + "\n";
        for (step, number, blocked) in [
            ("s1", 2, "-"),
            ("s2", 3, "s1"),
            ("s3", 4, "s1"),
            ("s4", 5, "s2,s3"),
        ] {
            let _ = writeln!(
                text,
                "{step}\tissue\t{app}#{number}\t{blocked}\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-"
            );
        }
        let file = world.run.dir.join("draft.tsv");
        std::fs::write(&file, text).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            no_skill_steps: false,
        }))
    }

    fn set(world: &World, step: &str, field: &str) -> Result<Outcome, String> {
        steps::set(&SetArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
            fields: vec![field.to_owned()],
            force: false,
        })
    }

    fn author(world: &World, reference: &str, holds: &str) -> Result<Outcome, String> {
        steps::waiting_add(&WaitingAddArgs {
            run: world.run.dir.clone(),
            kind: "author".to_owned(),
            reference: reference.to_owned(),
            holds: holds.to_owned(),
            why: "its author merges".to_owned(),
            lift: None,
        })
    }

    /// A found bug against `against`: `--bug-of` under protocol 1,
    /// `--against` under protocol 2.
    fn found(
        world: &World,
        kind: ForgeKind,
        step: &str,
        against: Option<&str>,
    ) -> Result<Outcome, String> {
        let body = world.run.dir.join("found-body.md");
        std::fs::write(&body, "Found.\n").expect("body");
        let against = against.map(str::to_owned);
        let two = world.run.protocol().expect("protocol") == 2;
        steps::found(&FoundArgs {
            run: world.run.dir.clone(),
            kind: "bug".to_owned(),
            step: step.to_owned(),
            project: names(kind).app.to_owned(),
            title: "A leak".to_owned(),
            body_file: body,
            bug_of: if two { None } else { against.clone() },
            against: if two { against } else { None },
            ..FoundArgs::default()
        })
    }

    /// A drafted table, `decided_alone`, and `:agreed` references.
    fn state_rows(world: &World, kind: ForgeKind) {
        // A drafted table: `decided_alone` last, 0 in each row.
        assert_eq!(
            draft(world, kind).last().map(String::as_str),
            Some("draft 4 0")
        );
        let state = world.run.read("state.tsv");
        let mut rows = state.lines();
        assert_eq!(rows.next(), Some(STATE_COLUMNS_V2.join("\t").as_str()));
        assert!(rows.all(|row| row.ends_with("\t-\t0")), "{state}");

        // `decided_alone` takes a count, never `-` or a word.
        lines(set(world, "s4", "decided_alone=2"));
        assert!(
            world
                .run
                .read("state.tsv")
                .contains("\ts2,s3\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-\t2\n")
        );
        let before = world.run.read("state.tsv");
        for value in ["-", "x"] {
            assert_eq!(
                set(world, "s4", &format!("decided_alone={value}")).map(|outcome| outcome.lines),
                Err(format!("decided_alone `{value}` is not a count"))
            );
        }

        // References: refused changes leave the table as it was.
        for (step, field, why) in [
            (
                "s1",
                "blocked_by=s4:merged",
                "step `s1` is blocked by `s4:merged`, which is neither a step nor `<step>:agreed`",
            ),
            ("s1", "merge_after=s1:agreed", "step `s1` blocks itself"),
            (
                "s4",
                "blocked_by=s2,s2:agreed",
                "step `s4` is blocked by both `s2` and `s2:agreed`; the plain one already implies the other",
            ),
            (
                "s1",
                "blocked_by=s4:agreed",
                "its steps wait for each other in a circle: ",
            ),
        ] {
            let error = set(world, step, field)
                .map(|outcome| outcome.lines)
                .expect_err(field);
            assert!(error.starts_with(why), "{error}");
            assert_eq!(world.run.read("state.tsv"), before, "{field}");
        }
        lines(set(world, "s2", "merge_after=s3:agreed"));
        lines(set(world, "s3", "merge_after=s2"));
    }

    /// An author row: a PR in the forge's own form, holding steps, kept by
    /// `waiting-check` while its PR is open and keeping its step from landing.
    fn author_row(world: &World, kind: ForgeKind) -> String {
        let n = names(kind);
        let pr = format!("{}{}12", n.app, n.change);
        let other_form = if kind == ForgeKind::GitHub {
            format!("{}!12", n.app)
        } else {
            format!("{}#12", n.app)
        };
        // Another forge's form, and `s4`'s own issue (on GitHub an issue has
        // a PR's form), are refused.
        for reference in [other_form, format!("{}#5", n.app)] {
            let refused = author(world, &reference, "s4").map(|outcome| outcome.lines);
            assert_eq!(
                refused,
                Err("waiting-add refused: an author's ref is its PR".to_owned()),
                "{reference}"
            );
        }
        assert!(
            author(world, &pr, "-").is_err(),
            "an author row holds steps"
        );
        assert_eq!(
            author(world, &pr, "s4").map(|outcome| outcome.lines),
            Ok(vec![format!("waiting {pr} added")])
        );
        world.forge.add_change(&pr, "b", "abcdef1");
        let checked = block_on(check_waiting(world.dyn_forge(), &world.run)).expect("check");
        assert_eq!(checked, [format!("waitlist 1 {pr}")]);
        assert_eq!(
            world.run.waiting().expect("waiting").len(),
            1,
            "the row stays"
        );
        let mut table = world.run.table().expect("table");
        for step in &mut table.steps {
            step.state = larch_core::implement_epic::table::StepState::Agreed;
        }
        world.run.save_table(&table).expect("agreed");
        let next = lines(steps::next(&world.run));
        assert!(next.contains(&"land s1".to_owned()), "{next:?}");
        assert!(!next.iter().any(|line| line == "land s4"), "{next:?}");
        pr
    }

    /// A found row names steps of the table and is written with five
    /// columns; the state block writes protocol 2's headers.
    fn found_rows(world: &World, kind: ForgeKind, pr: &str) {
        // A found row names steps of the table and is written with five columns.
        assert_eq!(
            found(world, kind, "s9", Some("none")).map(|outcome| outcome.lines),
            Err("no step `s9`".to_owned())
        );
        assert_eq!(
            found(world, kind, "s2", Some("s9")).map(|outcome| outcome.lines),
            Err("`--against` names `s9`, which is no step".to_owned())
        );
        let filed = lines(found(world, kind, "s2", Some("s1")));
        assert!(filed[0].starts_with("filed\t"), "{filed:?}");
        let text = world.run.read("found.tsv");
        assert!(
            text.starts_with(&(FOUND_COLUMNS_V2.join("\t") + "\n")),
            "{text}"
        );
        let today = larch_core::implement_epic::utc_now()[..10].to_owned();
        assert!(text.ends_with(&format!("\ts2\ts1\t{today}\t-\n")), "{text}");

        // The state block writes protocol 2's headers.
        let block = blocks::render_state_for(
            &DurableState {
                table: world.run.table().expect("table"),
                waiting: world.run.waiting().expect("waiting"),
                found: world.run.found().expect("found"),
                ..DurableState::default()
            },
            2,
        );
        assert!(
            block.contains(&format!("```state.tsv\n{}\n", STATE_COLUMNS_V2.join("\t"))),
            "{block}"
        );
        assert!(
            block.contains(&format!("```found.tsv\n{}\n", FOUND_COLUMNS_V2.join("\t"))),
            "{block}"
        );
        assert!(block.contains(&format!("\nauthor\t{pr}\ts4\t")), "{block}");
    }

    fn tables_under_protocol_two(kind: ForgeKind) {
        let world = world(kind, 2);
        state_rows(&world, kind);
        let pr = author_row(&world, kind);
        found_rows(&world, kind, &pr);
    }

    /// #9784: a rule for one step whose public form would differ is refused in
    /// its note, which stays as it is, and so does the epic.
    #[test]
    fn a_note_that_needs_public_wording_is_not_set() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind, 2);
            draft(&world, kind);
            set(&world, "s1", "note=\"merge by hand\" (2026-01-02, step s1)").expect("public");
            let table = world.run.read("state.tsv");
            let epic = world.forge.state().issues[names(kind).epic].body.clone();
            for private in [
                "\"use /Users/me/tools/run.sh\" (2026-01-02, step s1)".to_owned(),
                "\"run /Users/me/run.sh now\" (2026-01-02, step s1)".to_owned(),
                "\"run /home/me/run.sh\" (2026-01-02, step s1)".to_owned(),
                format!("\"log in with ghp_{}\"", "a".repeat(24)),
            ] {
                let why = set(&world, "s1", &format!("note={private}")).expect_err("private");
                assert_eq!(why, steps::NOTE_NEEDS_PUBLIC_WORDING);
            }
            assert_eq!(world.run.read("state.tsv"), table);
            assert_eq!(world.forge.state().issues[names(kind).epic].body, epic);
        }
    }

    #[test]
    fn protocol_two_tables_on_github() {
        tables_under_protocol_two(ForgeKind::GitHub);
    }

    #[test]
    fn protocol_two_tables_on_gitlab() {
        tables_under_protocol_two(ForgeKind::GitLab);
    }

    fn protocol_one_refuses_them(kind: ForgeKind) {
        let n = names(kind);
        let world = &world(kind, 1);
        draft(world, kind);
        let state = world.run.read("state.tsv");
        assert_eq!(
            state.lines().next(),
            Some(STATE_COLUMNS.join("\t").as_str())
        );
        let pr = format!("{}{}12", n.app, n.change);
        assert_eq!(
            author(world, &pr, "s4").map(|outcome| outcome.lines),
            Err("unknown kind `author`".to_owned())
        );
        assert_eq!(
            set(world, "s4", "merge_after=s1:agreed").map(|outcome| outcome.lines),
            Err("step `s4` names `s1:agreed`, which is no step".to_owned())
        );
        assert_eq!(
            set(world, "s4", "decided_alone=2").map(|outcome| outcome.lines),
            Err("column `decided_alone` cannot be set".to_owned())
        );
        assert_eq!(world.run.read("state.tsv"), state);
        lines(found(world, kind, "s2", Some("s1")));
        assert!(
            world
                .run
                .read("found.tsv")
                .starts_with("issue\tstep\tbug_of\n")
        );
    }

    #[test]
    fn protocol_one_refuses_them_on_both_forges() {
        protocol_one_refuses_them(ForgeKind::GitHub);
        protocol_one_refuses_them(ForgeKind::GitLab);
    }

    /// The version-58 live fixture's tables, read under protocol 2.
    #[test]
    fn the_version_58_live_tables_read_under_protocol_two() {
        for forge in ["github", "gitlab"] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/implement-epic/v58")
                .join(forge)
                .join("live/epic.txt");
            let body = std::fs::read_to_string(&path).expect("fixture");
            let state = blocks::read_state(&body, 2).expect("read").expect("state");
            assert_eq!(state.protocol, 1);
            assert_eq!(state.state.table.steps.len(), 8, "{forge}");
            assert!(
                state
                    .state
                    .table
                    .steps
                    .iter()
                    .all(|step| step.decided_alone.is_none())
            );
            let one = blocks::read_state(&body, 1).expect("read").expect("state");
            let expected: Vec<FoundRow> = one
                .state
                .found
                .iter()
                .map(|row| FoundRow::new(&row.issue, &row.found_in, row.against.as_deref()))
                .collect();
            assert_eq!(state.state.found, expected, "{forge}");
            assert!(state.state.found.iter().any(|row| row.against.is_none()));
            assert!(state.state.found.iter().any(|row| row.against.is_some()));
            assert!(
                state
                    .state
                    .found
                    .iter()
                    .all(|row| row.filed.is_none() && !row.child_limit)
            );
        }
    }
}
