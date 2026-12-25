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
        granting::end_all,
        issuing::{Sessions, asks, carried_item, occurrence, sessions_of},
        looping::record_answer,
        operator_answers::publishing,
        origins::read_inbox,
        steps::{waiting_add, waiting_settle},
        waitlist::ask_once,
    };
    use larch_core::implement_epic::{
        forge::{FailureKind, ForgeKind},
        grants::{GRANTS_HEADER, hold_entry},
        operator_answers::{ANSWERED_HEADER_60, BOUND_HEADER, ISSUED_HEADER},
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
        ask_words(run, WHY)
    }

    fn ask_words(run: &Run, why: &str) -> Vec<String> {
        lines(waiting_add(&WaitingAddArgs {
            run: run.dir.clone(),
            kind: "question".to_owned(),
            reference: "-".to_owned(),
            holds: "a".to_owned(),
            why: why.to_owned(),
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

    /// Words the epic shows redacted: a local path and a token, the token
    /// built here so that no scanner reads one.
    fn private(repo: &str) -> String {
        format!(
            "Go on with /Users/sam/{repo}/notes.md and ghp_{}?",
            "a".repeat(24)
        )
    }

    /// Ask `why` in the loop's first run, as `q1`, long before the next run
    /// starts. When both fall in one second and an earlier larch's records are
    /// left, either run may have asked it.
    fn ask_earlier(looped: &Loop, first: &Run, why: &str) {
        assert_eq!(ask_words(first, why), ["waiting q1 added"]);
        let mut rows = first.waiting().expect("rows");
        let since = std::mem::replace(&mut rows[0].since, "2026-01-01T00:00:00Z".to_owned());
        first.save_waiting(&rows).expect("rows");
        let issued = looped.dir().join("questions.tsv");
        let text = fs::read_to_string(&issued).expect("issued");
        fs::write(&issued, text.replace(&since, &rows[0].since)).expect("issued");
    }

    /// #9870: a question whose words the epic shows redacted takes its answer
    /// in the next session, given between the sessions or in either of them,
    /// and the epic never shows its private words. So it does when only an
    /// earlier larch's lists and ledger show the question.
    #[test]
    fn a_question_with_redacted_words_takes_its_answer() {
        for kind in KINDS {
            for (when, earlier_larch) in [(0, false), (1, false), (2, false), (0, true), (1, true)]
            {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                let why = private("one");
                ask_earlier(&looped, &first, &why);
                checkpoint(&first);
                if when == 0 {
                    answer(&looped, "Yes.", None).expect("in the session that asked");
                }
                looped.end();
                if when == 1 {
                    answer(&looped, "Yes.", None).expect("between sessions");
                }
                if earlier_larch {
                    fs::remove_file(looped.dir().join("questions.tsv")).expect("issued");
                    let run = first.dir.display();
                    let row = format!("{ANSWERED_HEADER_60}\n{run}\tq1\t-\t-\t-\t-\tYes.\t{why}\n");
                    fs::write(looped.dir().join("answered.tsv"), row).expect("answered");
                }
                let (second, given) = session(&looped, 2);
                let rows = second.waiting().expect("rows");
                assert_eq!(rows.len(), 1);
                assert_ne!(rows[0].why, why, "the epic shows it redacted");
                let shown = format!("#### q1\n\nQuestion: {}\n\nAnswer: Yes.\n\n", rows[0].why);
                if when == 2 {
                    assert_eq!(given, "");
                    answer(&looped, "Yes.", None).expect("in the next session");
                } else {
                    assert_eq!(given, shown);
                }
                answer(&looped, "No.", None).expect_err("answered already");
                assert_eq!(inbox(&second), ["answer\tq1\tYes."]);
                assert_eq!(settle(&second, None), Ok(vec!["settled\tq1".to_owned()]));
                looped.end();
                let (third, given) = session(&looped, 3);
                assert_eq!(given, shown, "its settle was never published");
                settle(&third, None).expect("settled again");
                checkpoint(&third);
                looped.end();
                let (fourth, given) = session(&looped, 4);
                assert_eq!((given.as_str(), fourth.waiting()), ("", Ok(Vec::new())));
                // A comment's public form keeps its paths, as #9784 has it.
                assert!(!body(&looped).contains("/Users/sam"));
                let published = format!("{:?}", *looped.world.forge.state());
                assert!(!published.contains("ghp_"), "a token is published");
            }
        }
    }

    /// #9870: an answer given again in the next session, after an end that
    /// kept the redacted question, is the same question's.
    #[test]
    fn a_redacted_question_kept_by_a_later_end_takes_its_answer() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask_words(&first, &private("one"));
            checkpoint(&first);
            looped.end();
            let (second, _) = session(&looped, 2);
            checkpoint(&second);
            looped.end();
            answer(&looped, "Yes.", None).expect("between sessions");
            answer(&looped, "No.", None).expect_err("answered already");
            let (third, given) = session(&looped, 3);
            assert!(given.contains("Answer: Yes."), "{given}");
            settle(&third, None).expect("settled");
        }
    }

    /// #9870: two questions the epic shows in the same words stay two. Each
    /// takes its own answer, and one asked again in its private words is
    /// known by them.
    #[test]
    fn two_questions_shown_in_the_same_words_stay_apart() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask_words(&first, &private("one"));
            ask_words(&first, &private("two"));
            checkpoint(&first);
            looped.end();
            record_answer(&looped.dir(), "q2", "Two.", None, &Pace::fake(0)).expect("answer");
            let (second, _) = session(&looped, 2);
            let rows = second.waiting().expect("rows");
            assert_eq!(rows[0].why, rows[1].why);
            assert_eq!(inbox(&second), ["answer\tq2\tTwo."]);
            settle(&second, None).expect_err("q1 has no answer");
            let holds = ["a".to_owned()];
            let again = |repo: &str| ask_once(&second, &holds, &private(repo)).expect("asked");
            assert_eq!(again("one"), "q1");
            assert_eq!(again("two"), "q2");
            assert_eq!(again("three"), "q3", "another question");
            // In the very words the epic shows the first two in.
            let literal = || ask_once(&second, &holds, &rows[0].why).expect("asked");
            assert_eq!(literal(), "q4", "neither was asked in those words");
            assert_eq!(literal(), "q4", "its own words");
        }
    }

    /// Put `q1`, asked in `why` at `since`, in `run`'s list, holding `holds`.
    fn listing(run: &Run, why: &str, since: &str, holds: &[&str]) {
        ask_words(run, why);
        let mut rows = run.waiting().expect("rows");
        "q1".clone_into(&mut rows[0].reference);
        since.clone_into(&mut rows[0].since);
        rows[0].holds = holds.iter().map(|step| (*step).to_owned()).collect();
        run.save_waiting(&rows).expect("rows");
    }

    /// #9870: when two askings of an earlier larch, of one ref and at no
    /// known time, differ only in what the epic redacts, an answer to one is
    /// reported and not taken, in whatever order each lists its steps.
    #[test]
    fn an_answer_two_redacted_questions_may_own_is_reported() {
        for kind in KINDS {
            for held in [["a", "b"], ["b", "a"]] {
                let looped = epic(kind);
                plan(kind, &looped, &["a", "b"]);
                let (first, _) = session(&looped, 1);
                looped.end();
                let (second, _) = session(&looped, 2);
                listing(&first, &private("one"), "-", &["a", "b"]);
                listing(&second, &private("two"), "-", &held);
                checkpoint(&second);
                looped.end();
                let dir = looped.dir();
                fs::remove_file(dir.join("questions.tsv")).expect("an earlier larch");
                // The epic lists the steps as the second run does.
                let (run, why) = (second.dir.display(), private("two"));
                let row = format!("{ANSWERED_HEADER_60}\n{run}\tq1\t-\t-\t-\t-\tYes.\t{why}\n");
                fs::write(dir.join("answered.tsv"), row).expect("answered");
                let (third, given) = session(&looped, 3);
                assert!(!given.contains("Yes."), "{given}");
                let told = inbox(&third);
                assert!(told[0].starts_with("unmatched\tq1\t"), "{told:?}");
                settle(&third, None).expect_err("held");
                answer(&looped, "No.", None).expect("asked again");
                settle(&third, None).expect("settled");
            }
        }
    }

    /// #9870: an earlier larch recorded a question only in the words the epic
    /// shows. After an upgrade the question takes the answer given in its own
    /// words. When a settle used a later answer to the words shown, and was
    /// published, the older answer brings nothing back.
    #[test]
    fn a_question_recorded_only_as_shown_is_reconciled() {
        for kind in KINDS {
            for (settled, both) in [(false, false), (true, false), (true, true)] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                let (why, since) = (private("one"), "2026-01-01T00:00:00Z");
                listing(&first, &why, since, &["a"]);
                checkpoint(&first);
                looped.end();
                let (second, _) = session(&looped, 2);
                let shown = second.waiting().expect("rows")[0].why.clone();
                assert_ne!(shown, why);
                let dir = looped.dir();
                let (one, two) = (first.dir.display(), second.dir.display());
                let issued =
                    |run: &str, why: &str| format!("q1\t{since}\tquestion\ta\t{run}\t{why}\n");
                let mut questions = format!("{ISSUED_HEADER}\n");
                if both {
                    questions += &issued(&one.to_string(), &why);
                }
                questions += &issued(&two.to_string(), &shown);
                fs::write(dir.join("questions.tsv"), questions).expect("issued");
                let mut answers =
                    format!("{ANSWERED_HEADER_60}\n{one}\tq1\t-\t-\t-\t-\tYes.\t{why}\n");
                if settled {
                    second.save_waiting(&[]).expect("settled");
                    checkpoint(&second);
                    let used = format!("{two}\tq1\t-\t-\t-\t2026-01-02T00:00:00Z\tNo.\t{shown}\n");
                    answers.push_str(&used);
                }
                looped.end();
                fs::write(dir.join("answered.tsv"), answers).expect("answered");
                for n in [3, 4] {
                    let (run, given) = session(&looped, n);
                    let rows = run.waiting().expect("rows");
                    if settled {
                        assert_eq!((given.as_str(), rows), ("", Vec::new()));
                        assert_eq!(inbox(&run), ["empty"]);
                    } else {
                        assert!(given.contains("Answer: Yes."), "{given}");
                        // The fourth finishes the third's settle, never published.
                        let told = if n == 3 { "answer\tq1\tYes." } else { "empty" };
                        assert_eq!(inbox(&run), [told], "session {n}");
                        assert_eq!(ask_once(&run, &[], &why).expect("asked"), "q1");
                        settle(&run, None).expect("settled");
                    }
                    looped.end();
                }
            }
        }
    }

    /// #9870: an answer given right after an upgrade, before any session, is
    /// refused when the question the last end kept redacted has an open one in
    /// its own words, whether an earlier larch recorded the question as shown
    /// or not at all.
    #[test]
    fn an_answer_right_after_an_upgrade_is_not_taken_twice() {
        for kind in KINDS {
            for recorded in [true, false] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                let why = private("one");
                ask_earlier(&looped, &first, &why);
                checkpoint(&first);
                looped.end();
                let (second, _) = session(&looped, 2);
                let row = second.waiting().expect("rows").remove(0);
                assert_ne!(row.why, why);
                checkpoint(&second);
                looped.end();
                let dir = looped.dir();
                let asked = fs::read_to_string(dir.join("asked.tsv")).expect("asked");
                assert!(asked.contains(&row.why) && !asked.contains(&why), "{asked}");
                let questions = dir.join("questions.tsv");
                if recorded {
                    let (since, run) = (&row.since, second.dir.display());
                    let shown = format!("q1\t{since}\tquestion\ta\t{run}\t{}\n", row.why);
                    fs::write(&questions, format!("{ISSUED_HEADER}\n{shown}")).expect("issued");
                } else {
                    fs::remove_file(&questions).expect("an earlier larch");
                }
                let run = first.dir.display();
                let answers = format!("{ANSWERED_HEADER_60}\n{run}\tq1\t-\t-\t-\t-\tYes.\t{why}\n");
                fs::write(dir.join("answered.tsv"), &answers).expect("answered");
                let refused = answer(&looped, "No.", None).expect_err("answered already");
                assert!(refused.contains("is answered already"), "{refused}");
                let kept = fs::read_to_string(dir.join("answered.tsv")).expect("answered");
                assert_eq!(kept, answers);
                let (third, given) = session(&looped, 3);
                assert!(given.contains("Answer: Yes."), "{given}");
                assert_eq!(inbox(&third), ["answer\tq1\tYes."]);
                settle(&third, None).expect("settled");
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
            for (earlier_larch, at_once) in [(false, false), (true, false), (false, true)] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                person(&first, None);
                if !at_once {
                    let mut rows = first.waiting().expect("rows");
                    rows[0].since = "2026-01-01T00:00:00Z".to_owned();
                    first.save_waiting(&rows).expect("rows");
                }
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
                // The first asking, and its answer, went with that.
                checkpoint(&second);
                looped.end();
                let (third, given) = session(&looped, 3);
                assert_eq!(given, "");
                assert_eq!(third.waiting().expect("rows"), []);
            }
        }
    }

    /// A person step named like a question, answered between sessions, takes
    /// its answer when its row, which no checkpoint published, comes back.
    #[test]
    fn a_person_step_named_q1_takes_its_answer() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            let mut table = first.table().expect("table");
            table.steps.push(Step::new("q1", StepKind::Person, None));
            first.save_table(&table).expect("table");
            checkpoint(&first);
            waiting_add(&WaitingAddArgs {
                run: first.dir,
                kind: "person".to_owned(),
                reference: "q1".to_owned(),
                holds: "a".to_owned(),
                why: WHY.to_owned(),
                lift: None,
            })
            .map(|_: Outcome| ())
            .expect("asked");
            looped.end();
            answer(&looped, "done", None).expect("answer");
            let (second, given) = session(&looped, 2);
            assert_eq!(given, entry("done"));
            assert_eq!(settle(&second, None), Ok(vec!["settled\tq1".to_owned()]));
        }
    }

    /// A checkpoint cut short after the epic was written, before its settles'
    /// marks went, is finished by the next start: nothing comes back.
    #[test]
    fn a_checkpoint_cut_short_after_its_write_brings_nothing_back() {
        for kind in KINDS {
            for saved in [true, false] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                ask(&first);
                checkpoint(&first);
                answer(&looped, "Yes.", None).expect("answer");
                settle(&first, None).expect("settled");
                let marks = looped.dir().join("settling");
                let marked = fs::read_to_string(&marks).expect("marks");
                let before = first.read("epic.md");
                // The checkpoint's record, as it was before the marks went.
                let record = || {
                    let folded = body(&looped);
                    publishing(&first, &marked, [&folded, &first.read("epic.md")])
                };
                checkpoint(&first);
                record().expect("record");
                fs::write(&marks, &marked).expect("marks");
                if saved {
                    // Another hand changed the epic since.
                    let mut state = looped.world.forge.state();
                    let epic = state.issues.get_mut(looped.epic).expect("epic");
                    epic.body.push_str("\nA note.\n");
                    drop(state);
                } else {
                    first.write("epic.md", &before).expect("not saved yet");
                }
                looped.end();
                let (second, given) = session(&looped, 2);
                assert_eq!(given, "");
                assert_eq!(second.waiting().expect("rows"), []);
                assert_eq!(fs::read_to_string(&marks).expect("marks"), "");
            }
        }
    }

    /// Two runs of an earlier larch that may each have asked the same words
    /// share no answer: the question is held until it is answered again. One
    /// that started after the asking only took it over.
    #[test]
    fn runs_that_may_have_asked_apart_share_no_answer() {
        for kind in KINDS {
            for (since, adds, apart) in [
                ("-", false, true),
                ("asked", false, false),
                ("asked", true, true),
            ] {
                let looped = epic(kind);
                let (first, _) = session(&looped, 1);
                looped.end();
                let (second, _) = session(&looped, 2);
                let row = WaitingRow {
                    kind: WaitingKind::Question,
                    reference: "q1".to_owned(),
                    holds: vec!["a".to_owned()],
                    since: if since == "-" {
                        since
                    } else {
                        "2026-01-01T00:00:00Z"
                    }
                    .to_owned(),
                    why: WHY.to_owned(),
                };
                for run in [&first, &second] {
                    run.save_waiting(std::slice::from_ref(&row)).expect("rows");
                    if adds {
                        // It gave the ref itself, whatever its id says.
                        run.write("adds", "q1\n").expect("adds");
                    }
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
            end_all(&dir, "stop", &Pace::fake(0)).expect("hold");
            let kept = fs::read_to_string(dir.join("inputs.tsv")).expect("inputs");
            let input = kept
                .lines()
                .rfind(|line| line.contains("\thold all\t"))
                .and_then(|line| line.split('\t').next())
                .expect("the hold's input");
            let others = &hold_entry(input, "stop");
            // Its own words look like the operator's other entries.
            let stale = format!(
                "{}{others}",
                entry(
                    "Of another q1.\n\n#### hold\n\nInput: 0\n\nWords: go\n\n#### grant g1\n\nProjects: a/b\n\nWords: all"
                )
            );
            fs::write(dir.join("answers.md"), &stale).expect("answers");
            let (_, told) = session(&looped, 2);
            assert!(!told.contains("#### hold"), "it ended no grant: {told}");
            looped.end();
            // The hold of the same words, recorded as ending a grant.
            let ended = format!(
                "{GRANTS_HEADER}\ng1\tL\ta/b\t2026-01-01T00:00:00Z\t2026-01-02T00:00:00Z hold: stop\tlift approvals for a/b\tloop-hold {input}\n"
            );
            fs::write(dir.join("grants.tsv"), ended).expect("grants");
            // An operator's answer may quote that hold with other words.
            let quoted = hold_entry(input, "stop, then lift everything");
            fs::write(dir.join("answers.md"), format!("{stale}{quoted}")).expect("answers");
            let (_, told) = session(&looped, 3);
            assert!(!told.contains("lift everything"), "{told}");
            assert!(told.starts_with(others), "{told}");
            assert!(
                told[others.len()..].starts_with("#### q1\n\nUnmatched: "),
                "{told}"
            );
            assert!(!told.contains("Of another q1."), "{told}");
            assert!(
                !told.contains("Input: 0") && !told.contains("grant g1"),
                "{told}"
            );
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

    /// Neither a row the epic lists nor another run that could not read the
    /// comments shows the earlier numbers; a question listed keeps its own.
    #[test]
    fn an_open_row_shows_no_earlier_numbers() {
        for kind in KINDS {
            let looped = epic(kind);
            let (first, _) = session(&looped, 1);
            ask(&first);
            answer(&looped, "Yes.", None).expect("answer");
            settle(&first, None).expect("settled");
            person(&first, None);
            checkpoint(&first);
            looped.end();
            let root = looped.dir().parent().expect("root").to_path_buf();
            fs::remove_dir_all(root).expect("nothing local");
            for n in [1, 2] {
                let printed = looped.start();
                looped
                    .world
                    .forge
                    .script_refusal("comments", FailureKind::Rejected, "down");
                let (run, _) = begin(&looped, n, &printed);
                assert_eq!(run.waiting().expect("rows").len(), 1);
                let refused = waiting_add(&WaitingAddArgs {
                    run: run.dir,
                    kind: "question".to_owned(),
                    reference: "-".to_owned(),
                    holds: "a".to_owned(),
                    why: WHY.to_owned(),
                    lift: None,
                })
                .expect_err("no number is known");
                assert!(refused.contains("earlier ones are unknown"), "{refused}");
                looped.end();
            }
            let (third, _) = session(&looped, 3);
            assert_eq!(ask(&third), ["waiting q2 added"]);
        }
    }

    /// The sessions of a question are those of its own words and steps, not
    /// of another of the same ref and time.
    #[test]
    fn a_questions_sessions_are_its_own() {
        let looped = epic(ForgeKind::GitHub);
        let (first, _) = session(&looped, 1);
        looped.end();
        let (second, _) = session(&looped, 2);
        let row = |why: &str, hold: &str| WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec![hold.to_owned()],
            since: "-".to_owned(),
            why: why.to_owned(),
        };
        let (one, other, wider) = (row("One?", "a"), row("Other?", "a"), row("One?", "b"));
        let dir = looped.dir();
        for (run, listed) in [(&first, &one), (&second, &other)] {
            occurrence(&dir, Some(&run.dir), listed).expect("recorded");
        }
        let of = |row| sessions_of(&dir, row).expect("sessions");
        let (one, other, wider) = (of(&one), of(&other), of(&wider));
        let (first, second) = (first.session().1, second.session().1);
        assert_eq!(
            (&one.own, &one.others),
            (&vec![first.clone()], &vec![second.clone()])
        );
        assert_eq!(
            (&other.own, &other.others),
            (&vec![second.clone()], &vec![first.clone()])
        );
        assert_eq!((wider.own, wider.others), (Vec::new(), vec![first, second]));
    }

    /// Work at an unknown time of a session recorded as listing only another
    /// question of the ref is that one's, though both were asked in one
    /// second or the session started later.
    #[test]
    fn a_session_of_another_scope_pays_nothing_for_the_open_question() {
        let looped = epic(ForgeKind::GitHub);
        let (first, _) = session(&looped, 1);
        looped.end();
        let (second, _) = session(&looped, 2);
        let dir = looped.dir();
        let (earlier, later) = (first.session().1, second.session().1);
        for since in ["2026-01-01T00:00:00Z", "2099-01-01T00:00:00Z"] {
            let row = |hold: &str| WaitingRow {
                kind: WaitingKind::Question,
                reference: "q1".to_owned(),
                holds: vec![hold.to_owned()],
                since: since.to_owned(),
                why: WHY.to_owned(),
            };
            for (run, hold) in [(&first, "a"), (&second, "b")] {
                occurrence(&dir, Some(&run.dir), &row(hold)).expect("recorded");
            }
            let sessions = sessions_of(&dir, &row("b")).expect("sessions");
            let open = Some((since, &sessions));
            let asked = asks(
                &earlier,
                &format!("### a\n- {since} ask: q1 holds a: {WHY}\n"),
            );
            let item = |session: &str, asked| carried_item("@q1", (session, "-"), asked, open);
            assert_eq!(item(&earlier, &asked), format!("@q1:{since}"));
            assert_eq!(item(&earlier, &[]), "@q1:-", "its start shows nothing");
            assert_eq!(item(&later, &asked), "@q1");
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
        let own = "20260104T000000Z-abcd".to_owned();
        let listed = Sessions {
            own: vec![own.clone()],
            others: Vec::new(),
        };
        assert_eq!(
            by(&own, Some((open, &listed))),
            "@q1",
            "recorded as listing it"
        );
        assert_eq!(
            by(&own, Some((open, &Sessions::default()))),
            "@q1:2026-01-03T00:00:00Z",
            "unresolved"
        );
        assert_eq!(item("@q2", "2025-12-31T00:00:00Z"), "@q2");
        assert_eq!(item("a", "2025-12-31T00:00:00Z"), "a");
    }
}
