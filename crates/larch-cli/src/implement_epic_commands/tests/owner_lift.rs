//! An owner's landing that ended `review-required` (#9398), on both fake
//! forges: `record` prints the PR's `approval` line as `land-record` does,
//! and a later `lift` answer or a standing grant for the project settles
//! the bound question, frees the step from its approval row, and the
//! session's landing lifts the approval and merges the PR.
#[cfg(test)]
mod owner_lift_tests {
    use super::super::{
        FakeWorkspace, block_on, check,
        lifts_landing::lifts_landing_tests::{owe_pr, owe_project},
        lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names, reviewed_for,
    };
    use crate::implement_epic_commands::{
        Run, StepOnlyArgs, WaitingAddArgs, WaitingSettleArgs,
        binding::Pace,
        granting::give,
        landing::{land, record_landing},
        locks::set_test_locks,
        looping::record_answer,
        steps::{self, waiting_add, waiting_settle},
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        forge::ForgeKind,
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::FakePipeline;
    use std::{fmt::Write as _, fs};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn head() -> String {
        "a".repeat(40)
    }

    /// How the operator lifts the PR once its approval row is there.
    #[derive(Clone, Copy, Debug)]
    enum By {
        Answer,
        Grant,
    }

    /// The owner's `review-required` hand-back for `s1` at `pr`.
    fn handback(pr: &str) -> String {
        let head = head();
        let landing = format!("review-required {pr} notapproved");
        let mut text = String::new();
        for (key, value) in [
            ("step", "s1"),
            ("verdict", "review-required"),
            ("mr", pr),
            ("head", &head),
            ("merged", "-"),
            ("landing", &landing),
            ("approvals", "none"),
            ("done_by", "-"),
            ("red_after", "0"),
            ("risk", "moderate touches the parser"),
            ("reviewers", "review 1 codex cursor"),
            ("contested", "0"),
            ("settled", "-"),
            ("rounds", "1"),
            ("blocking", "0"),
            ("other", "0"),
            ("capped", "0"),
            ("decided_alone", "0"),
            ("escalate", "none"),
            ("found", "none"),
            ("next", "-"),
            ("left", "none"),
        ] {
            let _ = writeln!(text, "{key}: {value}");
        }
        text
    }

    /// A running session of a protocol-2 loop whose step `s1`, in review on
    /// PR 7 of the library at [`head`] with green CI, has its owner's
    /// landing end `review-required`: the PR owes only an approval.
    fn owner_landed(kind: ForgeKind) -> (Loop, Run, String) {
        let n = names(kind);
        let looped = Loop::new(kind);
        let id = value(&looped.start(), "id").to_owned();
        let run = Run::open(&looped.run(1, &id)).expect("run");
        let world = &looped.world;
        world.forge.add_project(n.lib);
        let issue = format!("{}#2", n.lib);
        world.forge.add_issue(&issue, "Do it", "Do it.\n");
        let pr = format!("{}{}7", n.lib, n.change);
        let head = head();
        world.forge.add_change(&pr, "feature", &head);
        world.forge.state().contents.insert(
            format!("{}:{head}:.gitlab-ci.yml", n.lib),
            b"test: {}".to_vec(),
        );
        world.forge.set_head_pipeline(
            &pr,
            "90",
            FakePipeline {
                change: pr.clone(),
                project: n.lib.to_owned(),
                sha: Some(head.clone()),
                read_sha: None,
                git_ref: "refs/merge-requests/7/head".to_owned(),
                created: None,
                seconds: None,
                notes: Vec::new(),
            },
        );
        world
            .forge
            .script_checks(n.lib, &head, vec![vec![check("test", Conclusion::Success)]]);
        owe_project(world, kind, n.lib);
        owe_pr(world, &pr);
        let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
        step.state = StepState::Review;
        step.mr = vec![pr.clone()];
        step.head = vec![head];
        step.decided_alone = Some(0);
        run.save_table(&StateTable::new(vec![step])).expect("table");
        run.write("running", "s1\n").expect("running");
        (looped, run, pr)
    }

    /// Record the owner's hand-back: the step is agreed, held by the PR's
    /// approval row, and `record` names the PR for its lift question.
    fn record(run: &Run, pr: &str) -> Vec<String> {
        let dir = run.step_dir("s1").expect("dir");
        let text = handback(pr);
        fs::write(dir.join("handback.md"), &text).expect("handback");
        reviewed_for(&dir, &text);
        lines(steps::record(&StepOnlyArgs {
            run: run.dir.clone(),
            step: "s1".to_owned(),
        }))
    }

    fn next(run: &Run) -> Vec<String> {
        lines(steps::next(run))
    }

    fn land_s1(looped: &Loop, run: &Run) -> Vec<String> {
        set_test_locks(Some(looped.world.scratch().join("locks")));
        let lines = block_on(land(
            looped.world.dyn_forge(),
            &looped.world.pace,
            run,
            &FakeWorkspace::default(),
            "s1",
        ))
        .expect("land");
        set_test_locks(None);
        lines
    }

    /// The operator's `lift` for `q1`, given `by` an answer or a standing
    /// grant for the library: the extra lines its settle prints.
    fn authorize(looped: &Loop, kind: ForgeKind, by: By, pr: &str) -> Vec<String> {
        match by {
            By::Answer => {
                assert_eq!(
                    record_answer(&looped.dir(), "q1", "lift", Some("lift"), &Pace::fake(0)),
                    Ok(vec![
                        "answered\tq1".to_owned(),
                        format!("lift\t{pr}\t{}", head())
                    ]),
                    "{kind:?}"
                );
                Vec::new()
            }
            By::Grant => {
                let lib = names(kind).lib;
                let words = format!("lift approvals for {lib}");
                assert_eq!(
                    give(&looped.dir(), lib, &words, &Pace::fake(0)),
                    Ok(vec![format!("granted g1 {lib}")]),
                    "{kind:?}"
                );
                vec!["grant\tg1".to_owned()]
            }
        }
    }

    /// The session's landing of the freed `s1` lifts the approval, merges
    /// `pr`, and `land-record` records the step merged.
    fn lands(looped: &Loop, run: &Run, pr: &str) {
        let landed = land_s1(looped, run);
        assert_eq!(
            landed.last().map(String::as_str),
            Some("merged s1"),
            "{landed:?}"
        );
        assert!(
            looped
                .world
                .forge
                .state()
                .calls
                .contains(&format!("lift {pr}"))
        );
        let output = format!("{}\n", landed.join("\n"));
        block_on(record_landing(looped.world.dyn_forge(), run, "s1", &output))
            .expect("land-record");
        assert_eq!(
            run.table().expect("table").get("s1").expect("s1").state,
            StepState::Merged
        );
    }

    fn lifts(kind: ForgeKind, by: By) {
        let (looped, run, pr) = owner_landed(kind);
        let head = head();
        assert_eq!(
            record(&run, &pr),
            [format!("approval {pr}"), "next review-required".to_owned()],
            "{kind:?} {by:?}"
        );
        let rows = run.waiting().expect("waiting");
        assert_eq!(rows.len(), 1, "{kind:?} {by:?}: {rows:?}");
        assert_eq!(
            (rows[0].reference.as_str(), rows[0].holds.as_slice()),
            (pr.as_str(), &["s1".to_owned()][..])
        );
        assert!(
            !next(&run).iter().any(|line| line == "land s1"),
            "{kind:?} {by:?}: the approval row holds s1"
        );
        // The session asks the PR's lift question, bound to its agreed head.
        assert_eq!(
            lines(waiting_add(&WaitingAddArgs {
                run: run.dir.clone(),
                kind: "question".to_owned(),
                reference: "-".to_owned(),
                holds: "s1".to_owned(),
                why: format!("{pr} owes only an approval (review required). Lift it?"),
                lift: Some(pr.clone()),
            })),
            ["waiting q1 added"],
            "{kind:?} {by:?}"
        );
        let mut settled = vec![
            "settled\tq1".to_owned(),
            format!("settled\t{pr}"),
            format!("lift\t{pr}\t{head}"),
        ];
        settled.extend(authorize(&looped, kind, by, &pr));
        assert_eq!(
            waiting_settle(&WaitingSettleArgs {
                run: run.dir.clone(),
                reference: "q1".to_owned(),
                answer: None,
                lift: Some(pr.clone()),
                withdrawn: None,
            })
            .map(|outcome| outcome.lines),
            Ok(settled),
            "{kind:?} {by:?}"
        );
        assert!(
            run.waiting().expect("waiting").is_empty(),
            "{kind:?} {by:?}"
        );
        assert!(
            next(&run).iter().any(|line| line == "land s1"),
            "{kind:?} {by:?}: the step is free to land"
        );
        lands(&looped, &run, &pr);
    }

    #[test]
    fn a_later_lift_answer_lands_an_owner_landed_step() {
        for kind in KINDS {
            lifts(kind, By::Answer);
        }
    }

    #[test]
    fn a_later_standing_grant_lands_an_owner_landed_step() {
        for kind in KINDS {
            lifts(kind, By::Grant);
        }
    }
}
