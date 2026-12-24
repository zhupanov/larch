//! `found` on both fake forges copies no approvals-lift section into the
//! issue it files (#9524), even beside a child of the epic whose section
//! only accounts at `Maintain` ever wrote.
#[cfg(test)]
mod lift_section_tests {
    use super::super::{World, lifts_landing::lifts_landing_tests::owe_project, lines, names};
    use crate::implement_epic_commands::{FoundArgs, steps};
    use larch_core::implement_epic::{
        forge::{Account, ForgeKind},
        table::{StateTable, Step, StepKind},
    };
    use larch_test_support::legacy_lift_section;

    #[test]
    fn found_copies_no_section_of_a_sibling() {
        for (kind, protocol) in [
            (ForgeKind::GitHub, 1),
            (ForgeKind::GitHub, 2),
            (ForgeKind::GitLab, 1),
            (ForgeKind::GitLab, 2),
        ] {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.lib);
            owe_project(&world, kind, n.lib);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let child = format!("{}#2", n.lib);
            let section = legacy_lift_section(kind, "code owners on main", 1);
            world
                .forge
                .add_issue(&child, "Leaf", &format!("A leaf.\n\n{section}\n"));
            let mut state = world.forge.state();
            let issue = state.issues.get_mut(&child).expect("child");
            issue.parent = Some(n.epic.to_owned());
            issue.author = Some(Account {
                id: "id-ann".to_owned(),
                login: "ann".to_owned(),
            });
            let before: Vec<String> = state.issues.keys().cloned().collect();
            drop(state);
            world
                .run
                .write("protocol", &format!("{protocol}\n"))
                .expect("protocol");
            let step = Step::new("s1", StepKind::Issue, Some(&child));
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            let body = world.run.dir.join("found-body.md");
            std::fs::write(&body, "Found.\n").expect("body");
            lines(steps::found(&FoundArgs {
                run: world.run.dir.clone(),
                kind: "bug".to_owned(),
                step: "s1".to_owned(),
                project: n.lib.to_owned(),
                title: "A leak".to_owned(),
                body_file: body,
                against: (protocol == 2).then(|| "s1".to_owned()),
                ..FoundArgs::default()
            }));
            let filed: Vec<String> = world
                .forge
                .state()
                .issues
                .iter()
                .filter(|(reference, _)| !before.contains(reference))
                .map(|(_, issue)| issue.body.clone())
                .collect();
            assert_eq!(filed, ["Found.\n"], "{kind:?} under protocol {protocol}");
        }
    }
}
