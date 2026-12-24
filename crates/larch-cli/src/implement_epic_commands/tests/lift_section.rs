//! `found`'s copy of an approvals-lift section (#9201) on both fake forges
//! under protocol 2, and none under protocol 1, on a comment, or when a
//! GitLab lift was left unrestored.
#[cfg(test)]
mod lift_section_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{FoundArgs, finding::lift_body, steps};
    use larch_core::implement_epic::{
        approvals::{GitHubBranch, GitLabBranch, ProjectRule, RuleKind},
        forge::{AccessTier, Account, ForgeKind},
        lift::{LIFT_MARKER, filed_by},
        table::{StateTable, Step, StepKind},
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

    #[test]
    fn found_copies_no_section_while_a_gitlab_lift_is_unrestored() {
        use larch_core::implement_epic::lift::{LiftState, disk, live::LiftWatch, state_path};
        let (world, lib) = world(ForgeKind::GitLab, 1);
        let dir = world.scratch().join("lift-state");
        std::fs::create_dir_all(&dir).expect("state dir");
        world.forge.state().project_ids.insert(lib.to_owned(), 42);
        let path = state_path(&dir, "forge.test", 42, "20270115T080000Z", 7);
        let state = LiftState::new("forge.test".into(), 42, 9, "a".repeat(40), 7);
        disk::write_state(&path, &state).expect("state");
        world.forge.state().lift_watch = Some(LiftWatch {
            dir,
            alive: |_| false,
        });
        let path = path.display().to_string();
        let n = names(ForgeKind::GitLab);
        let (body, note) = block_on(lift_body(&*world.forge, n.epic, "s1", lib, "Found.\n"));
        assert_eq!(body, "Found.\n");
        assert!(
            note.is_some_and(|line| line.contains("left unrestored")
                && line.contains("approvals restore")
                && !line.contains(&path)),
            "found files as given"
        );
    }

    /// The world of `world(kind, required)` run under `protocol`, with a
    /// step `s1` whose child `lib#2` carries a section by `author`.
    fn found_world(kind: ForgeKind, required: u32, protocol: u8, author: AccessTier) -> World {
        let (world, lib) = world(kind, required);
        let n = names(kind);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let child = format!("{lib}#2");
        let marker = filed_by("issue", "run-1", "1").expect("marker");
        world.forge.add_issue(
            &child,
            "Leaf",
            &format!("A leaf.\n\n{LIFT_MARKER}\n{marker}\n"),
        );
        let mut state = world.forge.state();
        let issue = state.issues.get_mut(&child).expect("child");
        issue.parent = Some(n.epic.to_owned());
        issue.author = Some(Account {
            id: "id-ann".to_owned(),
            login: "ann".to_owned(),
        });
        state
            .tiers
            .entry(lib.to_owned())
            .or_default()
            .insert("ann".to_owned(), author);
        drop(state);
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        world
            .run
            .save_table(&StateTable::new(vec![Step::new(
                "s1",
                StepKind::Issue,
                Some(&child),
            )]))
            .expect("table");
        world
    }

    fn bug(world: &World, kind: ForgeKind, protocol: u8) -> FoundArgs {
        let body = world.run.dir.join("found-body.md");
        std::fs::write(&body, "Found.\n").expect("body");
        FoundArgs {
            run: world.run.dir.clone(),
            kind: "bug".to_owned(),
            step: "s1".to_owned(),
            project: names(kind).lib.to_owned(),
            title: "A leak".to_owned(),
            body_file: body,
            against: (protocol == 2).then(|| "s1".to_owned()),
            ..FoundArgs::default()
        }
    }

    /// The body of the issue `found` filed or commented on.
    fn filed_body(world: &World, kind: ForgeKind, protocol: u8) -> (String, String) {
        let printed = lines(steps::found(&bug(world, kind, protocol)));
        // Protocol 2 prints `filed|commented <issue> <url>` first; protocol
        // 1 prints `found <kind> <issue> <name>` last.
        let (what, issue) = if protocol == 2 {
            let mut words = printed[0].split_whitespace();
            (words.next(), words.next())
        } else {
            let mut words = printed.last().expect("line").split_whitespace();
            (Some("filed"), words.nth(2))
        };
        let (what, issue) = (
            what.expect("what").to_owned(),
            issue.expect("issue").to_owned(),
        );
        let body = if what == "commented" {
            world.forge.state().issues[&issue]
                .comments
                .last()
                .expect("comment")
                .body
                .clone()
        } else {
            world.forge.state().issues[&issue].body.clone()
        };
        (what, body)
    }

    fn note(world: &World, kind: ForgeKind) -> Option<String> {
        let n = names(kind);
        block_on(lift_body(&*world.forge, n.epic, "s1", n.lib, "Found.\n")).1
    }

    #[test]
    fn found_copies_an_honoured_siblings_section() {
        for kind in KINDS {
            let world = found_world(kind, 1, 2, AccessTier::Maintain);
            let (what, body) = filed_body(&world, kind, 2);
            assert_eq!(what, "filed", "{kind:?}");
            assert!(
                body.starts_with("Found.\n\n## Merging without an approval\n"),
                "{body}"
            );
            assert!(
                body.ends_with(&format!(
                    "{LIFT_MARKER}\n<!-- larch:filed-by implement-epic {} s1 -->\n",
                    names(kind).epic
                )),
                "{body}"
            );
            assert_eq!(note(&world, kind), None);
        }
    }

    #[test]
    fn found_files_as_given_without_an_honoured_sibling_or_a_lift() {
        for kind in KINDS {
            let world = found_world(kind, 1, 2, AccessTier::Write);
            assert_eq!(filed_body(&world, kind, 2).1, "Found.\n", "{kind:?}");
            assert!(
                note(&world, kind).is_some_and(|line| line.contains("carries an honoured")),
                "{kind:?}"
            );
            let world = found_world(kind, 0, 2, AccessTier::Maintain);
            assert_eq!(filed_body(&world, kind, 2).1, "Found.\n", "{kind:?}");
            assert_eq!(note(&world, kind), None);
            let n = names(kind);
            let failed = block_on(lift_body(
                &*world.forge,
                n.epic,
                "s1",
                "nobody/missing",
                "B\n",
            ));
            assert_eq!(failed.0, "B\n");
            assert!(
                failed
                    .1
                    .is_some_and(|line| line.contains("can't read nobody/missing")),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn found_adds_no_section_to_a_comment_or_under_protocol_one() {
        for kind in KINDS {
            let world = found_world(kind, 1, 2, AccessTier::Maintain);
            world
                .forge
                .add_issue(&format!("{}#9", names(kind).lib), "A leak", "Open.\n");
            let (what, body) = filed_body(&world, kind, 2);
            assert_eq!((what.as_str(), body.as_str()), ("commented", "Found.\n"));
            // `--issue <n>` names the issue to comment on.
            let world = found_world(kind, 1, 2, AccessTier::Maintain);
            let named = format!("{}#9", names(kind).lib);
            world.forge.add_issue(&named, "A leak", "Open.\n");
            let printed = lines(steps::found(&FoundArgs {
                issue: Some(9),
                ..bug(&world, kind, 2)
            }));
            let words: Vec<&str> = printed[0].split_whitespace().take(2).collect();
            assert_eq!(words, ["commented", named.as_str()], "{kind:?}");
            let comment = world.forge.state().issues[&named]
                .comments
                .last()
                .expect("comment")
                .body
                .clone();
            assert_eq!(comment, "Found.\n", "{kind:?}");
            let world = found_world(kind, 1, 1, AccessTier::Maintain);
            let (what, body) = filed_body(&world, kind, 1);
            assert_eq!((what.as_str(), body.as_str()), ("filed", "Found.\n"));
        }
    }
}
