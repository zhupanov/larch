//! The operator's lift of one PR (#9202), on both fake forges: a question
//! bound to an agreed PR's head, its `lift` or `hold` answer, the settle
//! that writes the run's `lifts`, and a question restored in a later
//! session; protocol 1 deciding as before.
#[cfg(test)]
mod lifts_tests {
    use super::super::{
        World, block_on,
        limited_run::limited_run_tests::checkpoint,
        lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        Outcome, Run, WaitingAddArgs, WaitingSettleArgs,
        binding::Pace,
        checkpoint::check_waiting,
        granting::give,
        looping::record_answer,
        operator_answers::settle_question,
        steps::{settle_two, waiting_add, waiting_settle},
        waitlist,
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, ForgeKind, Mergeability},
        operator_answers::{ANSWERED_HEADER_60, BOUND, BOUND_HEADER},
        table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow},
    };
    use larch_test_support::CallHook;
    use std::{
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const CONTINUATION: &str =
        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

    fn head(letter: char) -> String {
        letter.to_string().repeat(40)
    }

    fn pr(kind: ForgeKind, number: u32) -> String {
        let n = names(kind);
        format!("{}{}{number}", n.app, n.change)
    }

    /// `s1` agreed with PR 5 at `at`, `s2` in review with PR 6, `s3` agreed
    /// with PR 5 too (a stack sharing it would hold it twice).
    fn table(run: &Path, kind: ForgeKind, at: &str) {
        let n = names(kind);
        let mut steps = Vec::new();
        for (name, state, number) in [
            ("s1", StepState::Agreed, 5),
            ("s2", StepState::Review, 6),
            ("s3", StepState::Agreed, 5),
        ] {
            let mut step = Step::new(name, StepKind::Issue, Some(&format!("{}#2", n.app)));
            step.state = state;
            step.mr = vec![pr(kind, number)];
            step.head = vec![at.to_owned()];
            steps.push(step);
        }
        Run::open(run)
            .expect("run")
            .save_table(&StateTable::new(steps))
            .expect("table");
    }

    fn file(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_default()
    }

    fn add(
        run: &Path,
        reference: &str,
        holds: &str,
        why: &str,
        lift: Option<&str>,
    ) -> Result<Outcome, String> {
        waiting_add(&WaitingAddArgs {
            run: run.to_path_buf(),
            kind: "question".to_owned(),
            reference: reference.to_owned(),
            holds: holds.to_owned(),
            why: why.to_owned(),
            lift: lift.map(str::to_owned),
        })
    }

    fn settle(run: &Path, reference: &str, lift: Option<&str>) -> Result<Vec<String>, String> {
        waiting_settle(&WaitingSettleArgs {
            run: run.to_path_buf(),
            reference: reference.to_owned(),
            answer: None,
            lift: lift.map(str::to_owned),
            withdrawn: None,
        })
        .map(|outcome| outcome.lines)
    }

    fn grant(looped: &Loop, reference: &str, words: &str, given: &str) -> Vec<String> {
        record_answer(&looped.dir(), reference, words, Some(given), &Pace::fake(0)).expect("answer")
    }

    /// A running session's run, `s1` agreed at `a…`.
    fn running(kind: ForgeKind) -> (Loop, PathBuf) {
        let looped = Loop::new(kind);
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        table(&run, kind, &head('a'));
        (looped, run)
    }

    fn bound_why(kind: ForgeKind, at: &str) -> String {
        format!("Lift it? (lift {} at {at})", pr(kind, 5))
    }

    /// Acceptance 1: an add with `--lift` on an agreed step writes the why
    /// suffix, `<run>/bound` and `bound.tsv`; it is refused for a step not
    /// agreed, a step it does not hold, and another kind; a retried add
    /// that failed after its row writes only the missing binding.
    #[test]
    fn an_add_binds_the_question_to_the_agreed_head() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let five = pr(kind, 5);
            let six = pr(kind, 6);
            assert!(
                add(&run, "-", "s2", "Lift it?", Some(&six)).is_err(),
                "not agreed"
            );
            assert!(
                add(&run, "-", "s2", "Lift it?", Some(&five)).is_err(),
                "not held"
            );
            assert!(
                waiting_add(&WaitingAddArgs {
                    run: run.clone(),
                    kind: "approval".to_owned(),
                    reference: five.clone(),
                    holds: "s1".to_owned(),
                    why: "review".to_owned(),
                    lift: Some(five.clone()),
                })
                .is_err(),
                "an approval row binds nothing"
            );
            assert!(!run.join("bound").exists());
            assert_eq!(
                lines(add(&run, "-", "s1", "Lift it?", Some(&five))),
                ["waiting q1 added"]
            );
            let why = bound_why(kind, &head('a'));
            assert!(file(&run.join("waiting.tsv")).ends_with(&format!("\t{why}\n")));
            let own = format!("q1\t{five}\t{}\n", head('a'));
            assert_eq!(file(&run.join("bound")), own);
            let shown = run.display().to_string();
            let row = format!("{shown}\tq1\t{five}\t{}\t{why}\t-\n", head('a'));
            assert_eq!(
                file(&looped.dir().join(BOUND)),
                format!("{BOUND_HEADER}\n{row}")
            );
            // The add failed after its row: the retry writes only what is missing.
            fs::remove_file(looped.dir().join(BOUND)).expect("lose the loop's binding");
            assert_eq!(
                lines(add(&run, "q1", "s1", "Lift it?", Some(&five))),
                ["waiting question q1 s1"]
            );
            assert_eq!(file(&run.join("bound")), own);
            assert_eq!(
                file(&looped.dir().join(BOUND)),
                format!("{BOUND_HEADER}\n{row}")
            );
            fs::write(run.join("bound"), "").expect("lose the run's binding");
            assert_eq!(
                lines(add(&run, "q1", "s1", "Lift it?", Some(&five))),
                ["waiting question q1 s1"]
            );
            assert_eq!(file(&run.join("bound")), own);
            assert_eq!(file(&looped.dir().join(BOUND)).lines().count(), 2);
        }
    }

    /// A `not carried` record names why only a question at its own `to`:
    /// one that ended at another head adds nothing to the why.
    #[test]
    fn a_carry_record_for_another_head_adds_no_reason() {
        for kind in KINDS {
            let (_looped, run) = running(kind);
            let five = pr(kind, 5);
            let dir = run.join("steps/s1");
            fs::create_dir_all(&dir).expect("step");
            fs::write(
                dir.join("carry-1.txt"),
                format!(
                    "carry {five} {} {}: not carried: the PR's own commits changed\n",
                    head('c'),
                    head('b')
                ),
            )
            .expect("record");
            assert_eq!(
                lines(add(&run, "-", "s1", "Lift it?", Some(&five))),
                ["waiting q1 added"]
            );
            let why = bound_why(kind, &head('a'));
            assert!(file(&run.join("waiting.tsv")).ends_with(&format!("\t{why}\n")));
        }
    }

    /// Acceptance 1: a run with no loop binds nothing.
    #[test]
    fn an_add_with_no_loop_binds_nothing() {
        let looped = Loop::new(ForgeKind::GitHub);
        let run = looped.world.run.dir.clone();
        looped.world.run.write("protocol", "2\n").expect("protocol");
        table(&run, ForgeKind::GitHub, &head('a'));
        let five = pr(ForgeKind::GitHub, 5);
        assert!(add(&run, "-", "s1", "Lift it?", Some(&five)).is_err());
        assert!(
            !run.join("waiting.tsv").exists()
                || file(&run.join("waiting.tsv")).lines().count() <= 1
        );
        assert!(!run.join("bound").exists());
    }

    fn approval(run: &Path, five: &str, holds: &str) {
        let mut text = file(&run.join("waiting.tsv"));
        if text.is_empty() {
            text = "kind\tref\tholds\tsince\twhy\n".to_owned();
        }
        writeln!(
            text,
            "approval\t{five}\t{holds}\t2026-01-01T00:00:00Z\treview required"
        )
        .expect("approval line");
        fs::write(run.join("waiting.tsv"), text).expect("approval row");
    }

    /// Acceptance 3: a recorded lift at the current agreed head settles the
    /// question, releases its step alone from the PR's approval row, writes
    /// `lifts` and the log line, and marks the answer and binding used;
    /// settling twice grants once.
    #[test]
    fn a_recorded_lift_settles_and_lifts() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let five = pr(kind, 5);
            approval(&run, &five, "s1,s3");
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            assert_eq!(
                grant(&looped, "q1", "Lift!", "lift"),
                [
                    "answered\tq1".to_owned(),
                    format!("lift\t{five}\t{}", head('a'))
                ]
            );
            assert_eq!(
                settle(&run, "q1", Some(&five)),
                Ok(vec![
                    "settled\tq1".to_owned(),
                    format!("released\t{five}\ts1"),
                    format!("lift\t{five}\t{}", head('a')),
                ])
            );
            assert_eq!(
                file(&run.join("lifts")),
                format!("{five}\t{}\tq1\n", head('a'))
            );
            let waiting = file(&run.join("waiting.tsv"));
            assert!(
                waiting.contains(&format!("approval\t{five}\ts3\t")),
                "{waiting}"
            );
            assert!(!waiting.contains("question\tq1"), "{waiting}");
            let log = file(&run.join("steps/s1/log.md"));
            assert!(
                log.ends_with(&format!(
                    " answer: q1 holds s1; lifts {five} at {}: Lift!\n",
                    head('a')
                )),
                "{log}"
            );
            let used = |name: &str, column: usize| -> String {
                file(&looped.dir().join(name))
                    .lines()
                    .nth(1)
                    .and_then(|line| line.split('\t').nth(column))
                    .unwrap_or_default()
                    .to_owned()
            };
            assert_ne!(used("answered.tsv", 5), "-");
            assert_ne!(used(BOUND, 5), "-");
            assert_eq!(
                settle(&run, "q1", Some(&five)),
                Err("`q1` is not on the waiting list".to_owned())
            );
            assert!(file(&run.join("parked")).contains("s1"));
        }
    }

    /// Acceptance 3: the release of the row's last step settles the row.
    #[test]
    fn a_lift_of_the_rows_last_step_settles_it() {
        let kind = ForgeKind::GitLab;
        let (looped, run) = running(kind);
        let five = pr(kind, 5);
        approval(&run, &five, "s1");
        add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
        grant(&looped, "q1", "lift", "lift");
        let settled = settle(&run, "q1", Some(&five)).expect("settled");
        assert_eq!(settled[1], format!("settled\t{five}"));
        assert!(!file(&run.join("waiting.tsv")).contains(&five));
    }

    fn assert_refused(run: &Path, reference: &str, five: &str, why: &str) {
        let before = file(&run.join("waiting.tsv"));
        let error = settle(run, reference, Some(five)).expect_err(why);
        assert!(error.contains("nothing settled"), "{why}: {error}");
        assert_eq!(file(&run.join("waiting.tsv")), before, "{why}");
        assert!(!run.join("lifts").exists(), "{why}");
    }

    /// Acceptance 3: refused on a hold, at a stale head, with no answer, for
    /// a reused ref asking another question, and for an answer whose `pr` or
    /// `head` is not the binding's; each writes nothing.
    #[test]
    fn a_settle_without_a_recorded_lift_is_refused() {
        for kind in KINDS {
            let five = pr(kind, 5);
            // A hold.
            let (looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "Lift only after I confirm", "lift");
            assert_refused(&run, "q1", &five, "a hold");
            // No answer.
            let (_looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            assert_refused(&run, "q1", &five, "no answer");
            // A stale head: s1 agreed again at b… after the binding.
            let (looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "lift", "lift");
            table(&run, kind, &head('b'));
            assert_refused(&run, "q1", &five, "a stale head");
            // The answer names another head than the binding's.
            let (looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "lift", "lift");
            let answered = looped.dir().join("answered.tsv");
            let text = file(&answered).replace(&head('a'), &head('c'));
            fs::write(&answered, text).expect("tamper");
            assert_refused(&run, "q1", &five, "another head");
            // Another PR than the binding's.
            let (looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "lift", "lift");
            let mut state = Run::open(&run).expect("run").table().expect("table");
            state.steps[0].mr.push(pr(kind, 7));
            state.steps[0].head.push(head('a'));
            Run::open(&run)
                .expect("run")
                .save_table(&state)
                .expect("save");
            assert_refused(&run, "q1", &pr(kind, 7), "another PR");
            // A reused ref asking another question finds no answer.
            let (looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "lift", "lift");
            let waiting = run.join("waiting.tsv");
            let text = file(&waiting).replace("Lift it?", "Lift that?");
            fs::write(&waiting, text).expect("reuse");
            assert_refused(&run, "q1", &five, "a reused ref");
        }
    }

    /// #9523: a row that says `lift` of an answer that holds is malformed, so
    /// the settle fails on it and writes nothing.
    #[test]
    fn a_hold_recorded_as_a_lift_settles_nothing() {
        for kind in KINDS {
            let five = pr(kind, 5);
            let (looped, run) = running(kind);
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "not yet", "lift");
            let answered = looped.dir().join("answered.tsv");
            let text = file(&answered).replace("\thold\t", "\tlift\t");
            assert!(text.contains("\tlift\t"), "{text}");
            fs::write(&answered, &text).expect("tamper");
            let before = file(&run.join("waiting.tsv"));
            let error = settle(&run, "q1", Some(&five)).expect_err("contradictory");
            assert!(error.contains("answered.tsv: line 2"), "{error}");
            assert_eq!(file(&run.join("waiting.tsv")), before);
            assert_eq!(file(&answered), text);
            assert!(!run.join("lifts").exists());
        }
    }

    /// Acceptance 3: with no loop there is no lift of one PR.
    #[test]
    fn a_settle_with_no_loop_is_refused() {
        let looped = Loop::new(ForgeKind::GitHub);
        let run = looped.world.run.dir.clone();
        looped.world.run.write("protocol", "2\n").expect("protocol");
        table(&run, ForgeKind::GitHub, &head('a'));
        let why = bound_why(ForgeKind::GitHub, &head('a'));
        fs::write(
            run.join("waiting.tsv"),
            format!(
                "kind\tref\tholds\tsince\twhy\nquestion\tq1\ts1\t2026-01-01T00:00:00Z\t{why}\n"
            ),
        )
        .expect("waiting");
        assert_refused(&run, "q1", &pr(ForgeKind::GitHub, 5), "no loop");
    }

    /// Acceptance 4: a question restored in a later session settles on the
    /// answer recorded between sessions.
    #[test]
    fn a_restored_question_settles_on_the_answer_between_sessions() {
        for kind in KINDS {
            let (looped, first) = running(kind);
            let five = pr(kind, 5);
            add(&first, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            let continuation = first.join("continue.md");
            fs::write(&continuation, CONTINUATION).expect("continuation");
            looped.hand_back(
                1,
                "next",
                &first,
                &continuation.display().to_string(),
                "none",
            );
            looped.end();
            assert_eq!(
                grant(&looped, "q1", "LIFT.", "lift"),
                [
                    "answered\tq1".to_owned(),
                    format!("lift\t{five}\t{}", head('a'))
                ]
            );
            let id = value(&looped.start(), "id").to_owned();
            let second = looped.run(2, &id);
            table(&second, kind, &head('a'));
            fs::copy(first.join("waiting.tsv"), second.join("waiting.tsv")).expect("restored");
            assert_eq!(
                settle(&second, "q1", Some(&five)),
                Ok(vec![
                    "settled\tq1".to_owned(),
                    format!("lift\t{five}\t{}", head('a')),
                ])
            );
            assert_eq!(
                file(&second.join("lifts")),
                format!("{five}\t{}\tq1\n", head('a'))
            );
            assert!(!first.join("lifts").exists());
        }
    }

    /// Acceptance 7: under protocol 1, `waiting-add` and `waiting-settle`
    /// give version 58's lines and files, and refuse `--lift`.
    #[test]
    fn protocol_one_adds_and_settles_as_version_58() {
        let looped = Loop::new(ForgeKind::GitHub);
        let run = looped.world.run.dir.clone();
        table(&run, ForgeKind::GitHub, &head('a'));
        let five = pr(ForgeKind::GitHub, 5);
        assert!(add(&run, "", "s1", "Lift it?", Some(&five)).is_err());
        assert!(!run.join("waiting.tsv").exists());
        assert_eq!(
            lines(add(&run, "", "s1", "Which way?", None)),
            ["waiting q1 added"]
        );
        assert_eq!(
            file(&run.join("waiting.tsv")).lines().nth(1).map(|line| {
                let cells: Vec<&str> = line.split('\t').collect();
                (
                    cells[0].to_owned(),
                    cells[1].to_owned(),
                    cells[4].to_owned(),
                )
            }),
            Some((
                "question".to_owned(),
                "q1".to_owned(),
                "Which way?".to_owned()
            ))
        );
        assert!(settle(&run, "q1", Some(&five)).is_err());
        assert!(!run.join("lifts").exists());
        assert!(!run.join("bound").exists());
        assert_eq!(
            lines(waiting_settle(&WaitingSettleArgs {
                run: run.clone(),
                reference: "q1".to_owned(),
                answer: Some("go".to_owned()),
                lift: None,
                withdrawn: None,
            })),
            ["settled q1"]
        );
        assert!(file(&run.join("steps/s1/log.md")).ends_with(" answer: q1: go\n"));
    }

    /// Acceptance 2 of #9773: a normal approval at the bound head, or a
    /// merge, retires the PR's lift question alone, taking no lift; an owed,
    /// unread or stale approval, or a recorded answer, leaves it.
    #[test]
    fn a_normal_approval_retires_the_lift_question() {
        for kind in KINDS {
            for merged in [false, true] {
                let (looped, run) = running(kind);
                let five = pr(kind, 5);
                let world = World::new(kind, names(kind).epic);
                world.forge.add_change(&five, "b", &head('a'));
                let check = || {
                    let run = Run::open(&run).expect("run");
                    block_on(check_waiting(world.dyn_forge(), &run)).expect("check")
                };
                add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
                add(&run, "-", "s1", "Other?", None).expect("other");
                let kept = ["waitlist 2 q1,q2".to_owned()];
                let set = |head: String, state, owed| {
                    let mut forge = world.forge.state();
                    let change = forge.changes.get_mut(&five).expect("change");
                    change.head = head;
                    change.state = state;
                    change.mergeable = Mergeability::Clean;
                    forge.owed.insert(five.clone(), owed);
                };
                set(head('a'), ChangeState::Open, true);
                assert_eq!(check(), kept);
                set(head('b'), ChangeState::Open, false);
                assert_eq!(check(), kept);
                set(head('a'), ChangeState::Open, false);
                let failing = || "approval_owed".to_owned();
                world.forge.state().failing.insert(failing());
                assert_eq!(check(), kept);
                world.forge.state().failing.remove(&failing());

                let how = if merged { "merged" } else { "approved" };
                if merged {
                    set(head('a'), ChangeState::Merged, false);
                }
                let gone = format!("settled question q1 {how} s1");
                assert_eq!(check(), [gone, "waitlist 1 q2".to_owned()]);
                assert_eq!(check(), ["waitlist 1 q2".to_owned()]);
                let log = file(&run.join("steps/s1/log.md"));
                let note = format!("q1 retired: {five} at {} {how}; no lift", head('a'));
                assert_eq!(log.matches(&note).count(), 1, "{log}");
                assert!(!run.join("lifts").exists());
                assert!(!file(&looped.dir().join(BOUND)).trim_end().ends_with("\t-"));
                record_answer(&looped.dir(), "q1", "lift", Some("lift"), &Pace::fake(0))
                    .expect_err("late");
                settle(&run, "q1", Some(&five)).expect_err("retired");
            }

            // The operator's recorded word is the session's to act on.
            let (looped, run) = running(kind);
            let five = pr(kind, 5);
            let world = World::new(kind, names(kind).epic);
            world.forge.add_change(&five, "b", &head('a'));
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "Wait.", "hold");
            world
                .forge
                .state()
                .changes
                .get_mut(&five)
                .expect("change")
                .state = ChangeState::Merged;
            let run = Run::open(&run).expect("run");
            let printed = block_on(check_waiting(world.dyn_forge(), &run)).expect("check");
            assert_eq!(printed, ["waitlist 1 q1"]);
        }
    }

    /// #9773: an approval row releases only the steps agreed at the PR's own
    /// head, and only on an established approval, however clean the PR; the
    /// step's lift question goes with it, an unrelated question stays.
    #[test]
    fn an_approval_releases_only_the_steps_agreed_at_its_head() {
        for kind in KINDS {
            let (_looped, run) = running(kind);
            let five = pr(kind, 5);
            let world = World::new(kind, names(kind).epic);
            world.forge.add_change(&five, "b", &head('a'));
            let opened = Run::open(&run).expect("run");
            let mut table = opened.table().expect("table");
            table.get_mut("s3").expect("s3").head = vec![head('b')];
            opened.save_table(&table).expect("s3 at another head");
            approval(&run, &five, "s1,s3");
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            add(&run, "-", "s1", "Other?", None).expect("other");
            let check = || block_on(check_waiting(world.dyn_forge(), &opened)).expect("check");
            let kept = [format!("waitlist 3 {five},q1,q2")];
            world.forge.state().owed.insert(five.clone(), true);
            assert_eq!(check(), kept, "clean, and still owed");
            world.forge.state().owed.insert(five.clone(), false);
            let owed = || "approval_owed".to_owned();
            world.forge.state().failing.insert(owed());
            assert_eq!(check(), kept, "clean, and not known");
            world.forge.state().failing.remove(&owed());
            assert_eq!(
                check(),
                [
                    format!("released {five} s1"),
                    "settled question q1 approved s1".to_owned(),
                    format!("waitlist 2 {five},q2"),
                ]
            );
            assert_eq!(opened.waiting().expect("rows")[0].holds, ["s3"]);
        }
    }

    /// #9773: an approval read once the PR moved, or closed, says nothing of
    /// the head read before it.
    #[test]
    fn an_approval_at_a_head_that_moved_retires_nothing() {
        for kind in KINDS {
            for closed in [false, true] {
                let (_looped, run) = running(kind);
                let five = pr(kind, 5);
                let world = World::new(kind, names(kind).epic);
                world.forge.add_change(&five, "b", &head('a'));
                let move_on = || {
                    let (forge, pr) = (world.forge.clone(), five.clone());
                    let hook = CallHook(Box::new(move || {
                        let mut state = forge.state();
                        let change = state.changes.get_mut(&pr).expect("change");
                        if closed {
                            change.state = ChangeState::Closed;
                        } else {
                            change.head = head('b');
                        }
                        drop(state);
                    }));
                    let mut state = world.forge.state();
                    state.before.insert("approval_owed".to_owned(), hook);
                };
                let opened = Run::open(&run).expect("run");
                let check = || block_on(check_waiting(world.dyn_forge(), &opened)).expect("check");
                add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
                move_on();
                assert_eq!(check(), ["waitlist 1 q1"]);

                // Nor does it release the approval row.
                world.forge.add_change(&five, "b", &head('a'));
                fs::remove_file(run.join("waiting.tsv")).expect("no question");
                approval(&run, &five, "s1");
                move_on();
                assert_eq!(check(), [format!("waitlist 1 {five}")]);
            }
        }
    }

    /// #9773: a retirement stopped after it used the binding and logged, its
    /// row still listed, is finished by the next check, logged once.
    #[test]
    fn a_retirement_cut_short_is_finished() {
        for kind in KINDS {
            for logged in [false, true] {
                let (looped, run) = running(kind);
                let five = pr(kind, 5);
                let world = World::new(kind, names(kind).epic);
                world.forge.add_change(&five, "b", &head('a'));
                add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
                let opened = Run::open(&run).expect("run");
                let check = || block_on(check_waiting(world.dyn_forge(), &opened)).expect("check");
                let listed = file(&run.join("waiting.tsv"));
                let log = run.join("steps/s1/log.md");
                let asked = file(&log);
                check();
                assert!(!file(&looped.dir().join(BOUND)).trim_end().ends_with("\t-"));
                fs::write(run.join("waiting.tsv"), &listed).expect("still listed");
                if !logged {
                    fs::write(&log, asked).expect("not logged");
                }
                assert_eq!(
                    check(),
                    ["settled question q1 approved s1", "waitlist 0 -"].map(str::to_owned)
                );
                let text = file(&log);
                assert_eq!(text.matches(" note: q1 retired: ").count(), 1, "{text}");
                assert_eq!(text.matches(" answer: q1 holds s1").count(), 1, "{text}");
            }
        }
    }

    /// #9773: a settle cut short is made again with the same answer, and no
    /// answer is left for the next question once its row is gone.
    #[test]
    fn a_settle_cut_short_is_made_again_and_uses_its_answer_once() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let opened = Run::open(&run).expect("run");
            let mut table = opened.table().expect("table");
            table.steps.push(Step::new("p", StepKind::Person, None));
            opened.save_table(&table).expect("person");
            let ask = || {
                waiting_add(&WaitingAddArgs {
                    run: run.clone(),
                    kind: "person".to_owned(),
                    reference: "p".to_owned(),
                    holds: "s2".to_owned(),
                    why: "Sign it.".to_owned(),
                    lift: None,
                })
                .expect("asked");
            };
            ask();
            record_answer(&looped.dir(), "p", "not yet", None, &Pace::fake(0)).expect("answer");
            let row = opened.waiting().expect("rows")[0].clone();
            // Stopped between using the answer and dropping the row.
            let dir = looped.dir();
            let (pace, now) = (Pace::fake(0), "2026-01-01T00:00:00Z");
            settle_question(
                &pace,
                Some((&dir, &opened.dir)),
                &row,
                now,
                |answer, used| {
                    assert_eq!(answer, Some("not yet"));
                    used()?;
                    Err::<(), String>("cut".to_owned())
                },
            )
            .expect_err("cut short");
            assert!(!file(&dir.join("answered.tsv")).contains("\t-\tnot yet\t"));
            assert_eq!(settle(&run, "p", None), Ok(vec!["settled\tp".to_owned()]));
            // Asked again in the same words: the used answer settles nothing.
            ask();
            assert_eq!(opened.waiting().expect("rows")[0].holds, ["s2"]);
            settle(&run, "p", None).expect_err("no answer yet");

            // Stopped at its log line: the row and the open answer stay.
            add(&run, "-", "s1", "Which way?", None).expect("question");
            record_answer(&dir, "q1", "Left.", None, &Pace::fake(0)).expect("answer");
            let log = run.join("steps/s1/log.md");
            let asked = file(&log);
            fs::remove_file(&log).expect("log");
            fs::create_dir(&log).expect("no log to write");
            settle(&run, "q1", None).expect_err("cut short");
            assert_eq!(opened.waiting().expect("rows").len(), 2);
            fs::remove_dir(&log).expect("log");
            fs::write(&log, asked).expect("log");
            assert_eq!(settle(&run, "q1", None), Ok(vec!["settled\tq1".to_owned()]));
            assert_eq!(file(&log).matches(" answer: q1 holds s1: Left.").count(), 1);
        }
    }

    /// #9773: a settle stopped after its row left, before its mark did,
    /// gives nothing to the same words asked again in the same second.
    #[test]
    fn a_new_row_takes_no_answer_from_an_earlier_settle() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let (dir, opened) = (looped.dir(), Run::open(&run).expect("run"));
            let mut table = opened.table().expect("table");
            table.steps.push(Step::new("p", StepKind::Person, None));
            opened.save_table(&table).expect("person");
            let holds = ["s2".to_owned()];
            let ask = || {
                waitlist::add_row(&opened, WaitingKind::Person, "p", &holds, "Sign it.")
                    .expect("asked")
            };
            ask();
            record_answer(&dir, "p", "done", None, &Pace::fake(0)).expect("answer");
            let row = opened.waiting().expect("rows")[0].clone();
            let now = "2026-01-01T00:00:00Z";
            settle_question(
                &Pace::fake(0),
                Some((&dir, &opened.dir)),
                &row,
                now,
                |_, used| {
                    used()?;
                    opened.save_waiting(&[])?;
                    Err::<(), String>("cut".to_owned())
                },
            )
            .expect_err("cut short");
            assert!(file(&dir.join("settling")).starts_with("p\t"));
            ask();
            let mut rows = opened.waiting().expect("rows");
            rows[0].since.clone_from(&row.since);
            opened.save_waiting(&rows).expect("the same second");
            settle(&run, "p", None).expect_err("no answer yet");
            record_answer(&dir, "p", "not yet", None, &Pace::fake(0)).expect("a new answer");
            assert_eq!(settle(&run, "p", None), Ok(vec!["settled\tp".to_owned()]));
            let marks = file(&dir.join("settling"));
            assert_eq!(marks.matches("p\t").count(), 1, "until published: {marks}");
        }
    }

    /// #9773: while a settle that used its answer is unfinished, the asking
    /// takes no other answer, no lift and no retirement; a loop end carries
    /// the used words, and the retry finishes with them.
    #[test]
    fn an_unfinished_settle_keeps_its_answer() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let (dir, opened) = (looped.dir(), Run::open(&run).expect("run"));
            let five = pr(kind, 5);
            let world = World::new(kind, names(kind).epic);
            world.forge.add_change(&five, "b", &head('a'));
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            grant(&looped, "q1", "Not now.", "hold");
            let row = opened.waiting().expect("rows")[0].clone();
            let now = "2026-01-01T00:00:00Z";
            settle_question(
                &Pace::fake(0),
                Some((&dir, &opened.dir)),
                &row,
                now,
                |_, used| {
                    used()?;
                    Err::<(), String>("cut".to_owned())
                },
            )
            .expect_err("cut short");

            let recorded = file(&dir.join("answered.tsv"));
            let refuse = || {
                let why = record_answer(&dir, "q1", "lift", Some("lift"), &Pace::fake(0))
                    .expect_err("a second answer");
                assert!(why.starts_with("q1 is answered already"), "{why}");
                assert_eq!(file(&dir.join("answered.tsv")), recorded);
            };
            refuse();
            let why = settle(&run, "q1", Some(&five)).expect_err("no lift");
            assert!(why.contains("was cut short"), "{why}");
            let checked = block_on(check_waiting(world.dyn_forge(), &opened)).expect("check");
            assert_eq!(checked, ["waitlist 1 q1"]);

            let next = run.join("continuation.md");
            fs::write(&next, CONTINUATION).expect("continuation");
            looped.hand_back(1, "next", &run, &next.display().to_string(), "-");
            looped.end();
            assert_eq!(file(&dir.join("answers.md")).matches("Not now.").count(), 1);
            refuse();

            assert_eq!(settle(&run, "q1", None), Ok(vec!["settled\tq1".to_owned()]));
            let log = file(&run.join("steps/s1/log.md"));
            assert_eq!(log.matches(" answer: q1 ").count(), 1, "{log}");
            assert!(log.contains(" answer: q1 holds s1: Not now."), "{log}");
        }
    }

    /// #9782: a lift's settle stopped after any of its writes takes no other
    /// answer, of the operator's words or a standing grant, and run again
    /// writes only what is missing.
    #[test]
    fn a_lift_cut_short_after_any_write_takes_no_other_answer() {
        for kind in KINDS {
            for on_grant in [false, true] {
                for written in 0..=7 {
                    let (looped, run) = running(kind);
                    let (dir, five) = (looped.dir(), pr(kind, 5));
                    add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
                    if on_grant {
                        let app = names(kind).app;
                        let words = format!("lift approvals for {app}");
                        give(&dir, app, &words, &Pace::fake(0)).expect("grant");
                    } else {
                        grant(&looped, "q1", "lift", "lift");
                    }
                    // In the order the settle writes them.
                    let kept = if on_grant {
                        [
                            dir.join("settling"),
                            run.join("lifts"),
                            dir.join(BOUND),
                            dir.join("granted.tsv"),
                            run.join("steps/s1/log.md"),
                            run.join("parked"),
                            run.join("waiting.tsv"),
                        ]
                    } else {
                        [
                            dir.join("settling"),
                            run.join("lifts"),
                            run.join("steps/s1/log.md"),
                            run.join("parked"),
                            dir.join("answered.tsv"),
                            dir.join(BOUND),
                            run.join("waiting.tsv"),
                        ]
                    };
                    let before = kept.each_ref().map(|path| fs::read_to_string(path).ok());
                    settle(&run, "q1", Some(&five)).expect("lifted");
                    for (path, text) in kept.iter().zip(&before).skip(written) {
                        match text {
                            Some(text) => fs::write(path, text).expect("as before"),
                            None => fs::remove_file(path).expect("not there"),
                        }
                    }
                    if written == kept.len() {
                        settle(&run, "q1", Some(&five)).expect_err("settled");
                        continue;
                    }
                    // Nothing was begun for a grant before its mark.
                    if written > 0 || !on_grant {
                        for given in [None, Some("lift"), Some("hold")] {
                            let why = record_answer(&dir, "q1", "hold", given, &Pace::fake(0))
                                .expect_err("a second answer");
                            assert!(why.contains("answered already"), "{written}: {why}");
                        }
                    }
                    settle(&run, "q1", Some(&five))
                        .unwrap_or_else(|why| panic!("{on_grant} {written}: {why}"));
                    assert!(!file(&run.join("waiting.tsv")).contains("q1"));
                    assert_eq!(file(&run.join("lifts")).lines().count(), 1);
                    assert_one_ask_then_answer(&file(&run.join("steps/s1/log.md")));
                    let answers = file(&dir.join("answered.tsv")).lines().count();
                    assert_eq!(answers, if on_grant { 0 } else { 2 });
                    assert!(!file(&dir.join(BOUND)).trim_end().ends_with("\t-"));
                }
            }
        }
    }

    /// #9782: a settle on a standing grant stopped after any of its writes
    /// takes no answer once its session ended, and the next session lists the
    /// question again and finishes it, until a checkpoint publishes that. So
    /// it does after one that finished and was never published.
    #[test]
    fn a_grant_lift_cut_short_is_finished_by_the_next_session() {
        for kind in KINDS {
            for written in 1..=7 {
                let (looped, run) = running(kind);
                let (dir, five) = (looped.dir(), pr(kind, 5));
                add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
                let app = names(kind).app;
                let words = format!("lift approvals for {app}");
                give(&dir, app, &words, &Pace::fake(0)).expect("grant");
                let asked = Run::open(&run).expect("run").waiting().expect("rows");
                let kept = [
                    dir.join("settling"),
                    run.join("lifts"),
                    dir.join(BOUND),
                    dir.join("granted.tsv"),
                    run.join("steps/s1/log.md"),
                    run.join("parked"),
                    run.join("waiting.tsv"),
                ];
                let before = kept.each_ref().map(|path| fs::read_to_string(path).ok());
                settle(&run, "q1", Some(&five)).expect("lifted");
                for (path, text) in kept.iter().zip(&before).skip(written) {
                    match text {
                        Some(text) => fs::write(path, text).expect("as before"),
                        None => fs::remove_file(path).expect("not there"),
                    }
                }
                let next = run.join("continuation.md");
                fs::write(&next, CONTINUATION).expect("continuation");
                looped.hand_back(1, "next", &run, &next.display().to_string(), "-");
                looped.end();
                for given in [None, Some("lift"), Some("hold")] {
                    let why = record_answer(&dir, "q1", "hold", given, &Pace::fake(0))
                        .expect_err("a second answer");
                    let expected = if written < 7 {
                        "answered already"
                    } else {
                        "the last end asked no q1"
                    };
                    assert!(why.contains(expected), "{written}: {why}");
                }
                // An entry of no answer recorded is not called unmatched.
                let entry = "#### q1\n\nQuestion: Lift it?\n\nAnswer: lift\n\n";
                fs::write(dir.join("answers.md"), entry).expect("answers");
                let started = looped.start();
                assert_eq!(value(&started, "answers"), "none", "{written}");
                let second = looped.run(2, value(&started, "id"));
                table(&second, kind, &head('a'));
                let opened = Run::open(&second).expect("run");
                assert_eq!(opened.waiting().expect("rows"), asked, "{written}");
                let why = record_answer(&dir, "q1", "hold", None, &Pace::fake(0))
                    .expect_err("still a lift question");
                assert!(why.contains("is bound to"), "{written}: {why}");
                settle(&second, "q1", Some(&five)).unwrap_or_else(|why| panic!("{written}: {why}"));
                assert_eq!(opened.waiting().expect("rows"), []);
                assert_eq!(file(&second.join("lifts")).lines().count(), 1);
                checkpoint(&opened);
                assert_eq!(file(&dir.join("settling")), "", "{written}");
                looped.end();
                let id = value(&looped.start(), "id").to_owned();
                let third = Run::open(&looped.run(3, &id)).expect("run");
                assert_eq!(third.waiting().expect("rows"), [], "{written}");
            }
        }
    }

    /// A lift question listed again for a settle never published is retired
    /// when its PR merged, and once that is published it is not listed again.
    #[test]
    fn a_retired_lift_question_leaves_no_mark_of_an_earlier_session() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let (dir, five) = (looped.dir(), pr(kind, 5));
            add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
            let app = names(kind).app;
            let words = format!("lift approvals for {app}");
            give(&dir, app, &words, &Pace::fake(0)).expect("grant");
            settle(&run, "q1", Some(&five)).expect("lifted");
            looped.end();
            let id = value(&looped.start(), "id").to_owned();
            let second = looped.run(2, &id);
            table(&second, kind, &head('a'));
            let opened = Run::open(&second).expect("run");
            assert_eq!(opened.waiting().expect("rows").len(), 1);
            let world = &looped.world;
            world.forge.add_change(&five, "b", &head('a'));
            world
                .forge
                .state()
                .changes
                .get_mut(&five)
                .expect("change")
                .state = ChangeState::Merged;
            let printed = block_on(check_waiting(world.dyn_forge(), &opened)).expect("check");
            assert_eq!(printed, ["settled question q1 merged s1", "waitlist 0 -"]);
            checkpoint(&opened);
            assert_eq!(file(&dir.join("settling")), "");
        }
    }

    /// #9773: larch asking its question again while a settle that logged the
    /// answer is unfinished logs no second ask, and an ask its add left out is
    /// logged before the answer.
    #[test]
    fn a_question_asked_again_during_its_settle_is_logged_once() {
        for kind in KINDS {
            for asked in [true, false] {
                let (looped, run) = running(kind);
                let opened = Run::open(&run).expect("run");
                let holds = ["s1".to_owned()];
                let ask = || waitlist::ask_once(&opened, &holds, "Which way?").expect("asked");
                assert_eq!(ask(), "q1");
                record_answer(&looped.dir(), "q1", "Left.", None, &Pace::fake(0)).expect("answer");
                let log = run.join("steps/s1/log.md");
                if !asked {
                    // The add itself was cut short before its log line.
                    fs::remove_file(&log).expect("no ask");
                }
                // Stopped right after the answer's log line.
                let kept = [run.join("waiting.tsv"), looped.dir().join("answered.tsv")];
                let before = kept.each_ref().map(|path| file(path));
                settle(&run, "q1", None).expect("settled");
                for (path, text) in kept.iter().zip(&before) {
                    fs::write(path, text).expect("as before");
                }
                assert_eq!(ask(), "q1");
                assert_eq!(settle(&run, "q1", None), Ok(vec!["settled\tq1".to_owned()]));
                let text = file(&log);
                assert_one_ask_then_answer(&text);
            }
        }
    }

    /// `log` has one ask of `q1` and, after it, one answer.
    fn assert_one_ask_then_answer(log: &str) {
        let of_q1: Vec<&str> = log
            .lines()
            .filter_map(|line| {
                [" ask: q1 ", " answer: q1 "]
                    .into_iter()
                    .find(|part| line.contains(part))
            })
            .collect();
        assert_eq!(of_q1, [" ask: q1 ", " answer: q1 "], "{log}");
    }

    /// #9773: whatever settles a lift question, the ask that its add left out
    /// is logged first.
    #[test]
    fn every_settle_logs_a_missing_ask_before_its_answer() {
        for kind in KINDS {
            for how in ["lift", "grant", "approved", "withdrawn"] {
                let (looped, run) = running(kind);
                let opened = Run::open(&run).expect("run");
                let five = pr(kind, 5);
                add(&run, "-", "s1", "Lift it?", Some(&five)).expect("bound");
                let log = run.join("steps/s1/log.md");
                fs::remove_file(&log).expect("no ask");
                fs::remove_file(run.join("parked")).expect("not parked");
                match how {
                    "lift" => {
                        grant(&looped, "q1", "lift", "lift");
                        settle(&run, "q1", Some(&five)).expect("lifted");
                    }
                    "grant" => {
                        let app = names(kind).app;
                        let words = format!("lift approvals for {app}");
                        give(&looped.dir(), app, &words, &Pace::fake(0)).expect("grant");
                        settle(&run, "q1", Some(&five)).expect("granted");
                    }
                    "approved" => {
                        let world = World::new(kind, names(kind).epic);
                        world.forge.add_change(&five, "b", &head('a'));
                        let checked =
                            block_on(check_waiting(world.dyn_forge(), &opened)).expect("check");
                        assert_eq!(checked[0], "settled question q1 approved s1");
                    }
                    _ => {
                        settle_two(&opened, "q1", None, Some("moot"), &Pace::fake(0))
                            .expect("withdrawn");
                    }
                }
                assert_one_ask_then_answer(&file(&log));
                assert!(opened.waiting().expect("rows").is_empty(), "{how}");
                assert!(file(&run.join("parked")).contains("s1"), "{how}");
            }
        }
    }

    /// #9773: two runs of one loop, each under its own state lock, change the
    /// loop's marks at once: neither loses the other's.
    #[test]
    fn runs_of_one_loop_keep_each_others_marks() {
        const ROWS: usize = 40;
        let (looped, first) = running(ForgeKind::GitHub);
        let id = value(&looped.start(), "id").to_owned();
        let second = looped.run(2, &id);
        table(&second, ForgeKind::GitHub, &head('a'));
        assert_ne!(first, second);
        let dir = looped.dir();
        let since = "2026-01-01T00:00:00Z";
        let mut answered = format!("{ANSWERED_HEADER_60}\n");
        let mut marks = String::new();
        for n in 0..ROWS {
            writeln!(
                answered,
                "{}\ta{n}\t-\t-\t-\t-\tyes\tSign?",
                first.display()
            )
            .expect("answer");
            writeln!(marks, "b{n}\t{since}\tSign?\t{since}").expect("mark");
        }
        fs::write(dir.join("answered.tsv"), answered).expect("answers");
        fs::write(dir.join("settling"), marks).expect("marks");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for n in 0..ROWS {
                    let row = WaitingRow {
                        kind: WaitingKind::Person,
                        reference: format!("a{n}"),
                        holds: Vec::new(),
                        since: since.to_owned(),
                        why: "Sign?".to_owned(),
                    };
                    settle_question(
                        &Pace::fake(0),
                        Some((&dir, &first)),
                        &row,
                        since,
                        |_, used| {
                            used()?;
                            Err::<(), String>("cut".to_owned())
                        },
                    )
                    .expect_err("cut short");
                }
            });
            scope.spawn(|| {
                let run = Run::open(&second).expect("run");
                for n in 0..ROWS {
                    waitlist::add_row(&run, WaitingKind::Person, &format!("b{n}"), &[], "Sign?")
                        .expect("asked");
                }
            });
        });
        let left = file(&dir.join("settling"));
        let refs: Vec<&str> = left
            .lines()
            .filter_map(|line| line.split('\t').next())
            .collect();
        let expected: Vec<String> = (0..ROWS).map(|n| format!("a{n}")).collect();
        assert_eq!(refs, expected);
        assert!(!dir.join("settling.lock").exists());
    }

    /// #9773: a `settling` that can't be read stops no approval's settle,
    /// which has no mark there, and refuses a question's before any write.
    #[test]
    fn an_unreadable_settling_stops_only_a_settle_that_uses_it() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let (dir, five) = (looped.dir(), pr(kind, 5));
            add(&run, "-", "s1", "Which way?", None).expect("question");
            record_answer(&dir, "q1", "Left.", None, &Pace::fake(0)).expect("answer");
            approval(&run, &five, "s3");
            fs::create_dir(dir.join("settling")).expect("unreadable");
            assert_eq!(
                settle(&run, &five, None),
                Ok(vec![format!("settled\t{five}")])
            );
            let kept = ["waiting.tsv", "parked", "steps/s1/log.md"].map(|name| run.join(name));
            let before = kept.each_ref().map(|path| file(path));
            assert!(before[0].contains("q1") && !before[0].contains(&five));
            let opened = Run::open(&run).expect("run");
            for withdrawn in [None, Some("moot")] {
                let why = settle_two(&opened, "q1", None, withdrawn, &Pace::fake(0))
                    .expect_err("refused");
                assert!(why.contains("settling"), "{why}");
                assert_eq!(kept.each_ref().map(|path| file(path)), before);
            }
        }
    }
}
