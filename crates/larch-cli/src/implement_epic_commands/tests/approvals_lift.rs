//! GitHub's lift (#9199) on the fake GitHub forge: an admin merge at the
//! agreed head with its two notes, the refusals before it (a merge queue, no
//! bypass right, a ruleset that allows none, an authorization withdrawn, a
//! refused note, a failed read, the cap), the answers after it (a moved head, a bypass
//! GitHub refused), `land-record`'s note line, and protocol 1 sending none.
#[cfg(test)]
mod approvals_lift_tests {
    use super::super::{World, block_on, names};
    use crate::implement_epic_commands::{
        Run,
        landing::{land, record_landing},
        locks::set_test_locks,
    };
    use larch_core::implement_epic::{
        approvals::{ClassicProtection, GitHubBranch, Ruleset},
        forge::{
            AccessTier, Authorization, FailureKind, ForgeKind, LiftKind, LiftMerge, LiftReport,
            LiftRequest, MergeMethod, MergeResult, Mergeability, Review, ReviewKind, RunForge as _,
            StillAuthorized,
        },
        lift::{LiftSettings, lifts_used},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::{CallHook, FakeApprovalBranch, run_account};
    use std::path::PathBuf;

    const PROJECT: &str = "acme/widgets";
    const PR: &str = "acme/widgets#12";
    const OTHER: &str = "acme/widgets#13";
    const PROJECT_ID: u64 = 4242;
    const BYPASSED: &str =
        "bypassed\tprotection on main: 1 approving review(s)\thttps://forge.test/acme/widgets#12";

    fn head() -> String {
        "a".repeat(40)
    }

    /// The fake GitHub forge with PR 12 on `main` owing one approval, the
    /// run's account an admin, `enforce_admins` off, and PR 13 to the same
    /// branch beside it.
    fn owed_world() -> World {
        let world = World::new(ForgeKind::GitHub, names(ForgeKind::GitHub).epic);
        world.forge.add_project(PROJECT);
        world.forge.add_change(PR, "feature", &head());
        world.forge.add_change(OTHER, "other", &"b".repeat(40));
        let mut state = world.forge.state();
        state.owed.insert(PR.to_owned(), true);
        state.project_ids.insert(PROJECT.to_owned(), PROJECT_ID);
        state
            .tiers
            .entry(PROJECT.to_owned())
            .or_default()
            .insert(run_account().login, AccessTier::Admin);
        state.approval_branches.insert(
            format!("{PROJECT}:main"),
            FakeApprovalBranch::GitHub(GitHubBranch {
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
        );
        drop(state);
        world
    }

    fn branch(world: &World, change: impl FnOnce(&mut GitHubBranch)) {
        let mut state = world.forge.state();
        if let Some(FakeApprovalBranch::GitHub(branch)) =
            state.approval_branches.get_mut(&format!("{PROJECT}:main"))
        {
            change(branch);
        }
    }

    fn settings(world: &World) -> LiftSettings {
        LiftSettings {
            state_dir: world.scratch().join("approvals"),
            lifts: 3,
            lift_seconds: 30,
        }
    }

    fn answer() -> Authorization {
        Authorization {
            kind: LiftKind::Answer,
            reference: "q3".to_owned(),
            words: "lift".to_owned(),
        }
    }

    /// Lift PR 12 at [`head`] under `authorization`, still authorized
    /// unless `withdrawn` says why not.
    fn lift_with(
        world: &World,
        authorization: &Authorization,
        withdrawn: Option<&'static str>,
    ) -> LiftReport {
        lift_asking(world, authorization, &|| {
            withdrawn.map_or(Ok(()), |why| Err(why.to_owned()))
        })
    }

    /// Lift PR 12 at [`head`], squashed or else by a merge commit.
    fn lift_asking(
        world: &World,
        authorization: &Authorization,
        still: &(dyn Fn() -> Result<(), String> + Sync),
    ) -> LiftReport {
        let still: &StillAuthorized<'_> = &|| Box::pin(std::future::ready(still()));
        let merge = LiftMerge {
            methods: vec![MergeMethod::Squash, MergeMethod::Merge],
            squash: None,
        };
        let settings = settings(world);
        let head = head();
        block_on(world.forge.merge_lifting_approval(LiftRequest {
            change: PR,
            head: &head,
            authorization,
            still_authorized: still,
            merge: &merge,
            settings: &settings,
        }))
        .expect("lift")
    }

    fn lift(world: &World) -> LiftReport {
        lift_with(world, &answer(), None)
    }

    fn calls(world: &World) -> Vec<String> {
        world.forge.state().calls.clone()
    }

    fn comments(world: &World) -> Vec<String> {
        world.forge.state().changes[PR]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    fn used(world: &World) -> u32 {
        let count = settings(world)
            .state_dir
            .join(format!("forge.test_{PROJECT_ID}_12.lifts"));
        lifts_used(&count).expect("count")
    }

    /// Nothing was lifted: the report's one line, no note, no merge, and no
    /// lift counted.
    fn lifted_none(world: &World, report: &LiftReport, why: &str) {
        assert_eq!(report.lines, [format!("lifted none\t{why}")]);
        assert!(
            matches!(&report.result, MergeResult::ReviewRequired(review) if review.why == why),
            "{report:?}"
        );
        assert_eq!(calls(world), [format!("lift {PR}")], "no note, no merge");
        assert_eq!(used(world), 0);
    }

    #[test]
    fn an_owed_approval_merges_by_one_admin_merge_between_two_notes() {
        let world = owed_world();
        let other = format!("{:?}", world.forge.state().changes[OTHER]);
        let report = lift(&world);
        assert_eq!(report.lines, [BYPASSED]);
        assert!(
            matches!(report.result, MergeResult::Merged { .. }),
            "{report:?}"
        );
        assert!(!report.left_lifted);
        // One note, the merge at the agreed head, the second note: no
        // repository setting changed, and the other PR untouched.
        assert_eq!(
            calls(&world),
            [
                format!("lift {PR}"),
                format!("comment {PR}"),
                format!("merge {PR} {} squash", head()),
                format!("comment {PR}"),
            ]
        );
        assert_eq!(format!("{:?}", world.forge.state().changes[OTHER]), other);
        let notes = comments(&world);
        assert!(
            notes[0].starts_with(&format!(
                "<!-- larch:approval-lift answer q3 {PR} {} -->\nlarch merges this PR without its approval, at `{}`, authorized by the operator's answer \"lift\" to q3.\n",
                head(),
                head()
            )),
            "{}",
            notes[0]
        );
        assert!(notes[0].contains("protection on main: 1 approving review(s)"));
        assert!(notes[1].contains("merged it as"), "{}", notes[1]);
        assert_eq!(used(&world), 1);
        assert!(
            !settings(&world)
                .state_dir
                .join(format!("forge.test_{PROJECT_ID}.lock"))
                .exists(),
            "the lock is released"
        );
    }

    #[test]
    fn a_merge_queue_or_no_bypass_right_sends_no_merge() {
        let world = owed_world();
        branch(&world, |branch| branch.queue = Some(true));
        lifted_none(&world, &lift(&world), "merge queue required");

        let world = owed_world();
        world
            .forge
            .state()
            .tiers
            .get_mut(PROJECT)
            .expect("tiers")
            .insert(run_account().login, AccessTier::Write);
        let report = lift(&world);
        assert!(
            report.lines[0].starts_with("lifted none\tno bypass right: "),
            "{report:?}"
        );
        assert_eq!(calls(&world), [format!("lift {PR}")]);

        let world = owed_world();
        branch(&world, |branch| {
            if let Some(Some(protection)) = branch.protection.as_mut() {
                protection.enforce_admins = true;
            }
        });
        lifted_none(&world, &lift(&world), "no bypass right: admins enforced");

        let world = owed_world();
        branch(&world, |branch| {
            branch.rulesets = Some(vec![Ruleset {
                name: "guard".to_owned(),
                pull_request: true,
                reviews: 1,
                can_bypass: false,
                ..Ruleset::default()
            }]);
        });
        let report = lift(&world);
        assert!(report.lines[0].starts_with("lifted none\t"), "{report:?}");
        assert_eq!(calls(&world), [format!("lift {PR}")], "no merge call");
    }

    #[test]
    fn a_head_moved_before_the_call_merges_nothing() {
        let world = owed_world();
        let forge = std::sync::Arc::clone(&world.forge);
        world.forge.state().before.insert(
            "merge".to_owned(),
            CallHook(Box::new(move || {
                forge.state().changes.get_mut(PR).expect("pr").head = "c".repeat(40);
            })),
        );
        let report = lift(&world);
        assert_eq!(report.result, MergeResult::HeadMoved);
        assert_eq!(
            report.lines,
            ["lifted none\tthe head moved before the merge"]
        );
        assert!(world.forge.state().changes[PR].merge_commit.is_none());
        assert_eq!(used(&world), 1, "the merge sent is counted");
        assert!(comments(&world)[1].contains("did not merge it"));
    }

    #[test]
    fn a_withdrawn_authorization_or_a_refused_note_lifts_nothing() {
        let world = owed_world();
        let report = lift_with(&world, &answer(), Some("a hold on q4"));
        lifted_none(&world, &report, "no longer authorized: a hold on q4");
        assert_eq!(comments(&world), Vec::<String>::new());

        let world = owed_world();
        world
            .forge
            .script_refusal("post_comment", FailureKind::Denied, "locked");
        let report = lift(&world);
        assert_eq!(report.lines.len(), 1);
        assert!(
            report.lines[0].starts_with("lifted none\tnote refused: "),
            "{report:?}"
        );
        assert_eq!(calls(&world), [format!("lift {PR}")]);
        assert_eq!(used(&world), 0);
    }

    #[test]
    fn a_read_that_fails_before_the_merge_lifts_nothing() {
        let world = owed_world();
        world
            .forge
            .script_refusal("read_change", FailureKind::Other, "502");
        lifted_none(&world, &lift(&world), "a read failed: failed: 502");
    }

    /// A target that advances while the requirement is read, whichever of the
    /// two reads says so first, goes back to the landing.
    #[test]
    fn a_target_that_advances_during_the_requirement_read_lifts_nothing() {
        for (operation, says) in [
            ("approval_requirement", true),
            ("approval_requirement", false),
            ("approval_owed", false),
        ] {
            let world = owed_world();
            let forge = std::sync::Arc::clone(&world.forge);
            world.forge.state().before.insert(
                operation.to_owned(),
                CallHook(Box::new(move || {
                    let mut state = forge.state();
                    let item = state.changes.get_mut(PR).expect("pr");
                    item.behind = true;
                    if says {
                        item.mergeable = Mergeability::Behind;
                    }
                    drop(state);
                })),
            );
            let report = lift(&world);
            lifted_none(&world, &report, "the target advanced past the head's base");
            assert!(report.again, "{operation} {says}: {report:?}");
        }
    }

    /// The first method's answer takes time: before the next one the PR and
    /// the authorization are asked again.
    #[test]
    fn a_further_method_is_sent_only_on_reads_of_its_own() {
        use std::sync::atomic::{AtomicU32, Ordering};
        for (what, why, again) in [
            ("nothing", None, false),
            (
                "base",
                Some("the target advanced past the head's base"),
                true,
            ),
            ("reviews", Some("what owes the approval changed"), true),
            ("hold", Some("no longer authorized: a hold on q4"), false),
            // The rule leaves only the further method out.
            (
                "rule",
                Some("protection on main: required_linear_history"),
                false,
            ),
        ] {
            let world = owed_world();
            let forge = std::sync::Arc::clone(&world.forge);
            let mut state = world.forge.state();
            state.settings.get_mut(PROJECT).expect("settings").methods = vec![MergeMethod::Merge];
            state.before.insert(
                "merge".to_owned(),
                CallHook(Box::new(move || {
                    let mut state = forge.state();
                    state.changes.get_mut(PR).expect("pr").behind = what == "base";
                    let branch = state.approval_branches.get_mut(&format!("{PROJECT}:main"));
                    if let Some(FakeApprovalBranch::GitHub(branch)) = branch
                        && let Some(Some(protection)) = branch.protection.as_mut()
                        && what == "reviews"
                    {
                        protection.reviews = 2;
                    }
                    drop(state);
                })),
            );
            drop(state);
            if what == "rule" {
                branch(&world, |branch| {
                    if let Some(Some(protection)) = branch.protection.as_mut() {
                        protection.gates = vec!["required_linear_history".to_owned()];
                    }
                });
            }
            let asked = AtomicU32::new(0);
            let report = lift_asking(&world, &answer(), &|| {
                let held = asked.fetch_add(1, Ordering::SeqCst) > 0 && what == "hold";
                if held {
                    Err("a hold on q4".to_owned())
                } else {
                    Ok(())
                }
            });
            let Some(why) = why else {
                assert!(
                    matches!(report.result, MergeResult::Merged { .. }),
                    "{report:?}"
                );
                assert_eq!(asked.load(Ordering::SeqCst), 2);
                assert_eq!(used(&world), 2);
                continue;
            };
            assert_eq!(report.lines, [format!("lifted none\t{why}")]);
            assert_eq!(report.again, again, "{what}");
            assert!(world.forge.state().changes[PR].merge_commit.is_none());
            assert_eq!(used(&world), 1, "{what}: only the first was sent");
            assert!(comments(&world)[1].contains("did not merge it"));
        }
    }

    fn refuse_bypass(world: &World) {
        world.forge.state().merges.insert(
            PR.to_owned(),
            [MergeResult::ReviewRequired(Review::new(
                ReviewKind::Approval,
                "At least 1 approving review is required",
            ))]
            .into(),
        );
    }

    #[test]
    fn a_bypass_github_refuses_counts_and_the_fourth_lift_is_capped() {
        let world = owed_world();
        for lifted in 1..=3 {
            refuse_bypass(&world);
            let report = lift(&world);
            assert_eq!(
                report.lines,
                ["lifted none\tGitHub refused the bypass: At least 1 approving review is required"]
            );
            assert!(
                matches!(&report.result, MergeResult::ReviewRequired(review)
                    if review.why == "At least 1 approving review is required"),
                "{report:?}"
            );
            assert_eq!(used(&world), lifted);
        }
        // A new run reads the same count from the state directory.
        world.forge.state().calls.clear();
        let report = lift(&world);
        capped(&world, &report);
    }

    fn capped(world: &World, report: &LiftReport) {
        assert_eq!(
            report.lines,
            ["lifted none\tthe lifts-per-PR cap (3) is used"]
        );
        assert_eq!(calls(world), [format!("lift {PR}")]);
        assert_eq!(used(world), 3);
    }

    #[test]
    fn a_note_never_carries_a_grant_s_words() {
        let world = owed_world();
        let grant = Authorization {
            kind: LiftKind::Grant,
            reference: "g1".to_owned(),
            words: "lift every PR of acme/secret-plans".to_owned(),
        };
        lift_with(&world, &grant, None);
        for note in comments(&world) {
            assert!(!note.contains("secret-plans"), "{note}");
        }
    }

    /// A protocol-2 run whose step `s1` is agreed at PR 12, its note `note`.
    fn agreed_step(world: &World, note: &str) {
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_issue("acme/widgets#7", "Do it", "");
        let mut step = Step::new("s1", StepKind::Issue, Some("acme/widgets#7"));
        step.state = StepState::Agreed;
        step.mr = vec![PR.to_owned()];
        step.head = vec![head()];
        note.clone_into(&mut step.note);
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
    }

    #[test]
    fn recording_a_bypassed_landing_adds_it_to_the_step_s_note() {
        for (note, after) in [
            (
                "-",
                "approvals bypassed protection on main: 1 approving review(s)",
            ),
            (
                "risk: hard",
                "risk: hard; approvals bypassed protection on main: 1 approving review(s)",
            ),
        ] {
            let world = owed_world();
            agreed_step(&world, note);
            let output = format!(
                "approvals\t{BYPASSED}\nhead {PR} {} 0a00001\nmerged s1\n",
                head()
            );
            block_on(record_landing(world.dyn_forge(), &world.run, "s1", &output)).expect("record");
            let table = world.run.table().expect("table");
            let step = table.get("s1").expect("s1");
            assert_eq!(step.note, after);
            assert_eq!(step.state, StepState::Merged);
        }
    }

    #[test]
    fn protocol_one_lands_an_owed_approval_as_review_required_with_no_lift() {
        use super::super::v58_fixtures::v58_fixture_tests::{fixture_dir, load, start_run_v58};
        let kind = ForgeKind::GitHub;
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
        world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("s3's PR")
            .mergeable =
            Mergeability::ReviewRequired(Review::new(ReviewKind::Approval, "notapproved"));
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
            Some(format!("review-required {pr} notapproved").as_str())
        );
        assert!(
            !calls(&world).iter().any(|call| call.starts_with("lift ")),
            "no admin merge is sent"
        );
    }
}
