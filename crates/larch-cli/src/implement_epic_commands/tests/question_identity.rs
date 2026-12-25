//! A question's identity across the sessions of an epic (#9782), on both
//! fake forges: its answer is delivered until a settle is published, a new
//! question has a number of its own, and words alone match nothing.
#[cfg(test)]
mod question_identity_tests {
    use super::super::limited_run::limited_run_tests::{begin, body, checkpoint, plan};
    use super::super::loop_ledger::loop_ledger_tests::{Loop, value};
    use super::super::{block_on, lines, names};
    use crate::implement_epic_commands::{
        Outcome, Run, WaitingAddArgs, WaitingSettleArgs,
        binding::Pace,
        checkpoint::check_waiting,
        issuing::{asks, carried_item},
        looping::record_answer,
        origins::read_inbox,
        steps::{waiting_add, waiting_settle},
    };
    use larch_core::implement_epic::{
        forge::{FailureKind, ForgeKind},
        operator_answers::{ANSWERED_HEADER_60, BOUND_HEADER},
        table::{Step, StepKind, WaitingKind, WaitingRow},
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
    /// whether the epic lists it or its session ended before it did. So it is
    /// after a settle whose session ended before a checkpoint published it.
    /// Once its settle is published it is delivered no more.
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

    /// A question asked, answered and settled in one session that publishes
    /// none of it is asked and answered again in the next. A question no
    /// longer asked is not.
    #[test]
    fn a_settle_lost_with_the_session_that_asked_is_made_again() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask(&first);
            let asked = first.waiting().expect("rows");
            answer(&looped, "Yes.", None).expect("answer");
            settle(&first, None).expect("settled");
            looped.end();
            let (second, given) = session(&looped, 2);
            assert_eq!(given, entry("Yes."));
            assert_eq!(second.waiting().expect("rows"), asked);
            settle(&second, None).expect("settled again");
            checkpoint(&second);
            looped.end();
            let (third, given) = session(&looped, 3);
            assert_eq!(given, "");
            assert_eq!(third.waiting().expect("rows"), []);
        }
    }

    /// An answer reaches a session as the operator gave it, line breaks and
    /// tabs included, however often it is delivered.
    #[test]
    fn an_answer_is_delivered_again_in_the_same_words() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask(&first);
            looped.end();
            let words = "Yes:\n\n#### q9\n\n\t1. a\n\t2. b\\n";
            answer(&looped, words, None).expect("answer");
            let kept = fs::read_to_string(looped.dir().join("answers.md")).expect("answers");
            assert_eq!(kept, entry(words));
            for _ in 0..2 {
                assert_eq!(given(&looped.start()), kept);
                looped.end();
            }
        }
    }

    /// The person step `p`, whose row holds `a`, in `run`.
    fn person(run: &Run, issue: Option<&str>) {
        let mut table = run.table().expect("table");
        table.steps.push(Step::new("p", StepKind::Person, issue));
        run.save_table(&table).expect("table");
        ask_person(run);
    }

    fn ask_person(run: &Run) {
        waiting_add(&WaitingAddArgs {
            run: run.dir.clone(),
            kind: "person".to_owned(),
            reference: "p".to_owned(),
            holds: "a".to_owned(),
            why: "Sign it.".to_owned(),
            lift: None,
        })
        .map(|_: Outcome| ())
        .expect("asked");
    }

    fn sign(looped: &Loop, words: &str) {
        record_answer(&looped.dir(), "p", words, None, &Pace::fake(0)).expect("answer");
    }

    fn settle_person(run: &Run) {
        lines(waiting_settle(&WaitingSettleArgs {
            run: run.dir.clone(),
            reference: "p".to_owned(),
            answer: None,
            lift: None,
            withdrawn: None,
        }));
    }

    /// A person row asked again in the same words by the same run takes
    /// nothing from the settled answer, and takes an answer of its own.
    #[test]
    fn a_person_row_asked_again_inherits_no_answer() {
        for kind in KINDS {
            for earlier_larch in [false, true] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                person(&first, None);
                // Asked a while ago, not in this very second.
                let mut rows = first.waiting().expect("rows");
                rows[0].since = "2026-01-01T00:00:00Z".to_owned();
                first.save_waiting(&rows).expect("rows");
                sign(&looped, "not yet");
                settle_person(&first);
                ask_person(&first);
                if earlier_larch {
                    let row = format!(
                        "{ANSWERED_HEADER_60}\n{}\tp\t-\t-\t-\t2026-01-01T00:00:09Z\tnot yet\tSign it.\n",
                        first.dir.display()
                    );
                    fs::write(looped.dir().join("answered.tsv"), row).expect("answered");
                }
                checkpoint(&first);
                looped.end();
                let (second, given) = session(&looped, 2);
                assert_eq!(given, "", "nothing was said of this asking");
                assert_eq!(second.waiting().expect("rows").len(), 1);
                sign(&looped, "done");
                settle_person(&second);
            }
        }
    }

    /// A person row that `waiting-check` settles, its issue closed, takes its
    /// answer with it: once that is published, neither comes back.
    #[test]
    fn a_person_row_whose_issue_closed_stays_settled() {
        for kind in KINDS {
            let looped = epic(kind);
            let issue = format!("{}#9", names(kind).app);
            looped.world.forge.add_issue(&issue, "Sign", "Sign it.\n");
            let (first, _) = session(&looped, 1);
            person(&first, Some(&issue));
            sign(&looped, "done");
            let state = |open: bool| {
                let mut state = looped.world.forge.state();
                state.issues.get_mut(&issue).expect("issue").open = open;
            };
            state(false);
            let checked = block_on(check_waiting(looped.world.dyn_forge(), &first));
            assert!(
                checked
                    .expect("check")
                    .contains(&"settled person p closed a".to_owned())
            );
            let answered = || fs::read_to_string(looped.dir().join("answered.tsv")).expect("file");
            assert!(!answered().contains("\t-\tdone\t"), "{}", answered());
            checkpoint(&first);
            looped.end();
            let (second, given) = session(&looped, 2);
            assert_eq!(given, "");
            assert_eq!(second.waiting().expect("rows"), []);
        }
    }

    /// The epic's question, restored holding other steps than it was asked
    /// with, is another question: the answer settles nothing of it.
    #[test]
    fn a_question_that_holds_other_steps_takes_no_answer() {
        for kind in KINDS {
            for between in [false, true] {
                let looped = epic(kind);
                plan(kind, &looped, &["a", "b"]);
                let (first, _) = session(&looped, 1);
                ask(&first);
                checkpoint(&first);
                if !between {
                    answer(&looped, "Yes.", None).expect("answer");
                }
                looped.end();
                if between {
                    // The last end's question, its scope altered too.
                    let asked = looped.dir().join("asked.tsv");
                    let text = fs::read_to_string(&asked).expect("asked");
                    answer(&looped, "Yes.", None).expect("answer");
                    let altered = text.replace("q1\ta\t", "q1\ta,b\t");
                    assert_ne!(altered, text);
                    fs::write(&asked, altered).expect("asked");
                }
                {
                    let mut state = looped.world.forge.state();
                    let epic = state.issues.get_mut(looped.epic).expect("epic");
                    let altered = epic.body.replace("q1\ta\t", "q1\ta,b\t");
                    assert_ne!(altered, epic.body);
                    epic.body = altered;
                    drop(state);
                }
                let (second, given) = session(&looped, 2);
                assert!(!given.contains("Yes."), "{given}");
                assert_eq!(second.waiting().expect("rows")[0].holds, ["a", "b"]);
                assert!(inbox(&second)[0].starts_with("unmatched\tq1\t"));
                settle(&second, None).expect_err("held");
                answer(&looped, "Yes, b too.", None).expect("asked again");
                settle(&second, None).expect("settled");
            }
        }
    }

    /// Two runs of an earlier larch that may each have asked the same words
    /// share no answer: the question is held until it is answered again. One
    /// that started after the asking only took it over.
    #[test]
    fn runs_that_may_have_asked_apart_share_no_answer() {
        for kind in KINDS {
            for (since, apart) in [("-", true), ("asked", false)] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                looped.end();
                let (second, _) = session(&looped, 2);
                let row = WaitingRow {
                    kind: WaitingKind::Question,
                    reference: "q1".to_owned(),
                    holds: vec!["a".to_owned()],
                    since: if apart { since } else { "2026-01-01T00:00:00Z" }.to_owned(),
                    why: WHY.to_owned(),
                };
                for run in [&first, &second] {
                    run.save_waiting(std::slice::from_ref(&row)).expect("rows");
                }
                looped.end();
                let dir = looped.dir();
                let _ = fs::remove_file(dir.join("questions.tsv"));
                let recorded = format!(
                    "{ANSWERED_HEADER_60}\n{}\tq1\t-\t-\t-\t-\tYes.\t{WHY}\n",
                    first.dir.display()
                );
                fs::write(dir.join("answered.tsv"), recorded).expect("answered");
                let (third, given) = session(&looped, 3);
                assert_eq!(third.waiting().expect("rows"), [row]);
                if apart {
                    assert_eq!(given, "");
                    assert!(inbox(&third)[0].starts_with("unmatched\tq1\t"));
                    settle(&third, None).expect_err("held");
                    answer(&looped, "No.", None).expect("asked again");
                } else {
                    assert_eq!(given, entry("Yes."));
                }
                settle(&third, None).expect("settled");
            }
        }
    }

    /// A question's entry in `answers.md` is given only as the ledger's
    /// answer to the question listed now; the operator's other words stay.
    #[test]
    fn an_answers_file_gives_no_answer_of_another_asking() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask(&first);
            checkpoint(&first);
            looped.end();
            let dir = looped.dir();
            let others = "#### hold\n\nInput: 1\n\nWords: stop\n\n";
            let stale = format!("{}{others}", entry("Of another q1."));
            fs::write(dir.join("answers.md"), &stale).expect("answers");
            let (_, told) = session(&looped, 2);
            assert!(told.starts_with(others), "{told}");
            assert!(
                told[others.len()..].starts_with("#### q1\n\nUnmatched: "),
                "{told}"
            );
            assert!(!told.contains("Of another q1."), "{told}");
            answer(&looped, "Yes.", None).expect("answer");
            looped.end();
            fs::write(dir.join("answers.md"), &stale).expect("answers");
            assert_eq!(given(&looped.start()), format!("{others}{}", entry("Yes.")));
        }
    }

    /// While the epic's comments can't be read and nothing on this machine
    /// shows its earlier questions, none is numbered. The next checkpoint
    /// reads them.
    #[test]
    fn a_question_waits_for_the_numbers_the_epics_comments_show() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask(&first);
            answer(&looped, "Yes.", None).expect("answer");
            settle(&first, None).expect("settled");
            checkpoint(&first);
            looped.end();
            // As on another machine.
            let root = looped.dir().parent().expect("root").to_path_buf();
            fs::remove_dir_all(root).expect("nothing local");
            let printed = looped.start();
            looped
                .world
                .forge
                .script_refusal("comments", FailureKind::Rejected, "down");
            let (second, _) = begin(&looped, 1, &printed);
            let refused = waiting_add(&WaitingAddArgs {
                run: second.dir.clone(),
                kind: "question".to_owned(),
                reference: "-".to_owned(),
                holds: "a".to_owned(),
                why: WHY.to_owned(),
                lift: None,
            })
            .expect_err("no number is known");
            assert!(
                refused.contains("the epic's earlier ones are unknown"),
                "{refused}"
            );
            assert_eq!(second.waiting().expect("rows"), []);
            checkpoint(&second);
            assert_eq!(ask(&second), ["waiting q2 added"]);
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
            let recorded = format!("{ANSWERED_HEADER_60}\n/old\tq1\t-\t-\t-\t-\tYes\t{WHY}\n");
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
            "20260103T000000Z-abcd",
            "### a\n- 2026-01-01T00:00:00Z ask: q1 holds a: One?\n\
             - 2026-01-02T00:00:00Z note: q1 again\n\
             - 2026-01-03T00:00:00Z ask: q1 holds a: One?\n",
        );
        let item = |item: &str, first: &str| {
            carried_item(item, ("20260101T000000Z-abcd", first), &asked, None)
        };
        assert_eq!(
            item("@q1", "2026-01-02T00:00:00Z"),
            "@q1:2026-01-01T00:00:00Z"
        );
        assert_eq!(item("@q1", "2025-12-31T00:00:00Z"), "@q1:-");
        assert_eq!(item("@q1", "2026-01-03T00:00:01Z"), "@q1");
        assert_eq!(
            item("@q1", "-"),
            "@q1:2026-01-01T00:00:00Z",
            "an earlier session's"
        );
        let by = |session: &str, open| carried_item("@q1", (session, "-"), &asked, open);
        assert_eq!(
            by("20260103T000000Z-abcd", None),
            "@q1",
            "the one that asked it"
        );
        assert_eq!(by("20260104T000000Z-abcd", None), "@q1", "a later one");
        let open = "2026-01-05T00:00:00Z";
        let own = ["20260104T000000Z-abcd".to_owned()];
        assert_eq!(
            by(&own[0], Some((open, &own))),
            "@q1",
            "recorded as listing it"
        );
        assert_eq!(
            by(&own[0], Some((open, &[]))),
            "@q1:2026-01-03T00:00:00Z",
            "unresolved"
        );
        assert_eq!(item("@q2", "2025-12-31T00:00:00Z"), "@q2");
        assert_eq!(item("a", "2025-12-31T00:00:00Z"), "a");
    }
}
