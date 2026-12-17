//! `approvals read` (#9197) on both fake forges: what owes an approval, the
//! keep file, a stacked PR's own base, reads that fail their tries, and a
//! branch read with no PR.
#[cfg(test)]
mod approvals_read_tests {
    use super::super::{World, lines, names};
    use crate::implement_epic_commands::{ApprovalsReadArgs, approvals::approvals_read};
    use larch_core::implement_epic::{
        approvals::{
            ClassicProtection, GitHubBranch, GitLabBranch, KEEP_FILE, ProjectRule, RuleKind,
            Ruleset,
        },
        forge::{AccessTier, ApprovalTarget, ForgeKind, MergeMethod, RunForge},
    };
    use larch_test_support::{FakeApprovalBranch, run_account};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn head() -> String {
        "a".repeat(40)
    }

    /// A world with one open PR on `lib`'s `main`, an approval owed, the
    /// run's account at `tier`, and `main` owing one approval.
    fn owed_world(kind: ForgeKind, tier: AccessTier) -> (World, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.lib);
        let pr = format!("{}{}7", n.lib, n.change);
        world.forge.add_change(&pr, "one", &head());
        let mut state = world.forge.state();
        state.owed.insert(pr.clone(), true);
        state
            .tiers
            .entry(n.lib.to_owned())
            .or_default()
            .insert(run_account().login, tier);
        state
            .approval_branches
            .insert(format!("{}:main", n.lib), owing(kind, "main", &[]));
        drop(state);
        (world, pr)
    }

    /// Branch settings owing one approval: on GitLab a rule limited to
    /// `only` (every branch when empty), on GitHub one review.
    fn owing(kind: ForgeKind, branch: &str, only: &[&str]) -> FakeApprovalBranch {
        match kind {
            ForgeKind::GitLab => FakeApprovalBranch::GitLab(GitLabBranch {
                branch: branch.to_owned(),
                keep: None,
                access: None,
                protected: Some(false),
                rules: Some(vec![ProjectRule {
                    name: "r".to_owned(),
                    kind: RuleKind::Regular,
                    required: 1,
                    branches: only.iter().map(|&name| name.to_owned()).collect(),
                    all_protected: false,
                    hidden_groups: false,
                }]),
                protections: Some(Vec::new()),
                codeowners: Some(false),
                approvals_before_merge: Some(0),
                merge_trains: Some(false),
            }),
            ForgeKind::GitHub => FakeApprovalBranch::GitHub(GitHubBranch {
                branch: branch.to_owned(),
                keep: None,
                admin: None,
                protection: Some(Some(ClassicProtection {
                    reviews: 1,
                    ..ClassicProtection::default()
                })),
                rulesets: Some(Vec::new()),
                queue: Some(false),
                methods: Vec::new(),
            }),
        }
    }

    fn read(world: &World, pr: &str) -> Vec<String> {
        lines(approvals_read(&ApprovalsReadArgs {
            run: world.run.dir.clone(),
            pr: pr.to_owned(),
            head: head(),
        }))
    }

    fn lifted(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitLab => "lift rule r (1)",
            ForgeKind::GitHub => "lift protection on main: 1 approving review(s)",
        }
    }

    fn top(kind: ForgeKind) -> AccessTier {
        match kind {
            ForgeKind::GitLab => AccessTier::Maintain,
            ForgeKind::GitHub => AccessTier::Admin,
        }
    }

    #[test]
    fn an_owed_approval_lifts_and_a_keep_file_keeps() {
        for kind in KINDS {
            let (world, pr) = owed_world(kind, top(kind));
            assert_eq!(read(&world, &pr), [lifted(kind)], "{kind:?}");
            let lib = names(kind).lib;
            world.forge.state().contents.insert(
                format!("{lib}:main:{KEEP_FILE}"),
                b"# kept\nask the maintainers\n".to_vec(),
            );
            assert_eq!(
                read(&world, &pr),
                ["kept .larch-keep-approvals: ask the maintainers"],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn the_run_account_needs_the_right() {
        let (world, pr) = owed_world(ForgeKind::GitLab, AccessTier::Write);
        assert_eq!(
            read(&world, &pr),
            ["kept below the Maintain tier (access 30)"]
        );
        let (world, pr) = owed_world(ForgeKind::GitHub, AccessTier::Write);
        assert_eq!(read(&world, &pr), ["kept no bypass right: not an admin"]);
    }

    #[test]
    fn a_stacked_pr_reads_its_own_base() {
        for kind in KINDS {
            let (world, pr) = owed_world(kind, top(kind));
            let lib = names(kind).lib;
            let mut state = world.forge.state();
            state.changes.get_mut(&pr).expect("change").base = "feature".to_owned();
            state.owed.insert(pr.clone(), false);
            drop(state);
            assert_eq!(read(&world, &pr), ["none"], "{kind:?}");
            world.forge.state().owed.insert(pr.clone(), true);
            world
                .forge
                .state()
                .approval_branches
                .insert(format!("{lib}:feature"), owing(kind, "feature", &[]));
            let lifted = lifted(kind).replace("on main", "on feature");
            assert_eq!(read(&world, &pr), [lifted], "{kind:?}");
            world
                .forge
                .state()
                .approval_branches
                .insert(format!("{lib}:feature"), owing(kind, "feature", &["main"]));
            world.forge.state().owed.insert(pr.clone(), false);
            if kind == ForgeKind::GitLab {
                assert_eq!(read(&world, &pr), ["none"], "{kind:?}");
            }
        }
    }

    #[test]
    fn a_read_that_fails_every_try_keeps() {
        for kind in KINDS {
            let (world, pr) = owed_world(kind, top(kind));
            world
                .forge
                .state()
                .fail_times
                .insert("approval_policy".to_owned(), 4);
            assert_eq!(read(&world, &pr), [lifted(kind)], "{kind:?}");
            world
                .forge
                .state()
                .fail_times
                .insert("approval_policy".to_owned(), 5);
            let which = match kind {
                ForgeKind::GitLab => "kept unreadable: approval rules",
                ForgeKind::GitHub => "kept unreadable: branch protection",
            };
            assert_eq!(read(&world, &pr), [which], "{kind:?}");
            world
                .forge
                .state()
                .failing
                .insert("approval_owed".to_owned());
            world.forge.state().fail_times.clear();
            assert_eq!(
                read(&world, &pr),
                ["kept unreadable: approvals"],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_branch_alone_lifts_or_keeps() {
        for kind in KINDS {
            let (world, _) = owed_world(kind, top(kind));
            let lib = names(kind).lib;
            let runtime = larch_adapters::runtime::LarchRuntime::new().expect("runtime");
            let target = ApprovalTarget::Branch {
                project: lib,
                branch: "main",
                methods: &[],
            };
            let read = runtime
                .block_on(world.forge.approval_requirement(target))
                .expect("read");
            assert_eq!(read.to_string(), lifted(kind), "{kind:?}");
            world
                .forge
                .state()
                .contents
                .insert(format!("{lib}:main:{KEEP_FILE}"), b"no\n".to_vec());
            let read = runtime
                .block_on(world.forge.approval_requirement(target))
                .expect("read");
            assert_eq!(read.to_string(), "kept .larch-keep-approvals: no");
        }
    }

    #[test]
    fn a_github_read_is_given_the_landing_s_merge_methods() {
        let kind = ForgeKind::GitHub;
        let (world, pr) = owed_world(kind, AccessTier::Admin);
        let lib = names(kind).lib;
        let mut branch = owing(kind, "main", &[]);
        if let FakeApprovalBranch::GitHub(branch) = &mut branch {
            branch.rulesets = Some(vec![Ruleset {
                name: "squash-only".to_owned(),
                can_bypass: true,
                merge_methods: Some(vec![MergeMethod::Squash]),
                ..Ruleset::default()
            }]);
        }
        world
            .forge
            .state()
            .approval_branches
            .insert(format!("{lib}:main"), branch);
        // The repository allows every method, and a PR of no step may keep
        // its commits, so the admin merge could use a merge commit, which
        // the ruleset forbids.
        assert_eq!(
            read(&world, &pr),
            ["kept ruleset squash-only: allowed_merge_methods"]
        );
        world
            .forge
            .state()
            .settings
            .get_mut(lib)
            .expect("settings")
            .methods = vec![MergeMethod::Squash];
        assert_eq!(read(&world, &pr), [lifted(kind)], "squash alone is tried");
        world.forge.state().settings.remove(lib);
        assert_eq!(read(&world, &pr), ["kept unreadable: merge methods"]);
    }

    #[test]
    fn malformed_arguments_are_refused() {
        let (world, pr) = owed_world(ForgeKind::GitHub, AccessTier::Admin);
        let short = approvals_read(&ApprovalsReadArgs {
            run: world.run.dir.clone(),
            pr,
            head: "abc".to_owned(),
        });
        assert!(short.is_err());
        let no_pr = approvals_read(&ApprovalsReadArgs {
            run: world.run.dir.clone(),
            pr: "nothing".to_owned(),
            head: head(),
        });
        assert!(no_pr.is_err());
    }
}
