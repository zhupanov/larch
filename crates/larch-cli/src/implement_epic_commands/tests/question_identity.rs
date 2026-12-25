//! A question's identity across the sessions of an epic (#9782), on both
//! fake forges: its answer is delivered until a settle is published, a new
//! question has a number of its own, and words alone match nothing.
#[cfg(test)]
mod question_identity_tests {
    use super::super::limited_run::limited_run_tests::{begin, body, checkpoint, plan};
    use super::super::loop_ledger::loop_ledger_tests::{Loop, value};
    use super::super::{lines, names};
    use crate::implement_epic_commands::{
        Run, WaitingAddArgs, WaitingSettleArgs,
        binding::Pace,
        issuing::{asks, carried_item},
        looping::record_answer,
        origins::read_inbox,
        steps::{waiting_add, waiting_settle},
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        operator_answers::{ANSWERED_HEADER, BOUND_HEADER},
    };
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const WHY: &str = "Go on with a?";

    fn epic(kind: ForgeKind) -> Loop {
        let looped = Loop::new(kind);
        let issue = format!("{}#4", names(kind).app);
        looped.world.forge.add_issue(&issue, "Leaf", "A leaf.\n");
        plan(kind, &looped, &["a"]);
        looped
    }

    /// Start session `n` and its run, and the answers file it is given.
    fn session(looped: &Loop, n: u32) -> (Run, String) {
        let printed = looped.start();
        let given = given(&printed);
        (begin(looped, n, &printed).0, given)
    }

    fn given(printed: &[String]) -> String {
        match value(printed, "answers") {
            "none" => String::new(),
            path => fs::read_to_string(path).expect("answers"),
        }
    }

    fn ask(run: &Run) -> Vec<String> {
        lines(waiting_add(&WaitingAddArgs {
            run: run.dir.clone(),
            kind: "question".to_owned(),
            reference: "-".to_owned(),
            holds: "a".to_owned(),
            why: WHY.to_owned(),
            lift: None,
        }))
    }

    fn settle(run: &Run, lift: Option<&str>) -> Result<Vec<String>, String> {
        waiting_settle(&WaitingSettleArgs {
            run: run.dir.clone(),
            reference: "q1".to_owned(),
            answer: None,
            lift: lift.map(str::to_owned),
            withdrawn: None,
        })
        .map(|outcome| outcome.lines)
        .map_err(|why| format!("{why:?}"))
    }

    fn answer(looped: &Loop, words: &str, grant: Option<&str>) -> Result<Vec<String>, String> {
        record_answer(&looped.dir(), "q1", words, grant, &Pace::fake(0))
    }

    fn inbox(run: &Run) -> Vec<String> {
        read_inbox(run, &[], &Pace::fake(0)).expect("inbox")
    }

    fn entry(words: &str) -> String {
        format!("#### q1\n\nQuestion: {WHY}\n\nAnswer: {words}\n\n")
    }

    /// Acceptance 1: an answer given between sessions is delivered again
    /// after a session that breaks off before its run exists, and after one
    /// that breaks off before it acts, to the question as it was asked,
    /// whether the epic lists it or its session ended before it did. Once
    /// its settle is published it is delivered no more.
    #[test]
    fn an_answer_is_delivered_until_its_settle_is_published() {
        for kind in KINDS {
            for published in [true, false] {
                let looped = epic(kind);
                let (first, none) = session(&looped, 1);
                assert_eq!(none, "");
                assert_eq!(ask(&first), ["waiting q1 added"]);
                let asked = first.waiting().expect("rows");
                if published {
                    checkpoint(&first);
                }
                looped.end();
                answer(&looped, "Yes: a, then b.", None).expect("answer");

                let printed = looped.start();
                assert_eq!(given(&printed), entry("Yes: a, then b."));
                looped.end();

                let (third, again) = session(&looped, 3);
                assert_eq!(again, entry("Yes: a, then b."), "no run was made");
                assert_eq!(third.waiting().expect("rows"), asked);
                assert_eq!(inbox(&third), ["answer\tq1\tYes: a, then b."]);
                looped.end();

                // Settled in a session that ends before it is published.
                let (fourth, again) = session(&looped, 4);
                assert_eq!(again, entry("Yes: a, then b."), "never settled");
                checkpoint(&fourth);
                assert_eq!(settle(&fourth, None), Ok(vec!["settled\tq1".to_owned()]));
                looped.end();

                let (fifth, again) = session(&looped, 5);
                assert_eq!(again, entry("Yes: a, then b."), "never published");
                assert_eq!(fifth.waiting().expect("rows"), asked);
                assert_eq!(settle(&fifth, None), Ok(vec!["settled\tq1".to_owned()]));
                checkpoint(&fifth);
                assert!(!body(&looped).contains(WHY));
                looped.end();

                let (sixth, none) = session(&looped, 6);
                assert_eq!(none, "", "settled and published");
                assert_eq!(sixth.waiting().expect("rows"), []);
                assert_eq!(ask(&sixth), ["waiting q2 added"], "a number of its own");
                assert_eq!(inbox(&sixth), ["empty"], "the words match, no more");
            }
        }
    }

