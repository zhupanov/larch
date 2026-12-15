//! The forge calls protocol 2's landing uses (#9148): kept commits per
//! forge, a typed GitLab rebase, and settling a stale merge status, on both
//! fake forges.
#[cfg(test)]
mod forge_rules_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::landing::settle_change;
    use larch_core::implement_epic::{
        forge::{
            Approvals, ForgeKind, MergeResult, Mergeability, RebaseResult, RebaseWait, Review,
            ReviewKind, SquashPolicy,
        },
        landing::{
            KeptSquash, Settle, kept_commit_merged, kept_commit_methods, kept_commit_project,
            kept_commit_squash, kept_commit_squash_step,
        },
        settings::MergeMethod,
    };

    fn gitlab_mr(world: &World, squash: bool) -> String {
        let project = "g/p";
        world.forge.add_project(project);
        let pr = format!("{project}!7");
        world.forge.add_change(&pr, "feature", "abcdef1");
        let mut state = world.forge.state();
        let settings = state.settings.get_mut(project).expect("project");
        settings.methods = vec![MergeMethod::Rebase];
        settings.squash = SquashPolicy::DefaultOn;
        let item = state.changes.get_mut(&pr).expect("mr");
        item.squash = Some(squash);
        item.squash_on_merge = Some(squash);
        drop(state);
        pr
    }

    #[test]
    fn gitlab_keeps_commits_by_turning_squash_off_and_keeping_its_method() {
        let world = World::new(ForgeKind::GitLab, names(ForgeKind::GitLab).epic);
        let forge = world.dyn_forge();
        let pr = gitlab_mr(&world, true);
        let settings = block_on(forge.settings("g/p")).expect("settings");
        kept_commit_project(&pr, settings.squash).expect("not always");
        let methods = kept_commit_methods(ForgeKind::GitLab, &settings.methods, &settings.methods)
            .expect("ff");
        assert_eq!(methods, [MergeMethod::Rebase], "the project's own method");
        let change = block_on(forge.read_change(&pr)).expect("mr");
        assert_eq!(
            kept_commit_squash_step(&pr, &change, false),
            KeptSquash::TurnOff
        );
        block_on(forge.set_squash(&pr, false)).expect("off");
        let change = block_on(forge.read_change(&pr)).expect("mr");
        assert_eq!(
            kept_commit_squash_step(&pr, &change, true),
            KeptSquash::Merge
        );
        let MergeResult::Merged { squash_commit, .. } = block_on(forge.merge(
            &pr,
            "abcdef1",
            methods[0],
            kept_commit_squash(ForgeKind::GitLab),
        ))
        .expect("merge") else {
            panic!("not merged");
        };
        kept_commit_merged(&pr, squash_commit.as_deref()).expect("kept");
        let calls = world.forge.state().calls.clone();
        assert_eq!(
            calls,
            [
                format!("squash {pr} false"),
                format!("merge {pr} abcdef1 rebase squash=false"),
            ]
        );

        // A project that squashes every merge is refused.
        world
            .forge
            .state()
            .settings
            .get_mut("g/p")
            .expect("p")
            .squash = SquashPolicy::Always;
        let settings = block_on(forge.settings("g/p")).expect("settings");
        assert_eq!(
            kept_commit_project(&pr, settings.squash).unwrap_err(),
            format!(
                "{pr}: its project squashes every merge (squash_option always), so its commits can't be kept: not merged"
            )
        );

        // A merge answer carrying a squash commit fails after it merged.
        let world = World::new(ForgeKind::GitLab, names(ForgeKind::GitLab).epic);
        let pr = gitlab_mr(&world, false);
        world.forge.state().merges.insert(
            pr.clone(),
            [MergeResult::Merged {
                commit: "a1".to_owned(),
                squash_commit: Some("5a".to_owned()),
            }]
            .into(),
        );
        let MergeResult::Merged { squash_commit, .. } = block_on(world.dyn_forge().merge(
            &pr,
            "abcdef1",
            MergeMethod::Rebase,
            Some(false),
        ))
        .expect("merge") else {
            panic!("not merged");
        };
        assert_eq!(
            kept_commit_merged(&pr, squash_commit.as_deref()).unwrap_err(),
            format!(
                "{pr}: GitLab merged it squashed, so its commits' SHAs aren't on its target branch"
            )
        );
    }

    #[test]
    fn github_keeps_commits_only_by_a_merge_commit_and_refuses_a_contradicting_flag() {
        let world = World::new(ForgeKind::GitHub, names(ForgeKind::GitHub).epic);
        let forge = world.dyn_forge();
        world.forge.add_project("o/r");
        world.forge.add_change("o/r#7", "feature", "abcdef1");
        let settings = block_on(forge.settings("o/r")).expect("settings");
        assert_eq!(settings.squash, SquashPolicy::DefaultOff);
        let order = [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase];
        assert_eq!(
            kept_commit_methods(ForgeKind::GitHub, &order, &settings.methods),
            Ok(vec![MergeMethod::Merge])
        );
        assert!(
            kept_commit_methods(ForgeKind::GitHub, &order, &[MergeMethod::Squash])
                .unwrap_err()
                .starts_with("blocked")
        );
        assert!(
            block_on(forge.merge("o/r#7", "abcdef1", MergeMethod::Squash, Some(false))).is_err()
        );
        assert!(block_on(forge.merge("o/r#7", "abcdef1", MergeMethod::Merge, Some(true))).is_err());
        assert!(
            world.forge.state().calls.is_empty(),
            "refused before any call"
        );
        block_on(forge.set_squash("o/r#7", false)).expect("no flag");
        assert_eq!(
            block_on(forge.rebase("o/r#7", "abcdef1", RebaseWait::PROTOCOL_2)).expect("rebase"),
            RebaseResult::Unavailable
        );
        block_on(forge.merge("o/r#7", "abcdef1", MergeMethod::Merge, None)).expect("merge");
        assert_eq!(
            world.forge.state().calls,
            ["merge o/r#7 abcdef1 merge"],
            "squash None sends what protocol 1 sends"
        );
    }

    #[test]
    fn gitlab_rebase_results_are_typed() {
        let world = World::new(ForgeKind::GitLab, names(ForgeKind::GitLab).epic);
        let forge = world.dyn_forge();
        let pr = gitlab_mr(&world, false);
        world.forge.state().rebases.insert(
            pr.clone(),
            [
                RebaseResult::Current("abcdef1".to_owned()),
                RebaseResult::Failed("Rebase failed".to_owned()),
            ]
            .into(),
        );
        let wait = RebaseWait::PROTOCOL_2;
        assert_eq!(
            block_on(forge.rebase(&pr, "abcdef1", wait)).expect("current"),
            RebaseResult::Current("abcdef1".to_owned())
        );
        assert!(world.forge.state().calls.is_empty(), "nothing sent");
        assert_eq!(
            block_on(forge.rebase(&pr, "abcdef1", wait)).expect("failed"),
            RebaseResult::Failed("Rebase failed".to_owned())
        );
        assert_eq!(
            block_on(forge.rebase(&pr, "abcdef1", wait)).expect("rebased"),
            RebaseResult::Rebased("abcdefr".to_owned())
        );
        assert_eq!(
            block_on(forge.read_change(&pr)).expect("mr").head,
            "abcdefr"
        );
    }

    #[test]
    fn a_stale_not_approved_is_rechecked_until_it_settles() {
        let owed =
            || Mergeability::ReviewRequired(Review::new(ReviewKind::Approval, "notapproved"));
        let zero = Approvals {
            left: Some(0),
            approved: Some(true),
        };
        // Mergeable after two polls, one recheck a poll.
        let world = World::new(ForgeKind::GitLab, names(ForgeKind::GitLab).epic);
        let pr = gitlab_mr(&world, false);
        world.forge.state().statuses.insert(
            pr.clone(),
            [
                (owed(), false),
                (owed(), false),
                (Mergeability::Clean, false),
            ]
            .into(),
        );
        world
            .forge
            .state()
            .approvals
            .insert(pr.clone(), [zero].into());
        let (change, settled) =
            block_on(settle_change(world.dyn_forge(), &world.pace, &pr, false)).expect("settle");
        assert_eq!(
            (change.mergeable, settled),
            (Mergeability::Clean, Settle::Settled)
        );
        assert_eq!(
            world.forge.state().calls,
            [format!("recheck {pr}"), format!("recheck {pr}")]
        );

        // Still not_approved at 300 s: an approval is owed.
        let world = World::new(ForgeKind::GitLab, names(ForgeKind::GitLab).epic);
        let pr = gitlab_mr(&world, false);
        world
            .forge
            .state()
            .statuses
            .insert(pr.clone(), [(owed(), false)].into());
        world
            .forge
            .state()
            .approvals
            .insert(pr.clone(), [zero].into());
        let (_, settled) =
            block_on(settle_change(world.dyn_forge(), &world.pace, &pr, false)).expect("settle");
        assert_eq!(
            settled,
            Settle::Approval(Review::new(ReviewKind::Approval, "notapproved"))
        );
        assert_eq!(world.forge.state().calls.len(), 30, "one recheck a poll");

        // No approvals endpoint: the status alone decides.
        let world = World::new(ForgeKind::GitLab, names(ForgeKind::GitLab).epic);
        let pr = gitlab_mr(&world, false);
        world
            .forge
            .state()
            .statuses
            .insert(pr.clone(), [(owed(), false)].into());
        let (change, settled) =
            block_on(settle_change(world.dyn_forge(), &world.pace, &pr, false)).expect("settle");
        assert_eq!((change.mergeable, settled), (owed(), Settle::Settled));
        assert_eq!(world.forge.state().calls, Vec::<String>::new());
    }
}
