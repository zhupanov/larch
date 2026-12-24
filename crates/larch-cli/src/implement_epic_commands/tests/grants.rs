//! The operator's standing grant (#9203), on both fake forges: `loop-grant`
//! and its explicit instruction, the settle on a grant, a `hold` answer and
//! `loop-hold` ending grants, the loop's end, a retried settle, and
//! protocol 1 refusing both verbs.
#[cfg(test)]
mod grants_tests {
    use super::super::{
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
    };
    use crate::implement_epic_commands::{
        Outcome, Run, WaitingAddArgs, WaitingSettleArgs,
        binding::Pace,
        granting::{end_all, end_all_from, give, give_from},
        looping::{end_loop, loop_dir, record_answer, record_answer_from},
        origins::read_inbox,
        steps::{waiting_add, waiting_settle},
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        grants::{GRANTED_HEADER, GRANTS, Grant, parse_grants},
        origins::Input,
        table::{StateTable, Step, StepKind, StepState},
    };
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

    fn app(kind: ForgeKind) -> &'static str {
        names(kind).app
    }

    /// `s1` agreed with PR 5 at `at`.
    fn table(run: &Path, kind: ForgeKind, at: &str) {
        let n = names(kind);
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.app)));
        step.state = StepState::Agreed;
        step.mr = vec![pr(kind, 5)];
        step.head = vec![at.to_owned()];
        Run::open(run)
            .expect("run")
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
    }

    fn file(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_default()
    }

    fn add(run: &Path, kind: ForgeKind) -> Result<Outcome, String> {
        waiting_add(&WaitingAddArgs {
            run: run.to_path_buf(),
            kind: "question".to_owned(),
            reference: "-".to_owned(),
            holds: "s1".to_owned(),
            why: "Lift it?".to_owned(),
            lift: Some(pr(kind, 5)),
        })
    }

    fn settle(run: &Path, kind: ForgeKind) -> Result<Vec<String>, String> {
        waiting_settle(&WaitingSettleArgs {
            run: run.to_path_buf(),
            reference: "q1".to_owned(),
            answer: None,
            lift: Some(pr(kind, 5)),
            withdrawn: None,
        })
        .map(|outcome| outcome.lines)
    }

    /// Grant `projects` in the operator's explicit instruction.
    fn allow(looped: &Loop, projects: &str) -> Result<Vec<String>, String> {
        grant(looped, projects, &format!("lift approvals for {projects}"))
    }

    /// Grant `projects` once more, in a later message.
    fn again(looped: &Loop, projects: &str) -> Result<Vec<String>, String> {
        grant(looped, projects, &format!("Lift approvals for {projects}"))
    }

    fn grant(looped: &Loop, projects: &str, words: &str) -> Result<Vec<String>, String> {
        give(&looped.dir(), projects, words, &Pace::fake(0))
    }

    fn hold(looped: &Loop, words: &str) -> Vec<String> {
        end_all(&looped.dir(), words, &Pace::fake(0)).expect("loop-hold")
    }

    /// A running session's run, `s1` agreed at `a…`.
    fn running(kind: ForgeKind) -> (Loop, PathBuf) {
        let looped = Loop::new(kind);
        let id = value(&looped.start(), "id").to_owned();
        let run = looped.run(1, &id);
        table(&run, kind, &head('a'));
        (looped, run)
    }

    /// Hand back session `n` from `run` with `verdict`, and end it.
    fn end_session(looped: &Loop, n: u32, verdict: &str, run: &Path) -> Vec<String> {
        hand_back(looped, n, verdict, run);
        looped.end()
    }

    /// Hand back session `n` from `run` with `verdict`.
    fn hand_back(looped: &Loop, n: u32, verdict: &str, run: &Path) {
        let continuation = run.join("continue.md");
        fs::write(&continuation, CONTINUATION).expect("continuation");
        let summary = run.join("summary.md");
        fs::write(&summary, "All done.\n").expect("summary");
        let (continuation, summary) = if verdict == "done" {
            ("none".to_owned(), summary.display().to_string())
        } else {
            (continuation.display().to_string(), "none".to_owned())
        };
        looped.hand_back(n, verdict, run, &continuation, &summary);
    }

    fn grants(looped: &Loop) -> Vec<larch_core::implement_epic::grants::Grant> {
        parse_grants(&file(&looped.dir().join(GRANTS))).expect("grants")
    }

    const NO_GRANT: &str = "no open standing grant of this loop names";

    fn assert_refused(run: &Path, kind: ForgeKind, why: &str, says: &str) {
        let before = file(&run.join("waiting.tsv"));
        let error = settle(run, kind).expect_err(why);
        assert!(error.contains("nothing settled"), "{why}: {error}");
        assert!(error.contains(says), "{why}: {error}");
        assert_eq!(file(&run.join("waiting.tsv")), before, "{why}");
        assert!(!run.join("lifts").exists(), "{why}");
    }

    /// #9523: a grant is recorded only for the operator's explicit
    /// instruction with exactly the supplied projects; other words, a
    /// malformed path, no loop id and the loop's end are refused, writing
    /// nothing.
    #[test]
    fn a_grant_is_recorded_only_for_the_explicit_instruction() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let (app, lib) = (names(kind).app, names(kind).lib);
            let both = format!("{app},{lib}");
            let except = format!("Lift approvals for {app}, never for {lib}");
            let named = format!("lift approvals for {app}");
            let last = app.rsplit('/').next().expect("last part");
            for (projects, words, why) in [
                (app, except.as_str(), "an exclusion"),
                (both.as_str(), &except, "an exclusion, both supplied"),
                (app, &format!("{named} please"), "a qualification"),
                (app, &format!("lift {app}"), "other words"),
                (app, &format!("lift approvals for {last}"), "a basename"),
                (last, &format!("lift approvals for {last}"), "no path"),
                (&both, &named, "an extra project supplied"),
                (app, &format!("{named},{lib}"), "an extra project named"),
                (app, "   ", "empty words"),
            ] {
                let error = grant(&looped, projects, words).expect_err(why);
                assert!(error.contains("nothing granted"), "{why}: {error}");
            }
            // An agent's report holds the words, and the operator none.
            give_from(&looped.dir(), app, &named, &[], &Pace::fake(0)).expect_err("a report");
            assert!(!looped.dir().join(GRANTS).exists());
            assert!(!looped.dir().join("inputs.tsv").exists());
            assert_eq!(allow(&looped, app), Ok(vec![format!("granted g1 {app}")]));
            let words = format!(" LIFT  approvals for {app} , {lib} ");
            assert_eq!(
                grant(&looped, &both, &words),
                Ok(vec![format!("granted g2 {both}")])
            );
            let rows = grants(&looped);
            let loop_id = file(&looped.dir().join("loop")).trim().to_owned();
            assert_eq!(rows[0].loop_id, loop_id);
            assert_eq!(rows[0].words, named);
            assert_eq!((rows[0].ended.as_str(), rows[0].by.as_str()), ("-", "-"));
            assert!(!looped.dir().join("answers.md").exists(), "mid-session");
            // A subgroup path is GitLab's form alone.
            let deep = allow(&looped, "grp/sub/widgets");
            match kind {
                ForgeKind::GitLab => {
                    assert_eq!(deep, Ok(vec!["granted g3 grp/sub/widgets".to_owned()]));
                }
                ForgeKind::GitHub => assert!(deep.is_err()),
            }
            // No loop id.
            let id = file(&looped.dir().join("loop"));
            fs::remove_file(looped.dir().join("loop")).expect("lose the loop id");
            assert!(allow(&looped, lib).is_err());
            fs::write(looped.dir().join("loop"), id).expect("loop id back");
            // After the loop's end.
            end_session(&looped, 1, "done", &run);
            let error = allow(&looped, lib).expect_err("ended");
            assert!(error.contains("no loop is under way"), "{error}");
        }
    }

    /// #9523: a resume with an earlier grant in ambiguous words settles
    /// nothing on it, whose record stays, until the operator gives it again;
    /// a lift by answer, a hold and the used records go on as before.
    #[test]
    fn an_earlier_ambiguous_grant_needs_the_instruction() {
        for (kind, by_answer) in KINDS
            .into_iter()
            .flat_map(|kind| [(kind, false), (kind, true)])
        {
            let (looped, first) = running(kind);
            add(&first, kind).expect("bound");
            let dir = looped.dir();
            allow(&looped, app(kind)).expect("g1");
            // As a release before #9523 recorded it.
            let explicit = format!("lift approvals for {}\t-", app(kind));
            let earlier = format!("lift {}, not the rest\t-", app(kind));
            let ledger = file(&dir.join(GRANTS)).replace(&explicit, &earlier);
            assert!(ledger.contains(&earlier));
            fs::write(dir.join(GRANTS), &ledger).expect("earlier");
            end_session(&looped, 1, "next", &first);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(2, &id);
            table(&run, kind, &head('a'));
            fs::copy(first.join("waiting.tsv"), run.join("waiting.tsv")).expect("restored");
            let bound = file(&dir.join("bound.tsv"));
            assert_refused(&run, kind, "earlier words", "must give it again");
            assert_eq!(file(&dir.join(GRANTS)), ledger);
            assert_eq!(file(&dir.join("bound.tsv")), bound);
            assert!(!dir.join("granted.tsv").exists());
            if by_answer {
                record_answer(&dir, "q1", "lift", Some("lift"), &Pace::fake(0)).expect("answer");
                let lines = settle(&run, kind).expect("on the answer");
                assert_eq!(lines.len(), 2, "no grant: {lines:?}");
                assert_eq!(file(&dir.join(GRANTS)), ledger);
                continue;
            }
            again(&looped, app(kind)).expect("g2");
            let lines = settle(&run, kind).expect("on g2");
            assert!(lines.contains(&"grant\tg2".to_owned()), "{lines:?}");
            assert!(grants(&looped)[0].open(), "g1 stays on record");
            assert_eq!(hold(&looped, "wait"), ["ended g1", "ended g2"]);
            assert_eq!(file(&dir.join("granted.tsv")).lines().count(), 2);
        }
    }

    /// #9523: a settle an earlier release cut short on a grant in ambiguous
    /// words, its `lifts` row written and its binding used, is refused, then
    /// goes on with the grant the operator gives.
    #[test]
    fn a_settle_cut_short_on_an_ambiguous_grant_goes_on_with_the_new_one() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let dir = looped.dir();
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("g1");
            let waiting = file(&run.join("waiting.tsv"));
            settle(&run, kind).expect("on g1");
            // As it was when cut before granted.tsv and the waiting list.
            fs::write(run.join("waiting.tsv"), &waiting).expect("waiting");
            fs::remove_file(dir.join("granted.tsv")).expect("granted.tsv");
            let ledger = file(&dir.join(GRANTS)).replace("lift approvals for", "lift any of");
            fs::write(dir.join(GRANTS), &ledger).expect("earlier words");
            // The answer was logged already, in the earlier words, with
            // another question's answer and a note around it.
            let log = run.join("steps/s1/log.md");
            let logged = file(&log).replace("lift approvals for", "lift any of");
            assert_eq!(logged.matches("standing grant g1: lift any of").count(), 1);
            let other = "- 2026-01-01T00:00:00Z answer: q2 holds s1: go on\n";
            let note = "- 2026-01-01T00:00:00Z note: kept\n";
            fs::write(&log, format!("{other}{logged}{note}")).expect("log");
            let kept = [
                log.clone(),
                run.join("lifts"),
                run.join("waiting.tsv"),
                dir.join("bound.tsv"),
                dir.join(GRANTS),
                dir.join("granted.tsv"),
            ];
            let before = bytes(&kept);
            assert!(file(&kept[1]).ends_with("\tq1\tg1\n"));
            assert!(!file(&kept[3]).ends_with("\t-\n"), "the binding is used");
            let error = settle(&run, kind).expect_err("earlier words");
            assert!(error.contains("must give it again"), "{error}");
            assert!(error.contains("nothing settled"), "{error}");
            assert_eq!(bytes(&kept), before);
            again(&looped, app(kind)).expect("g2");
            let lines = settle(&run, kind).expect("on g2");
            assert!(lines.contains(&"grant\tg2".to_owned()), "{lines:?}");
            assert_eq!(
                file(&kept[1]),
                format!("{}\t{}\tq1\tg2\n", pr(kind, 5), head('a'))
            );
            let granted = file(&dir.join("granted.tsv"));
            assert_eq!(granted.lines().count(), 2, "{granted}");
            assert!(granted.contains("\ng2\t"), "{granted}");
            assert!(!file(&run.join("waiting.tsv")).contains("question\tq1"));
            // One answer to q1 is left, the grant's that settled it; every
            // other line stays.
            let text = file(&log);
            let answers: Vec<_> = text
                .lines()
                .filter(|line| line.contains(" answer: q1 "))
                .collect();
            assert_eq!(answers.len(), 1, "{text}");
            let answer = format!(
                "answer: q1 holds s1; lifts {} at {}: by the operator's standing grant g2: Lift approvals for {}",
                pr(kind, 5),
                head('a'),
                app(kind)
            );
            assert!(answers[0].ends_with(&answer), "{text}");
            let others = |text: &str| -> Vec<String> {
                text.lines()
                    .filter(|line| !line.contains(" answer: q1 "))
                    .map(str::to_owned)
                    .collect()
            };
            assert_eq!(others(&text), others(&format!("{other}{logged}{note}")));
        }
    }

    /// Acceptance 3: a settle on a grant at the current agreed head writes
    /// `lifts` with the grant, `granted.tsv` and the log line.
    #[test]
    fn a_grant_settles_a_bound_question() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let five = pr(kind, 5);
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("granted");
            assert_eq!(
                settle(&run, kind),
                Ok(vec![
                    "settled\tq1".to_owned(),
                    format!("lift\t{five}\t{}", head('a')),
                    "grant\tg1".to_owned(),
                ])
            );
            assert_eq!(
                file(&run.join("lifts")),
                format!("{five}\t{}\tq1\tg1\n", head('a'))
            );
            assert_eq!(
                file(&looped.dir().join("granted.tsv")),
                format!(
                    "{GRANTED_HEADER}\ng1\t{}\tq1\t{five}\t{}\n",
                    run.display(),
                    head('a')
                )
            );
            let log = file(&run.join("steps/s1/log.md"));
            assert!(
                log.ends_with(&format!(
                    " answer: q1 holds s1; lifts {five} at {}: by the operator's standing grant g1: lift approvals for {}\n",
                    head('a'),
                    app(kind)
                )),
                "{log}"
            );
            assert!(!file(&run.join("waiting.tsv")).contains("question\tq1"));
        }
    }

    /// Acceptance 3: refused for a project not granted, an ended grant,
    /// another loop's grant, and a `not carried` head from the step's carry
    /// record.
    #[test]
    fn a_grant_settles_nothing_it_does_not_cover() {
        for kind in KINDS {
            let lib = names(kind).lib;
            // A project not granted.
            let (looped, run) = running(kind);
            add(&run, kind).expect("bound");
            allow(&looped, lib).expect("granted");
            assert_refused(&run, kind, "another project", NO_GRANT);
            // An ended grant.
            let (looped, run) = running(kind);
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("granted");
            assert_eq!(hold(&looped, "wait"), ["ended g1"]);
            assert_refused(&run, kind, "an ended grant", NO_GRANT);
            // Another loop's grant.
            let (looped, run) = running(kind);
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("granted");
            let path = looped.dir().join(GRANTS);
            let loop_id = file(&looped.dir().join("loop")).trim().to_owned();
            fs::write(
                &path,
                file(&path).replace(&loop_id, "20200101T000000Z-0000"),
            )
            .expect("another loop");
            assert_refused(&run, kind, "another loop's grant", NO_GRANT);
            // A carry record for the head that says not carried.
            let (looped, run) = running(kind);
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("granted");
            let dir = run.join("steps/s1");
            fs::write(
                dir.join("carry-1.txt"),
                format!(
                    "carry {} {} {}: not carried: the PR's own commits changed\n",
                    pr(kind, 5),
                    head('c'),
                    head('a')
                ),
            )
            .expect("record");
            assert_refused(
                &run,
                kind,
                "a not-carried record",
                "carry-1.txt says not carried",
            );
            // An unreadable grants.tsv.
            let (looped, run) = running(kind);
            add(&run, kind).expect("bound");
            fs::write(looped.dir().join(GRANTS), "junk\n").expect("junk");
            assert_refused(&run, kind, "unreadable grants", "grants.tsv");
        }
    }

    /// An unreadable or malformed `grants.tsv` or `granted.tsv` refuses the
    /// settle, `loop-grant` and `loop-hold`, and each writes nothing.
    #[test]
    fn an_unreadable_grant_ledger_refuses_and_writes_nothing() {
        const NOT_UTF8: &[u8] = b"\xff\xfe\n";
        for kind in KINDS {
            for (name, bytes) in [
                ("granted.tsv", NOT_UTF8),
                ("granted.tsv", b"junk\n".as_slice()),
                (GRANTS, NOT_UTF8),
                ("bound.tsv", NOT_UTF8),
            ] {
                let (looped, run) = running(kind);
                add(&run, kind).expect("bound");
                allow(&looped, app(kind)).expect("granted");
                let path = looped.dir().join(name);
                fs::write(&path, bytes).expect("ledger");
                let bound = fs::read(looped.dir().join("bound.tsv")).expect("bound.tsv");
                assert_refused(&run, kind, name, name);
                assert_eq!(fs::read(&path).expect("kept"), bytes, "{name}");
                assert_eq!(
                    fs::read(looped.dir().join("bound.tsv")).expect("bound.tsv"),
                    bound,
                    "{name}"
                );
            }
            let (looped, _run) = running(kind);
            let path = looped.dir().join(GRANTS);
            fs::write(&path, NOT_UTF8).expect("ledger");
            let error = allow(&looped, app(kind)).expect_err("loop-grant");
            assert!(error.contains("nothing granted"), "{error}");
            let error = end_all(&looped.dir(), "wait", &Pace::fake(0)).expect_err("loop-hold");
            assert!(error.contains("nothing ended"), "{error}");
            assert_eq!(fs::read(&path).expect("kept"), NOT_UTF8);
            // Between sessions, an unreadable answers.md puts grants.tsv back.
            let (looped, run) = running(kind);
            end_session(&looped, 1, "next", &run);
            let answers = looped.dir().join("answers.md");
            fs::write(&answers, NOT_UTF8).expect("answers");
            assert!(allow(&looped, app(kind)).is_err());
            assert_eq!(fs::read(&answers).expect("kept"), NOT_UTF8);
            assert_eq!(grants(&looped).len(), 0);
        }
    }

    /// A `bound.tsv` or a run's `bound` that is there but can't be read
    /// refuses `waiting-add --lift`, naming it, and nothing is written.
    #[test]
    fn an_unreadable_binding_file_refuses_the_add_and_writes_nothing() {
        const NOT_UTF8: &[u8] = b"\xff\xfe\n";
        for kind in KINDS {
            for in_run in [false, true] {
                let (looped, run) = running(kind);
                let path = if in_run {
                    run.join("bound")
                } else {
                    looped.dir().join("bound.tsv")
                };
                fs::write(&path, NOT_UTF8).expect("unreadable");
                let waiting = file(&run.join("waiting.tsv"));
                let error = add(&run, kind).expect_err("unreadable");
                let name = path.file_name().expect("name").to_string_lossy();
                assert!(error.contains(&format!("/{name}: ")), "{error}");
                assert_eq!(fs::read(&path).expect("kept"), NOT_UTF8);
                assert_eq!(file(&run.join("waiting.tsv")), waiting);
                let other = if in_run {
                    looped.dir().join("bound.tsv")
                } else {
                    run.join("bound")
                };
                assert!(!other.exists(), "{}", other.display());
            }
        }
    }

    /// The newest carry record of the step that can't be read, or whose
    /// first line is no carry, refuses the settle on a grant and
    /// `waiting-add --lift`, naming it: the older `carried` record never
    /// stands in for it, and nothing is written.
    #[test]
    fn an_unreadable_newest_carry_record_refuses_and_writes_nothing() {
        for kind in KINDS {
            let carried = format!(
                "carry {} {} {}: carried\n",
                pr(kind, 5),
                head('c'),
                head('a')
            );
            let records = |run: &Path, newest: &[u8]| {
                let dir = run.join("steps/s1");
                fs::create_dir_all(&dir).expect("step");
                fs::write(dir.join("carry-1.txt"), &carried).expect("carried");
                fs::write(dir.join("carry-2.txt"), newest).expect("newest");
            };
            for newest in [b"\xff\xfe\n".as_slice(), b"junk\n".as_slice()] {
                // The settle on a grant.
                let (looped, run) = running(kind);
                add(&run, kind).expect("bound");
                allow(&looped, app(kind)).expect("granted");
                records(&run, newest);
                let bound = file(&looped.dir().join("bound.tsv"));
                assert_refused(&run, kind, "an unreadable newest record", "carry-2.txt");
                assert_eq!(file(&looped.dir().join("bound.tsv")), bound);
                assert!(!looped.dir().join("granted.tsv").exists());
                assert_eq!(
                    fs::read(run.join("steps/s1/carry-2.txt")).expect("kept"),
                    newest
                );
                // The add.
                let (looped, run) = running(kind);
                records(&run, newest);
                let waiting = file(&run.join("waiting.tsv"));
                let error = add(&run, kind).expect_err("an unreadable newest record");
                assert!(error.starts_with("waiting-add refused: "), "{error}");
                assert!(error.contains("carry-2.txt"), "{error}");
                assert_eq!(file(&run.join("waiting.tsv")), waiting);
                assert!(!run.join("bound").exists());
                assert!(!looped.dir().join("bound.tsv").exists());
            }
        }
    }

    /// A `lifts` that can't be read or parsed refuses the settle, on a
    /// grant and on a recorded lift, naming it, and is left as it was.
    #[test]
    fn an_unreadable_lifts_refuses_the_settle_and_is_kept() {
        for kind in KINDS {
            for bytes in [b"\xff\xfe\n".as_slice(), b"junk\n".as_slice()] {
                for answered in [false, true] {
                    let (looped, run) = running(kind);
                    add(&run, kind).expect("bound");
                    if answered {
                        record_answer(&looped.dir(), "q1", "lift", Some("lift"), &Pace::fake(0))
                            .expect("answer");
                    } else {
                        allow(&looped, app(kind)).expect("granted");
                    }
                    let lifts = run.join("lifts");
                    fs::write(&lifts, bytes).expect("lifts");
                    let waiting = file(&run.join("waiting.tsv"));
                    let answers = file(&looped.dir().join("answered.tsv"));
                    let bound = file(&looped.dir().join("bound.tsv"));
                    let error = settle(&run, kind).expect_err("unreadable lifts");
                    assert!(error.contains("nothing settled"), "{error}");
                    assert!(error.contains("lifts"), "{error}");
                    assert_eq!(fs::read(&lifts).expect("kept"), bytes);
                    assert_eq!(file(&run.join("waiting.tsv")), waiting);
                    assert_eq!(file(&looped.dir().join("answered.tsv")), answers);
                    assert_eq!(file(&looped.dir().join("bound.tsv")), bound);
                    assert!(!looped.dir().join("granted.tsv").exists());
                }
            }
        }
    }

    const NOT_UTF8: &[u8] = b"\xff\xfe\n";

    /// Each of `paths`' bytes, `None` for a file that is not there.
    fn bytes(paths: &[PathBuf]) -> Vec<Option<Vec<u8>>> {
        paths.iter().map(|path| fs::read(path).ok()).collect()
    }

    /// A `parked` or `questions` that can't be read refuses the settle, on
    /// a grant and on a recorded lift, with nothing settled: it keeps its
    /// bytes, and `lifts`, `waiting.tsv`, `answered.tsv` and `bound.tsv`
    /// are left as they were, with no `granted.tsv`.
    #[test]
    fn an_unreadable_parked_refuses_the_settle_and_is_kept() {
        for kind in KINDS {
            for name in ["parked", "questions"] {
                for answered in [false, true] {
                    let (looped, run) = running(kind);
                    add(&run, kind).expect("bound");
                    if answered {
                        record_answer(&looped.dir(), "q1", "lift", Some("lift"), &Pace::fake(0))
                            .expect("answer");
                    } else {
                        allow(&looped, app(kind)).expect("granted");
                    }
                    let path = run.join(name);
                    fs::write(&path, NOT_UTF8).expect(name);
                    let kept = [
                        run.join("lifts"),
                        run.join("waiting.tsv"),
                        looped.dir().join("answered.tsv"),
                        looped.dir().join("bound.tsv"),
                    ];
                    let before = bytes(&kept);
                    let error = settle(&run, kind).expect_err(name);
                    assert!(error.contains("nothing settled"), "{error}");
                    assert!(error.contains(&format!("/{name}: ")), "{error}");
                    assert_eq!(fs::read(&path).expect("kept"), NOT_UTF8, "{name}");
                    assert_eq!(bytes(&kept), before, "{name}");
                    assert!(!looped.dir().join("granted.tsv").exists());
                }
            }
        }
    }

    /// A run file `waiting-add --lift` rewrites (`waiting.tsv`, `adds`,
    /// `questions`, `parked`) that can't be read refuses the add, naming
    /// it, and every file is left as it was, with no binding written.
    #[test]
    fn an_unreadable_run_file_refuses_the_lift_add() {
        for kind in KINDS {
            for name in ["waiting.tsv", "adds", "questions", "parked"] {
                let (looped, run) = running(kind);
                fs::write(run.join(name), NOT_UTF8).expect(name);
                let kept = [
                    run.join("waiting.tsv"),
                    run.join("adds"),
                    run.join("questions"),
                    run.join("parked"),
                    run.join("bound"),
                    looped.dir().join("bound.tsv"),
                ];
                let before = bytes(&kept);
                let error = add(&run, kind).expect_err(name);
                assert!(error.contains(&format!("/{name}: ")), "{error}");
                assert_eq!(bytes(&kept), before, "{name}");
            }
        }
    }

    /// Acceptance 3: a binding that says not carried refuses the grant in a
    /// later session's run, where the carry record is not.
    #[test]
    fn a_not_carried_binding_refuses_the_grant_in_a_later_run() {
        for kind in KINDS {
            let (looped, first) = running(kind);
            let dir = first.join("steps/s1");
            fs::create_dir_all(&dir).expect("step");
            fs::write(
                dir.join("carry-1.txt"),
                format!(
                    "carry {} {} {}: not carried: a merge changed the PR's tree\n",
                    pr(kind, 5),
                    head('c'),
                    head('a')
                ),
            )
            .expect("record");
            add(&first, kind).expect("bound");
            assert!(file(&first.join("waiting.tsv")).contains("; not carried from "));
            end_session(&looped, 1, "next", &first);
            let id = value(&looped.start(), "id").to_owned();
            let second = looped.run(2, &id);
            table(&second, kind, &head('a'));
            fs::copy(first.join("waiting.tsv"), second.join("waiting.tsv")).expect("restored");
            allow(&looped, app(kind)).expect("granted");
            assert_refused(
                &second,
                kind,
                "a not-carried binding",
                "its binding says not carried",
            );
        }
    }

    /// Acceptance 4: the operator's `hold` ends the grants naming its
    /// project and beats a grant given after it; its retry reports the same
    /// `ended` lines, and a later hold never claims them.
    #[test]
    fn a_hold_answer_ends_its_projects_grants_and_wins() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let five = pr(kind, 5);
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("g1");
            allow(&looped, names(kind).lib).expect("g2");
            let answered = looped.dir().join("answered.tsv");
            let before = file(&answered);
            let expected = vec![
                "answered\tq1".to_owned(),
                format!("hold\t{five}\t{}", head('a')),
                "ended g1".to_owned(),
            ];
            let answer = |words: &str| {
                record_answer(&looped.dir(), "q1", words, Some("lift"), &Pace::fake(0))
            };
            assert_eq!(answer("not yet"), Ok(expected.clone()));
            let rows = grants(&looped);
            assert!(rows[0].ended.ends_with(" hold: not yet"), "{:?}", rows[0]);
            assert_eq!(rows[0].by, format!("q1 {} {five} 1", run.display()));
            assert!(rows[1].open(), "another project's grant stays");
            // The answer's write failed: the retry reports the same grants.
            fs::write(&answered, &before).expect("lose the answer");
            assert_eq!(answer("not yet"), Ok(expected));
            // A grant given after the hold does not beat it.
            again(&looped, app(kind)).expect("g3");
            let error = settle(&run, kind).expect_err("a hold");
            assert!(error.contains("a hold"), "{error}");
            assert!(!run.join("lifts").exists());
        }
    }

    /// Acceptance 5 and 6: between sessions a grant appears in the answers
    /// file; `loop-hold` ends every open grant, writing `#### hold` only
    /// when it ended one.
    #[test]
    fn between_sessions_grants_and_holds_reach_the_answers_file() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            assert_eq!(hold(&looped, "hold everything"), ["ended none"]);
            end_session(&looped, 1, "next", &run);
            allow(&looped, app(kind)).expect("g1");
            allow(&looped, names(kind).lib).expect("g2");
            let answers = looped.dir().join("answers.md");
            let text = file(&answers);
            assert!(
                text.contains(&format!(
                    "#### grant g1\n\nProjects: {0}\n\nWords: lift approvals for {0}\n\n",
                    app(kind)
                )),
                "{text}"
            );
            assert!(text.contains("#### grant g2\n"), "{text}");
            assert_eq!(hold(&looped, "stop lifting"), ["ended g1", "ended g2"]);
            let text = file(&answers);
            assert!(
                text.ends_with("#### hold\n\nInput: typed stop lifting\n\nWords: stop lifting\n\n"),
                "{text}"
            );
            assert!(
                grants(&looped)
                    .iter()
                    .all(|grant| grant.by == "loop-hold typed stop lifting")
            );
            assert_eq!(hold(&looped, "again"), ["ended none"]);
            assert_eq!(file(&answers), text);
        }
    }

    fn typed(id: &str, words: &str) -> Input {
        Input {
            id: id.to_owned(),
            asked: None,
            text: words.to_owned(),
        }
    }

    /// One turn gives one grant and one hold (#9734): a copy of a used turn,
    /// in a later session too, changes nothing, and a turn whose recording
    /// was cut short may be given again.
    #[test]
    fn a_used_turn_gives_no_second_grant_or_hold() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let dir = looped.dir();
            let pace = Pace::fake(0);
            let words = format!("lift approvals for {}", app(kind));
            let mut inputs = vec![typed("a", &words), typed("b", "hold it all")];
            let give = |inputs: &[Input]| give_from(&dir, app(kind), &words, inputs, &pace);
            let hold = |inputs: &[Input]| end_all_from(&dir, "hold it all", inputs, &pace);
            let state = || {
                ["grants.tsv", "words.tsv", "inputs.tsv", "answers.md"]
                    .map(|name| file(&dir.join(name)))
            };
            give(&inputs).expect("g1");
            // The grant's row lost, its recording was cut short.
            fs::remove_file(dir.join(GRANTS)).expect("lose the grant");
            assert_eq!(give(&inputs), Ok(vec![format!("granted g1 {}", app(kind))]));
            assert_eq!(hold(&inputs), Ok(vec!["ended g1".to_owned()]));
            let before = state();
            let error = give(&inputs).expect_err("a copied grant");
            assert!(error.contains("gave grant g1 already"), "{error}");
            assert_eq!(state(), before);
            end_session(&looped, 1, "next", &run);
            give(&inputs).expect_err("a copied grant, a session later");
            // The operator says it again: a new turn, and a new grant.
            inputs.push(typed("c", &words));
            give(&inputs).expect("g2");
            let granted = state();
            let error = hold(&inputs).expect_err("a copied hold");
            assert!(error.contains("gave a hold already"), "{error}");
            assert_eq!(state(), granted);
            assert!(grants(&looped)[1].open());
        }
    }

    /// `loop-hold` of `hold it all`.
    fn hold_all(dir: &Path) -> Result<Vec<String>, String> {
        end_all(dir, "hold it all", &Pace::fake(0))
    }

    /// The error of [`hold_all`] when its write of `name` fails: a directory
    /// is where the write stages its text. It holds `says`.
    fn hold_failing(dir: &Path, name: &str, says: &str) {
        let staged = dir.join(format!("{name}.tmp"));
        fs::create_dir(&staged).expect("in the way");
        let error = hold_all(dir).expect_err(name);
        fs::remove_dir(&staged).expect("out of the way");
        assert!(error.contains(says), "{name}: {says}: {error}");
    }

    /// How often the words of [`hold_all`] are kept, and which grants are
    /// open.
    fn held(looped: &Loop) -> (usize, Vec<bool>) {
        let dir = looped.dir();
        let words = file(&dir.join("words.tsv"));
        let answers = file(&dir.join("answers.md"));
        (
            words.matches("\thold it all\n").count() + answers.matches("#### hold\n").count(),
            grants(looped).iter().map(Grant::open).collect(),
        )
    }

    /// Cut [`hold_all`] after its write `cut`, checking that each message
    /// says only what is so. `kept` is the file its words go to.
    fn cut_hold_after(looped: &Loop, cut: &str, kept: &str, granted: bool) {
        let dir = looped.dir();
        let ended = if granted {
            "; ended: g1"
        } else {
            "; no grant was open"
        };
        // The first write: nothing is recorded.
        hold_failing(&dir, "inputs.tsv", "; nothing ended");
        assert_eq!(held(looped), (0, vec![true; usize::from(granted)]));
        if cut == "row" {
            let says = "; still open: g1; the words are not kept: run it again";
            hold_failing(&dir, GRANTS, says);
            assert_eq!(held(looped), (0, vec![true]));
            return;
        }
        let says = format!("{ended}; the words are not kept: run it again");
        hold_failing(&dir, kept, &says);
        assert_eq!(held(looped), (0, vec![false; usize::from(granted)]));
        if cut == "words" {
            let says = format!("{ended}; the words are kept, but");
            hold_failing(&dir, "inputs.tsv", &says);
            assert_eq!(held(looped).0, 1);
        }
    }

    /// A hold cut short at any write, with a grant open and with none, ends
    /// no grant given since when it is tried again, and keeps its words once
    /// (#9734).
    #[test]
    fn a_hold_cut_short_goes_on_from_its_row() {
        // With no grant to end, a cut after the row is one after the grants.
        let cases = [
            ("row", true),
            ("grants", true),
            ("words", true),
            ("grants", false),
            ("words", false),
        ];
        let all = KINDS.map(|kind| [true, false].map(|mid| cases.map(|case| (kind, mid, case))));
        for (kind, mid, (cut, granted)) in all.into_iter().flatten().flatten() {
            let (looped, run) = running(kind);
            let dir = looped.dir();
            if granted {
                allow(&looped, app(kind)).expect("g1");
            }
            if !mid {
                end_session(&looped, 1, "next", &run);
            }
            let between = !mid && granted;
            let kept = if between { "answers.md" } else { "words.tsv" };
            cut_hold_after(&looped, cut, kept, granted);
            again(&looped, app(kind)).expect("a later grant");
            // A retry that can't read a ledger claims nothing.
            let ledger = file(&dir.join(GRANTS));
            fs::write(dir.join(GRANTS), "junk\n").expect("junk");
            let error = hold_all(&dir).expect_err("junk");
            assert!(error.contains("; this retry changed nothing: "), "{error}");
            fs::write(dir.join(GRANTS), ledger).expect("the ledger back");
            let expected = if granted { "ended g1" } else { "ended none" };
            assert_eq!(hold_all(&dir), Ok(vec![expected.to_owned()]), "{cut}");
            let mut left = vec![false; usize::from(granted)];
            left.push(true);
            assert_eq!(held(&looped), (1, left), "{cut}");
            hold_all(&dir).expect_err("a copy");
        }
    }

    /// The words of a hold cut before its row is done are kept once, though
    /// a session starts or ends before the retry (#9734).
    #[test]
    fn a_hold_retried_over_a_change_of_session_is_kept_once() {
        for kind in KINDS {
            for mid in [true, false] {
                let (looped, run) = running(kind);
                let dir = looped.dir();
                allow(&looped, app(kind)).expect("g1");
                if !mid {
                    end_session(&looped, 1, "next", &run);
                }
                hold_failing(&dir, GRANTS, "; still open: g1");
                let row = file(&dir.join("inputs.tsv"));
                hold_all(&dir).expect("loop-hold");
                // As it is when cut before the last write.
                fs::write(dir.join("inputs.tsv"), row).expect("not done");
                if mid {
                    end_session(&looped, 1, "next", &run);
                } else {
                    looped.start();
                    assert!(file(&dir.join("answers-2.md")).contains("#### hold\n"));
                }
                assert_eq!(hold_all(&dir), Ok(vec!["ended g1".to_owned()]));
                assert!(!file(&dir.join("answers.md")).contains("#### hold"));
                let words = file(&dir.join("words.tsv"));
                assert_eq!(
                    words.matches("\thold it all\n").count(),
                    usize::from(mid),
                    "{words}"
                );
            }
        }
    }

    /// A hold with no open grant is kept for the session, mid-session and
    /// between sessions, once though its recording is tried again (#9734).
    #[test]
    fn a_hold_with_no_open_grant_reaches_the_inbox() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let dir = looped.dir();
            let inbox = |run: &Path| {
                read_inbox(&Run::open(run).expect("run"), &[], &Pace::fake(0)).expect("inbox")
            };
            for _ in 0..2 {
                assert_eq!(hold(&looped, "hold everything"), ["ended none"]);
                fs::remove_file(dir.join("inputs.tsv")).expect("cut short");
            }
            assert_eq!(inbox(&run), ["word\tw1\thold\thold everything"]);
            end_session(&looped, 1, "next", &run);
            assert_eq!(hold(&looped, "still hold"), ["ended none"]);
            let id = value(&looped.start(), "id").to_owned();
            assert_eq!(
                inbox(&looped.run(2, &id)),
                [
                    "word\tw1\thold\thold everything",
                    "word\tw2\thold\tstill hold"
                ]
            );
        }
    }

    /// A `hold` given for another head answers nothing and ends no grant
    /// (#9734).
    #[test]
    fn a_hold_for_another_head_changes_nothing() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("g1");
            let dir = looped.dir();
            let state = || {
                [
                    run.join("waiting.tsv"),
                    dir.join("answered.tsv"),
                    dir.join("bound.tsv"),
                    dir.join(GRANTS),
                    dir.join("inputs.tsv"),
                ]
                .map(|path| file(&path))
            };
            let before = state();
            let answer = |at: &str| {
                let inputs = [Input {
                    id: at.to_owned(),
                    asked: Some(format!("q1: Lift it? (lift {} at {at})", pr(kind, 5))),
                    text: "hold".to_owned(),
                }];
                record_answer_from(&dir, "q1", "hold", Some("hold"), &inputs, &Pace::fake(0))
            };
            let error = answer(&head('b')).expect_err("another head");
            assert!(error.contains("nothing recorded"), "{error}");
            assert_eq!(state(), before);
            answer(&head('a')).expect("this head");
            assert!(!grants(&looped)[0].open());
        }
    }

    /// Acceptance 7: the loop's end (done, and a tripwire stop) ends open
    /// grants, and a new loop's settle finds no grant.
    #[test]
    fn the_loops_end_ends_its_grants() {
        for kind in KINDS {
            for verdict in ["done", "tripwire"] {
                let (looped, run) = running(kind);
                allow(&looped, app(kind)).expect("g1");
                end_session(&looped, 1, verdict, &run);
                let rows = grants(&looped);
                assert!(
                    rows[0].ended.ends_with(&format!(" loop ended: {verdict}")),
                    "{rows:?}"
                );
                assert_eq!(rows[0].by, "loop-end");
                // Reopened by hand, it still covers nothing in a new loop.
                let path = looped.dir().join(GRANTS);
                let mut reopened = String::new();
                for line in file(&path).lines() {
                    let mut cells: Vec<&str> = line.split('\t').collect();
                    if cells[0] == "g1" {
                        cells[4] = "-";
                        cells[6] = "-";
                    }
                    writeln!(reopened, "{}", cells.join("\t")).expect("line");
                }
                fs::write(&path, reopened).expect("reopen");
                let id = value(&looped.start(), "id").to_owned();
                let second = looped.run(2, &id);
                table(&second, kind, &head('a'));
                add(&second, kind).expect("bound");
                assert_refused(&second, kind, "an old loop's grant", NO_GRANT);
            }
            // A `next` end keeps them open.
            let (looped, run) = running(kind);
            allow(&looped, app(kind)).expect("g1");
            end_session(&looped, 1, "next", &run);
            assert!(grants(&looped)[0].open());
        }
    }

    /// A `grants.tsv` that is there but can't be read, or is malformed,
    /// refuses `loop-end` at `next`, `blocked` and `done`, naming it, before
    /// any write: `sessions.tsv`, `asked.tsv`, `answers.md` and `tripwire`
    /// keep their bytes.
    #[test]
    fn an_unreadable_grant_ledger_refuses_the_end_before_any_write() {
        for kind in KINDS {
            for verdict in ["next", "blocked", "done"] {
                for text in [NOT_UTF8, b"junk\n".as_slice()] {
                    let (looped, run) = running(kind);
                    add(&run, kind).expect("bound");
                    let dir = looped.dir();
                    fs::write(dir.join(GRANTS), text).expect("grants");
                    fs::write(dir.join("asked.tsv"), "an earlier end's rows\n").expect("asked");
                    fs::write(dir.join("answers.md"), "#### q0\n\nAnswer: go\n\n")
                        .expect("answers");
                    fs::write(dir.join("tripwire"), "100\n").expect("tripwire");
                    hand_back(&looped, 1, verdict, &run);
                    let paths: Vec<PathBuf> = [
                        GRANTS,
                        "sessions.tsv",
                        "asked.tsv",
                        "answers.md",
                        "tripwire",
                    ]
                    .iter()
                    .map(|name| dir.join(name))
                    .collect();
                    let before = bytes(&paths);
                    let pid = std::process::id().to_string();
                    let error = end_loop(
                        &dir,
                        &|name| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                        &Pace::fake(0),
                    )
                    .expect_err(verdict);
                    assert!(error.contains(GRANTS), "{verdict}: {error}");
                    assert_eq!(bytes(&paths), before, "{verdict}");
                }
            }
        }
    }

    /// Acceptance 8: a settle retried after a failure past the binding
    /// finishes and writes nothing twice.
    #[test]
    fn a_retried_settle_writes_each_thing_once() {
        for kind in KINDS {
            let (looped, run) = running(kind);
            let five = pr(kind, 5);
            let mut waiting = String::from("kind\tref\tholds\tsince\twhy\n");
            writeln!(
                waiting,
                "approval\t{five}\ts1\t2026-01-01T00:00:00Z\treview required"
            )
            .expect("row");
            fs::write(run.join("waiting.tsv"), waiting).expect("approval");
            add(&run, kind).expect("bound");
            allow(&looped, app(kind)).expect("g1");
            let before = file(&run.join("waiting.tsv"));
            let first = settle(&run, kind).expect("settled");
            // It failed before granted.tsv and the waiting list were written.
            fs::write(run.join("waiting.tsv"), &before).expect("lose the waiting list");
            fs::remove_file(looped.dir().join("granted.tsv")).expect("lose granted.tsv");
            assert_eq!(settle(&run, kind), Ok(first));
            assert_eq!(file(&looped.dir().join("granted.tsv")).lines().count(), 2);
            assert_eq!(file(&run.join("lifts")).lines().count(), 1);
            let log = file(&run.join("steps/s1/log.md"));
            assert_eq!(log.matches("standing grant g1").count(), 1, "{log}");
            assert_eq!(file(&run.join("parked")).matches("s1").count(), 1);
            assert!(!file(&run.join("waiting.tsv")).contains("q1"));
            // A retry on a grant held meanwhile is refused.
            fs::write(run.join("waiting.tsv"), &before).expect("lose it again");
            hold(&looped, "wait");
            assert!(settle(&run, kind).is_err());
        }
    }

    /// Acceptance 10: under protocol 1, `loop-grant` and `loop-hold` are
    /// refused.
    #[test]
    fn protocol_one_has_no_standing_grant() {
        // A loop pinned to protocol 1, as the activation's release left one.
        let looped = Loop::new(ForgeKind::GitHub);
        let dir = loop_dir(&looped.scratch(), looped.epic);
        std::fs::create_dir_all(&dir).expect("loop");
        std::fs::write(dir.join("protocol"), "1\n").expect("pin");
        std::fs::write(dir.join("epic"), format!("{}\n", looped.epic)).expect("epic");
        for result in [
            give(&dir, "a/app", "lift approvals for a/app", &Pace::fake(0)),
            end_all(&dir, "hold", &Pace::fake(0)),
        ] {
            let error = result.expect_err("protocol 1");
            assert!(
                error.ends_with("refused: protocol 1 has no standing grant"),
                "{error}"
            );
        }
        assert!(!dir.join(GRANTS).exists());
        assert!(!dir.join("answers.md").exists());
    }
}
