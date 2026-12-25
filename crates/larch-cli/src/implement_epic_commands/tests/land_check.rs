//! `land --check` (#9197, acceptance 10, 11 and 13) on both fake forges: an
//! approval that may be lifted, an open thread and a draft, nothing written,
//! and protocol 1 refusing the flag while keeping version 58's line.
#[cfg(test)]
mod land_check_tests {
    use super::super::{
        World, block_on, check, lifts_landing::lifts_landing_tests::require_check, names,
        reviewed_at,
    };
    use crate::implement_epic_commands::{
        LandArgs, Run,
        land_check::land_check,
        landing::{land, land_verb},
        locks::set_test_locks,
    };
    use larch_core::implement_epic::{
        approvals::{ClassicProtection, GitHubBranch, GitLabBranch, ProjectRule, RuleKind},
        ci::{CheckState, Conclusion, RequiredCheck, require},
        forge::{
            AccessTier, ChangeState, ForgeKind, Mergeability, Review, ReviewKind, RunForge as _,
            SquashPolicy,
        },
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::{FakeApprovalBranch, FakePipeline, run_account};
    use std::{fs, path::PathBuf};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn head() -> String {
        "a".repeat(40)
    }

    /// A protocol-2 run whose step `s1` is agreed on one green PR `7` at
    /// [`head`], reviewed there, on a `main` that owes one approval.
    fn agreed(kind: ForgeKind) -> (World, String) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_project(n.lib);
        world.forge.add_issue(&format!("{}#2", n.lib), "Do it", "");
        let pr = format!("{}{}7", n.lib, n.change);
        world.forge.add_change(&pr, "feature", &head());
        world.forge.state().contents.insert(
            format!("{}:{}:.gitlab-ci.yml", n.lib, head()),
            b"test: {}".to_vec(),
        );
        world.forge.set_head_pipeline(
            &pr,
            "90",
            FakePipeline {
                change: pr.clone(),
                project: n.lib.to_owned(),
                sha: Some(head()),
                read_sha: None,
                git_ref: "refs/merge-requests/7/head".to_owned(),
                created: None,
                seconds: None,
                notes: Vec::new(),
            },
        );
        world.forge.script_checks(
            n.lib,
            &head(),
            vec![vec![check("test", Conclusion::Success)]],
        );
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
        step.state = StepState::Agreed;
        step.mr = vec![pr.clone()];
        step.head = vec![head()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        reviewed_at(&world.run.step_dir("s1").expect("dir"), &head());
        let tier = match kind {
            ForgeKind::GitLab => AccessTier::Maintain,
            ForgeKind::GitHub => AccessTier::Admin,
        };
        let owing = match kind {
            ForgeKind::GitLab => FakeApprovalBranch::GitLab(GitLabBranch {
                branch: "main".to_owned(),
                keep: None,
                access: None,
                protected: Some(true),
                rules: Some(vec![ProjectRule {
                    name: "r".to_owned(),
                    kind: RuleKind::Regular,
                    required: 1,
                    branches: Vec::new(),
                    all_protected: false,
                    hidden_groups: false,
                }]),
                protections: Some(Vec::new()),
                codeowners: Some(false),
                approvals_before_merge: Some(0),
                merge_trains: Some(false),
            }),
            ForgeKind::GitHub => FakeApprovalBranch::GitHub(GitHubBranch {
                branch: "main".to_owned(),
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
        };
        let mut state = world.forge.state();
        state
            .tiers
            .entry(n.lib.to_owned())
            .or_default()
            .insert(run_account().login, tier);
        state
            .approval_branches
            .insert(format!("{}:main", n.lib), owing);
        drop(state);
        (world, pr)
    }

    fn set(world: &World, pr: &str, mergeable: Mergeability, draft: bool) {
        let mut state = world.forge.state();
        let change = state.changes.get_mut(pr).expect("pr");
        change.mergeable = mergeable;
        change.draft = draft;
        drop(state);
    }

    fn args(world: &World, pr: &str) -> LandArgs {
        LandArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: vec![pr.to_owned()],
            heads: vec![head()],
            check: true,
        }
    }

    /// What `--check` must leave as it was: the PRs, the state table, the
    /// step's files, and the forge's writes.
    fn snapshot(world: &World) -> (String, String, Vec<String>) {
        let state = world.forge.state();
        let changes = format!("{:?}", state.changes);
        let writes = state.calls.clone();
        drop(state);
        let table = fs::read_to_string(world.run.dir.join("state.tsv")).expect("table");
        (changes, table, writes)
    }

    fn checked(world: &World, pr: &str) -> Vec<String> {
        let locks = world.run.dir.join("locks");
        set_test_locks(Some(locks.clone()));
        let before = snapshot(world);
        let files: Vec<PathBuf> = step_files(world);
        let outcome = land_verb(&args(world, pr)).expect("check");
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        assert_eq!(snapshot(world), before, "nothing changed");
        assert_eq!(step_files(world), files, "no step file written");
        assert!(!locks.exists(), "no lock taken");
        set_test_locks(None);
        outcome.lines
    }

    fn step_files(world: &World) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(world.run.step_dir("s1").expect("dir"))
            .expect("step dir")
            .map(|entry| entry.expect("entry").path())
            .collect();
        files.sort();
        files
    }

    fn url(world: &World, pr: &str) -> String {
        block_on(world.forge.read_change(pr)).expect("pr").url
    }

    #[test]
    fn an_owed_approval_that_may_be_lifted_is_an_approval_line() {
        for kind in KINDS {
            let (world, pr) = agreed(kind);
            world.forge.state().owed.insert(pr.clone(), true);
            let mut review = Review::new(ReviewKind::Approval, "notapproved");
            if kind == ForgeKind::GitLab {
                review.approvals_left = Some(1);
            }
            set(&world, &pr, Mergeability::ReviewRequired(review), false);
            let why = match kind {
                ForgeKind::GitLab => "1 approval(s) left",
                ForgeKind::GitHub => "review required",
            };
            assert_eq!(
                checked(&world, &pr),
                [format!("approval {why} {}", url(&world, &pr))],
                "{kind:?}"
            );
            set(&world, &pr, Mergeability::Clean, false);
            assert_eq!(
                checked(&world, &pr),
                [format!("mergeable - {}", url(&world, &pr))],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_thread_is_review_required_and_a_draft_is_left_blocked() {
        for kind in KINDS {
            let (world, pr) = agreed(kind);
            world.forge.state().owed.insert(pr.clone(), true);
            let thread = Review::new(ReviewKind::Thread, "discussionsnotresolved");
            set(&world, &pr, Mergeability::ReviewRequired(thread), false);
            assert_eq!(
                checked(&world, &pr),
                [format!(
                    "review-required discussionsnotresolved {}",
                    url(&world, &pr)
                )],
                "{kind:?}"
            );
            set(&world, &pr, Mergeability::Clean, true);
            assert_eq!(
                checked(&world, &pr),
                [format!("blocked draft {}", url(&world, &pr))],
                "{kind:?}"
            );
            assert!(world.forge.state().changes[&pr].draft, "left a draft");
        }
    }

    #[test]
    fn a_stale_base_and_red_ci_are_the_landings_blocked_lines() {
        for kind in KINDS {
            let (world, pr) = agreed(kind);
            set(&world, &pr, Mergeability::Behind, false);
            world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .stale_base = true;
            assert_eq!(
                checked(&world, &pr),
                [format!("blocked stale_base {}", url(&world, &pr))],
                "{kind:?}"
            );
            let (world, pr) = agreed(kind);
            world.forge.script_checks(
                names(kind).lib,
                &head(),
                vec![vec![check("test", Conclusion::Failure)]],
            );
            assert_eq!(
                checked(&world, &pr),
                [format!("blocked pipeline failed {}", url(&world, &pr))],
                "{kind:?}"
            );
        }
    }

    /// `pr` owing an approval that may be lifted.
    fn owe_approval(world: &World, kind: ForgeKind, pr: &str) {
        world.forge.state().owed.insert(pr.to_owned(), true);
        let mut review = Review::new(ReviewKind::Approval, "notapproved");
        if kind == ForgeKind::GitLab {
            review.approvals_left = Some(1);
        }
        set(world, pr, Mergeability::ReviewRequired(review), false);
    }

    #[test]
    fn an_owed_approval_with_red_ci_is_the_pipeline_line() {
        for kind in KINDS {
            let (world, pr) = agreed(kind);
            owe_approval(&world, kind, &pr);
            world.forge.script_checks(
                names(kind).lib,
                &head(),
                vec![vec![check("test", Conclusion::Failure)]],
            );
            assert_eq!(
                checked(&world, &pr),
                [format!("blocked pipeline failed {}", url(&world, &pr))],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_required_check_nobody_gave_blocks_the_check() {
        for (observed, status) in [
            (vec![], "missing"),
            (vec![check("test", Conclusion::Success)], "running"),
        ] {
            let (world, pr) = agreed(ForgeKind::GitHub);
            owe_approval(&world, ForgeKind::GitHub, &pr);
            let rule = RequiredCheck {
                context: "ci".to_owned(),
                app: Some(7),
            };
            let mut checks = observed;
            require(&mut checks, &[rule]);
            let lib = names(ForgeKind::GitHub).lib;
            world.forge.script_checks(lib, &head(), vec![checks]);
            assert_eq!(
                checked(&world, &pr),
                [format!("blocked pipeline {status} {}", url(&world, &pr))]
            );
        }
    }

    #[test]
    fn an_owed_approval_with_a_required_check_still_to_come_is_the_pipeline_line() {
        let lib = names(ForgeKind::GitHub).lib;
        for (state, plain, line) in [
            (None, true, "blocked pipeline missing"),
            (Some(CheckState::Running), true, "blocked pipeline pending"),
            (
                Some(CheckState::Done(Conclusion::Failure)),
                true,
                "review-required required check ci failed",
            ),
            (None, false, "review-required required check ci missing"),
        ] {
            let (world, pr) = agreed(ForgeKind::GitHub);
            owe_approval(&world, ForgeKind::GitHub, &pr);
            if !plain {
                let review = Review::new(ReviewKind::Other, "changes");
                set(&world, &pr, Mergeability::ReviewRequired(review), false);
            }
            require_check(&world, &format!("{lib}:main"), "ci", None);
            let mut checks = vec![check("test", Conclusion::Success)];
            checks.extend(state.map(|state| {
                let mut ci = check("ci", Conclusion::Success);
                ci.state = state;
                ci
            }));
            world.forge.script_checks(lib, &head(), vec![checks]);
            assert_eq!(
                checked(&world, &pr),
                [format!("{line} {}", url(&world, &pr))]
            );
        }
    }

    #[test]
    fn a_gating_ci_that_cannot_be_read_is_asked_again_and_never_passes() {
        for kind in KINDS {
            for (failures, lands) in [(4, true), (5, false)] {
                let (world, pr) = agreed(kind);
                owe_approval(&world, kind, &pr);
                world
                    .forge
                    .state()
                    .fail_times
                    .insert("gating_ci".to_owned(), failures);
                let began = world.pace.now();
                let checked = block_on(land_check(
                    world.dyn_forge(),
                    &world.pace,
                    &world.run,
                    "s1",
                    std::slice::from_ref(&pr),
                    &[head()],
                ));
                assert_eq!(world.pace.now() - began, 120, "{kind:?}: four pauses");
                if lands {
                    let lines = checked.expect("read at the fifth try");
                    assert!(lines[0].starts_with("approval "), "{kind:?}: {lines:?}");
                } else {
                    let why = checked.expect_err("unreadable");
                    assert_eq!(why, "failed: gating_ci returned 502", "{kind:?}");
                }
            }
        }
    }

    #[test]
    fn an_owed_approval_on_a_kept_commit_step_the_project_would_squash_is_refused() {
        let kind = ForgeKind::GitLab;
        let (world, pr) = agreed(kind);
        owe_approval(&world, kind, &pr);
        let mut table = world.run.table().expect("table");
        table.get_mut("s1").expect("s1").note = "commits kept".to_owned();
        world.run.save_table(&table).expect("save");
        world
            .forge
            .state()
            .settings
            .get_mut(names(kind).lib)
            .expect("settings")
            .squash = SquashPolicy::Always;
        assert_eq!(
            checked(&world, &pr),
            [format!(
                "blocked {pr}: its project squashes every merge (squash_option always), so its commits can't be kept: not merged {}",
                url(&world, &pr)
            )]
        );
    }

    #[test]
    fn github_settles_its_merge_status_after_ci_as_the_landing_does() {
        let (world, pr) = agreed(ForgeKind::GitHub);
        world.forge.state().statuses.insert(
            pr.clone(),
            [(Mergeability::Pending, false), (Mergeability::Clean, false)].into(),
        );
        assert_eq!(
            checked(&world, &pr),
            [format!("mergeable - {}", url(&world, &pr))]
        );
        world
            .forge
            .state()
            .statuses
            .insert(pr.clone(), [(Mergeability::Pending, false)].into());
        set(&world, &pr, Mergeability::Pending, false);
        assert_eq!(
            checked(&world, &pr),
            [format!(
                "review-required branch protection blocks the merge {}",
                url(&world, &pr)
            )]
        );
    }

    #[test]
    fn a_merged_pr_is_a_merged_line() {
        for kind in KINDS {
            let (world, pr) = agreed(kind);
            world.forge.state().changes.get_mut(&pr).expect("pr").state = ChangeState::Merged;
            assert_eq!(
                checked(&world, &pr),
                [format!("merged - {}", url(&world, &pr))],
                "{kind:?}"
            );
        }
    }

    /// A migrated step's PRs in two projects, the first merged (#9407): the
    /// open PR is checked with its own project's settings, the one its
    /// landing locks. The merged PR's project has none on the fake forge.
    #[test]
    fn a_merged_pr_of_another_project_is_skipped() {
        for kind in KINDS {
            let (world, pr) = agreed(kind);
            let alone = checked(&world, &pr);
            let n = names(kind);
            let merged = format!("{}{}6", n.app, n.change);
            let earlier = "b".repeat(40);
            world.forge.add_change(&merged, "earlier", &earlier);
            world
                .forge
                .state()
                .changes
                .get_mut(&merged)
                .expect("pr")
                .state = ChangeState::Merged;
            let mut table = world.run.table().expect("table");
            let row = table.get_mut("s1").expect("s1");
            row.mr = vec![merged.clone(), pr.clone()];
            row.head = vec![earlier.clone(), head()];
            world.run.save_table(&table).expect("table");
            reviewed_at(
                &world.run.step_dir("s1").expect("dir"),
                &format!("{earlier},{}", head()),
            );
            let outcome = land_verb(&LandArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![merged.clone(), pr],
                heads: vec![earlier, head()],
                check: true,
            })
            .expect("check");
            assert_eq!(outcome.code, 0, "{kind:?} {:?}", outcome.lines);
            let mut expected = vec![format!("merged - {}", url(&world, &merged))];
            expected.extend(alone);
            assert_eq!(outcome.lines, expected, "{kind:?}");
        }
    }

    #[test]
    fn a_kept_requirement_is_review_required_with_its_reason() {
        let (world, pr) = agreed(ForgeKind::GitLab);
        world.forge.state().owed.insert(pr.clone(), true);
        world
            .forge
            .state()
            .tiers
            .entry(names(ForgeKind::GitLab).lib.to_owned())
            .or_default()
            .insert(run_account().login, AccessTier::Write);
        let review = Review::new(ReviewKind::Approval, "notapproved");
        set(&world, &pr, Mergeability::ReviewRequired(review), false);
        assert_eq!(
            checked(&world, &pr),
            [format!(
                "review-required below the Maintain tier (access 30) {}",
                url(&world, &pr)
            )]
        );
    }

    #[test]
    fn protocol_one_refuses_check_and_lands_as_version_58_did() {
        use super::super::v58_fixtures::v58_fixture_tests::{fixture_dir, load, start_run_v58};
        for kind in KINDS {
            let n = names(kind);
            let world = load(kind, &fixture_dir(kind, "live"));
            let started = crate::implement_epic_commands::checkpoint::start_run(&start_run_v58(
                &world.scratch().join("s2"),
                n.epic,
                2,
                &[],
            ))
            .expect("start-run");
            let run = Run {
                dir: PathBuf::from(started.lines[0].strip_prefix("run ").expect("run line")),
            };
            assert_eq!(run.protocol(), Ok(1));
            let pr = format!("{}{}13", n.lib, n.change);
            let refused = land_verb(&LandArgs {
                run: run.dir.clone(),
                step: "s3".to_owned(),
                prs: vec![pr.clone()],
                heads: vec!["c".repeat(40)],
                check: true,
            });
            assert_eq!(
                refused.map(|outcome| outcome.lines),
                Err("--check needs a protocol-2 run; this run is protocol 1".to_owned())
            );
            let review = Review::new(ReviewKind::Approval, "notapproved");
            world
                .forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("s3's PR")
                .mergeable = Mergeability::ReviewRequired(review);
            set_test_locks(Some(world.scratch().join("locks")));
            let lines = block_on(land(
                world.dyn_forge(),
                &world.pace,
                &run,
                &super::super::FakeWorkspace::default(),
                "s3",
            ))
            .expect("land");
            set_test_locks(None);
            assert_eq!(
                lines.last().map(String::as_str),
                Some(format!("review-required {pr} notapproved").as_str()),
                "{kind:?}"
            );
        }
    }
}
