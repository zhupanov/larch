//! A `--set` of a built-in name the template doesn't use (#9318): the owner
//! brief passes `--set prs=<PRs> --set heads=<heads>` for every worker, and
//! the fixer and implementer briefs have no `{{heads}}`. `brief` skips such a
//! value as it skips the built-in itself, still refuses any other unused key,
//! and fills the reviewer's and checker's `{{heads}}` as before. Protocol 1's
//! implementer is refused (#9212). On both forges, on a run pinned to
//! protocol 2.
#[cfg(test)]
mod set_builtins_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{BriefArgs, steps};
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::{fs, path::PathBuf};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const ROOT: &str = "/tmp/x/larch/58.1.0";
    const FINDINGS: &str =
        "heads: x\n## 1. blocking: a\nsrc/a.rs:3\nwrong\nFix 1a: do b\nsettled: accepted\n";

    /// Pins the run to protocol 2 and gives step `s1` every file its panel
    /// and fixer briefs need: the round reservations, round 1's findings and
    /// decisions, and a context reading past the fixer limit.
    fn two(world: &World) {
        world.run.write("protocol", "2\n").expect("protocol");
        let dir = world.run.step_dir("s1").expect("step dir");
        for (name, text) in [
            ("round-1", ""),
            ("round-2", ""),
            ("findings-1.md", FINDINGS),
            ("decisions-1.md", ""),
            (
                "log.md",
                "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
            ),
        ] {
            fs::write(dir.join(name), text).expect(name);
        }
    }

    /// A worker brief of `role` in the shape version 58's had (#9212 removed
    /// those files): the fixer's and implementer's without `{{heads}}`.
    fn template(world: &World, role: &str) -> PathBuf {
        let text = match role {
            "fixer" => {
                "{{description}}: fix {{step}} of {{issue}} on {{prs}} in {{clone}}.\n{{findings}}\n"
            }
            "implementer" => "{{description}}: implement {{issue}} on {{prs}}.\n{{context_line}}\n",
            "reviewer" => "{{description}}: review {{prs}} at {{heads}}, round {{round}}.\n",
            _ => {
                "{{description}}: check {{prs}} at {{heads}}, {{findings_file}} since {{before}}, into {{next}}.\n"
            }
        };
        let path = world.scratch().join(format!("{role}.md"));
        fs::write(&path, text).expect("template");
        path
    }

    fn brief(world: &World, role: &str, values: &[String]) -> Result<String, String> {
        let template = template(world, role);
        let findings = world.scratch().join("findings-1.md");
        fs::write(&findings, "1. a finding\n").expect("findings");
        let fixer = role == "fixer";
        let outcome = steps::brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                work: None,
                role: role.to_owned(),
                template,
                why: None,
                number: Some(1),
                context_file: None,
                findings_file: fixer.then_some(findings),
                values: values.to_vec(),
                size: None,
                reviewer: matches!(role, "reviewer" | "checker").then(|| "codex".to_owned()),
            },
            Some(ROOT),
        )?;
        let path = outcome.lines[0].strip_prefix("brief ").expect("path");
        Ok(fs::read_to_string(path).expect("brief"))
    }

    #[test]
    fn every_role_takes_the_owner_briefs_prs_and_heads() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            let step = Step::new("s1", StepKind::Issue, Some(&format!("{}#5", n.app)));
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            two(&world);
            let pr = format!("{}#11", n.app);
            let sets = vec![format!("prs={pr}"), format!("heads={HEAD}")];
            assert_eq!(
                brief(&world, "implementer", &sets),
                Err("no implementer under protocol 2: the owner writes the step's code".to_owned()),
                "{kind:?}"
            );
            let text = brief(&world, "fixer", &sets).expect("fixer");
            assert!(text.contains(&pr), "{kind:?} fixer: {text}");
            assert!(!text.contains(HEAD), "{kind:?} fixer: {text}");
            assert!(!text.contains("{{"), "{kind:?} fixer: {text}");
            let mut checker = sets.clone();
            checker.push("findings_file=findings-1.md".to_owned());
            checker.push("before=fedcba".to_owned());
            for (role, values) in [("reviewer", &sets), ("checker", &checker)] {
                let text = brief(&world, role, values).expect(role);
                assert!(
                    text.contains(&pr) && text.contains(HEAD),
                    "{kind:?} {role}: {text}"
                );
            }
            for (role, base) in [("fixer", &sets), ("reviewer", &sets), ("checker", &checker)] {
                let mut values = base.clone();
                values.push("bogus=1".to_owned());
                let refused = brief(&world, role, &values).expect_err(role);
                assert_eq!(
                    refused, "the template has no `{{bogus}}`",
                    "{kind:?} {role}"
                );
            }
        }
    }
}
