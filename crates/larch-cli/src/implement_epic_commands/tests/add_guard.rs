//! `add`'s chore guard (#9164): under protocol 2, `add --issue` reads the
//! issue and refuses a step whose kind disagrees with the issue's chore mark,
//! or an issue it can't read, with the table unchanged; protocol 1 and
//! `add` without `--issue` read nothing. On both fake forges.
#[cfg(test)]
mod add_guard_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{AddArgs, steps};
    use larch_core::implement_epic::{
        chore::CHORE_MARKER,
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::fs;

    fn world(kind: ForgeKind, protocol: u8) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let chore = format!("A chore.\n\n{CHORE_MARKER}\n");
        world
            .forge
            .add_issue(&format!("{}#9", n.app), "Marked", &chore);
        world
            .forge
            .add_issue(&format!("{}#10", n.app), "Unmarked", "Work.\n");
        world
            .forge
            .add_issue(&format!("{}#11", n.app), "Unmarked", "Work.\n");
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let first = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.app)));
        world
            .run
            .save_table(&StateTable::new(vec![first]))
            .expect("table");
        world
    }

    fn add(
        world: &World,
        step: &str,
        kind: &str,
        issue: Option<&str>,
    ) -> Result<Vec<String>, String> {
        steps::add(&AddArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
            kind: kind.to_owned(),
            issue: issue.map(str::to_owned),
            blocked_by: None,
            merge_after: None,
            note: None,
            first: false,
        })
        .map(|outcome| lines(Ok(outcome)))
    }

    fn table(world: &World) -> String {
        fs::read_to_string(world.run.dir.join("state.tsv")).unwrap_or_default()
    }

    fn guarded(kind: ForgeKind) {
        let n = names(kind);
        let world = world(kind, 2);
        let before = table(&world);
        let marked = format!("{}#9", n.app);
        assert_eq!(
            add(&world, "s2", "issue", Some(&marked)),
            Err(format!(
                "add refused: step s2 is no chore, and its issue {marked} is marked one: add it as --kind chore"
            ))
        );
        let unmarked = format!("{}#10", n.app);
        assert_eq!(
            add(&world, "s2", "chore", Some(&unmarked)),
            Err(format!(
                "add refused: step s2 is a chore, and its issue {unmarked} is not marked one"
            ))
        );
        let missing = format!("{}#12", n.app);
        let refused = add(&world, "s2", "issue", Some(&missing)).expect_err("unreadable");
        assert!(
            refused.starts_with(&format!("add refused: can't read {missing}: ")),
            "{refused}"
        );
        let private = steps::add(&AddArgs {
            run: world.run.dir.clone(),
            step: "s2".to_owned(),
            kind: "issue".to_owned(),
            issue: None,
            blocked_by: None,
            merge_after: None,
            note: Some("\"use /Users/me/tools/run.sh\" (step s2)".to_owned()),
            first: false,
        });
        assert_eq!(
            private.expect_err("private"),
            steps::NOTE_NEEDS_PUBLIC_WORDING
        );
        assert_eq!(table(&world), before, "a refusal leaves the table");
        assert_eq!(
            add(&world, "s2", "issue", Some(&format!("{}#11", n.app))),
            Ok(vec!["added s2".to_owned()])
        );
        assert_eq!(
            add(&world, "s3", "chore", Some(&marked)),
            Ok(vec!["added s3".to_owned()])
        );
        assert_eq!(world.run.table().expect("table").steps.len(), 3);

        // Protocol 1 reads nothing and adds as today.
        let old = self::world(kind, 1);
        assert_eq!(
            add(&old, "s2", "issue", Some(&marked)),
            Ok(vec!["added s2".to_owned()])
        );
        assert_eq!(
            add(&old, "s3", "chore", Some(&missing)),
            Ok(vec!["added s3".to_owned()])
        );
    }

    #[test]
    fn add_guards_chores_on_github() {
        guarded(ForgeKind::GitHub);
    }

    #[test]
    fn add_guards_chores_on_gitlab() {
        guarded(ForgeKind::GitLab);
    }
}
