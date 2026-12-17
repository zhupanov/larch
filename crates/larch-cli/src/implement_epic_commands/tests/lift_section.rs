//! `lift-section` (#9201) on both fake forges: nothing for `none`, the
//! one-line note for `kept`, the section with each forge's sentence for
//! `lift`, and exit 1 with nothing printed when a read fails.
#[cfg(test)]
mod lift_section_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{LiftSectionArgs, approvals::lift_section};
    use larch_core::implement_epic::{
        approvals::{GitHubBranch, GitLabBranch, KEEP_FILE, ProjectRule, RuleKind},
        forge::{AccessTier, ForgeKind},
        lift::{LIFT_MARKER, forge_sentence},
    };
    use larch_test_support::{FakeApprovalBranch, run_account};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A world whose `lib` project's `main` owes `required` approvals, with
    /// the run's account at the top tier.
    fn world(kind: ForgeKind, required: u32) -> (World, &'static str) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.lib);
        let tier = match kind {
            ForgeKind::GitLab => AccessTier::Maintain,
            ForgeKind::GitHub => AccessTier::Admin,
        };
        let branch = match kind {
            ForgeKind::GitLab => FakeApprovalBranch::GitLab(GitLabBranch {
                branch: "main".to_owned(),
                keep: None,
                access: None,
                protected: Some(false),
                rules: Some(if required == 0 {
                    Vec::new()
                } else {
                    vec![ProjectRule {
                        name: "r".to_owned(),
                        kind: RuleKind::Regular,
                        required,
                        branches: Vec::new(),
                        all_protected: false,
                        hidden_groups: false,
                    }]
                }),
                protections: Some(Vec::new()),
                codeowners: Some(false),
                approvals_before_merge: Some(0),
                merge_trains: Some(false),
            }),
            ForgeKind::GitHub => FakeApprovalBranch::GitHub(GitHubBranch {
                branch: "main".to_owned(),
                keep: None,
                admin: None,
                protection: Some((required > 0).then(|| {
                    larch_core::implement_epic::approvals::ClassicProtection {
                        reviews: required,
                        ..Default::default()
                    }
                })),
                rulesets: Some(Vec::new()),
                queue: Some(false),
                methods: Vec::new(),
            }),
        };
        let mut state = world.forge.state();
        state
            .tiers
            .entry(n.lib.to_owned())
            .or_default()
            .insert(run_account().login, tier);
        state
            .approval_branches
            .insert(format!("{}:main", n.lib), branch);
        drop(state);
        (world, n.lib)
    }

    fn read(project: &str) -> Result<Vec<String>, String> {
        lift_section(&LiftSectionArgs {
            project: project.to_owned(),
        })
        .map(|outcome| {
            assert_eq!(outcome.code, 0);
            outcome.lines
        })
    }

    #[test]
    fn none_prints_nothing() {
        for kind in KINDS {
            let (_world, lib) = world(kind, 0);
            assert_eq!(read(lib), Ok(Vec::new()), "{kind:?}");
        }
    }

    #[test]
    fn lift_prints_the_section_with_the_forge_sentence() {
        for kind in KINDS {
            let (_world, lib) = world(kind, 1);
            let printed = lines(lift_section(&LiftSectionArgs {
                project: lib.to_owned(),
            }));
            assert_eq!(printed[0], "## Merging without an approval", "{kind:?}");
            assert!(
                printed[2].starts_with("This project requires an approval to merge into `main`: "),
                "{printed:?}"
            );
            assert!(
                printed.contains(&forge_sentence(kind).to_owned()),
                "{printed:?}"
            );
            assert_eq!(printed.last().map(String::as_str), Some(LIFT_MARKER));
        }
    }

    #[test]
    fn kept_prints_one_line_with_no_marker() {
        for kind in KINDS {
            let (world, lib) = world(kind, 1);
            world
                .forge
                .state()
                .contents
                .insert(format!("{lib}:main:{KEEP_FILE}"), b"no\n".to_vec());
            assert_eq!(
                read(lib),
                Ok(vec![
                    "Its PR needs a person's approval to merge: larch keeps this project's requirement (.larch-keep-approvals: no)."
                        .to_owned()
                ]),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_failed_read_exits_one_and_prints_nothing() {
        for kind in KINDS {
            let (_world, _) = world(kind, 1);
            let refused = read("nobody/missing").expect_err("refused");
            assert!(refused.contains("can't read nobody/missing"), "{refused}");
        }
    }
}