    /// Acceptance 3 and 4: an open `q1` of an earlier larch keeps its ref,
    /// and neither an answer nor a lift binding of another `q1` with the
    /// same words is taken for its own.
    #[test]
    fn an_answer_or_binding_of_the_same_words_settles_nothing() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask(&first);
            checkpoint(&first);
            looped.end();
            let dir = looped.dir();
            fs::remove_file(dir.join("questions.tsv")).expect("an earlier larch");
            let head = "a".repeat(40);
            let pr = format!("{}#5", names(kind).app);
            let recorded = format!("{ANSWERED_HEADER}\n/old\tq1\t-\t-\t-\t-\tYes\t{WHY}\n");
            fs::write(dir.join("answered.tsv"), &recorded).expect("answered");
            let bound = format!("{BOUND_HEADER}\n/old\tq1\t{pr}\t{head}\t{WHY}\t-\n");
            fs::write(dir.join("bound.tsv"), &bound).expect("bound");

            let (second, given) = session(&looped, 2);
            assert_eq!(given, "", "nothing shows whose the answer is");
            assert_eq!(second.waiting().expect("rows")[0].reference, "q1");
            let told = inbox(&second);
            assert!(told[0].starts_with("unmatched\tq1\t"), "{told:?}");
            let refused = settle(&second, None).expect_err("no answer of its own");
            assert!(refused.contains("is not recorded"), "{refused}");
            settle(&second, Some(&pr)).expect_err("no lift");
            answer(&looped, "lift", Some("lift")).expect_err("bound to no PR");
            assert_eq!(
                fs::read_to_string(dir.join("answered.tsv")).expect("answered"),
                recorded
            );
            answer(&looped, "No.", None).expect("asked again");
            assert_eq!(inbox(&second), ["answer\tq1\tNo."]);
            assert_eq!(settle(&second, None), Ok(vec!["settled\tq1".to_owned()]));
            assert_eq!(
                fs::read_to_string(dir.join("bound.tsv")).expect("bound"),
                bound
            );
            assert!(!dir.join("lifts.tsv").exists() && !second.exists("lifts.tsv"));
        }
    }

    /// Acceptance 2: with no `q1` listed, the timeline's asks tell the work
    /// on the last `q1` from that on an earlier one, whose key says when it
    /// was asked, or `-`. Work at an unknown time, or on a step, stays.
    #[test]
    fn carried_work_is_parted_by_when_its_question_was_asked() {
        let asked = asks(
            "### a\n- 2026-01-01T00:00:00Z ask: q1 holds a: One?\n\
             - 2026-01-02T00:00:00Z note: q1 again\n\
             - 2026-01-03T00:00:00Z ask: q1 holds a: One?\n",
        );
        let item = |item: &str, first: &str| carried_item(item, first, &asked, None);
        assert_eq!(
            item("@q1", "2026-01-02T00:00:00Z"),
            "@q1:2026-01-01T00:00:00Z"
        );
        assert_eq!(item("@q1", "2025-12-31T00:00:00Z"), "@q1:-");
        assert_eq!(item("@q1", "2026-01-03T00:00:01Z"), "@q1");
        assert_eq!(item("@q1", "-"), "@q1");
        assert_eq!(item("@q2", "2025-12-31T00:00:00Z"), "@q2");
        assert_eq!(item("a", "2025-12-31T00:00:00Z"), "a");
    }
}
