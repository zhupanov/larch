//! `grand-check` and what is due in an epic's final review (#9567), over real
//! repositories and a fake forge, with the review's calls played by the test.
#[cfg(test)]
pub(super) mod epic_check_tests {
    use super::super::{
        block_on, epic_snapshot::epic_snapshot_tests::Review as Landed, landed::landed_tests::Epic,
        whole_epic::whole_epic_tests::words,
    };
    use crate::{
        implement_epic_commands::{
            GrandReviewArgs, Run, StepOnlyArgs, Verb,
            binding::Pace,
            closing::reviewed,
            ending_by_word::end,
            epic_check::{Work, check_at, course, freeze, handed_on, works},
            epic_driver::{
                asked, dir, keep, name_of, open, pauses, position, review_at, stand_file, standing,
                take,
            },
            epic_resolution,
            epic_snapshot::{self, cycle_dir, folder, of_cycle, with_records},
            fell_short::{By, refusal, tell_owner},
            landed::GONE,
            looping::record_answer_from,
            programs::set_test_programs,
            progress,
            session_requests::{requests_of, save},
            steps::{record, settle_two, step_op},
            waitlist::ask_once,
        },
        review_engine_commands::{
            driving::Brought,
            grand::{Calls, Held, Stand, TO_JUDGE},
            grand_tests::review_engine_grand_tests::{
                a_round_by, brought, judged, kept, plays, runs_on, to_request,
            },
            keeping_tests::review_engine_keeping_tests::ledger_of,
            local_findings::{Past, marked as kept_back, past},
            verifying::SUBJECT,
            verifying_tests::review_engine_verifying_tests::{LOCK, agrees, checks},
        },
    };
    use larch_core::{
        implement_epic::{
            advance::HEADINGS,
            deciding,
            ended_by_word::question,
            epic_snapshot::{
                Missing, Pinned, Snapshot, is_harm, is_kept_private,
                map::{Answer, Judged},
                tree_name,
            },
            forge::{ChangeState, ForgeKind, RunForge as _},
            going_on::{Action, check_place},
            grand_driver::{Standing, asked_in},
            grand_review::{Finding, Told},
            landed::{How, Landed as Landings, Landing, Sure},
            ops::{Op, RunLists},
            origins::Input,
            phases::{Phase, Position},
            requests::{Cause, Request},
            resolution::{Event, Harm, Resolution},
            settings::Settings,
            table::{StateTable, Step, StepKind, StepState, WaitingRow},
        },
        review_engine::{
            call::Duty,
            claims::Sorting,
            conversation::Ran,
            evidence::unit_name,
            ledger::Status,
            left::Gap,
            material::{Origin, PrChange},
            record::{take as taken, write},
            remedies::{Choice, Judgment, Leaving, Note, Open, Opinion, Plan, Weighed},
            settling::Earlier,
            subject::{
                Assignment, ClaimId, Commit, Digest, ItemId, Party, Revision, Severity, Unit,
            },
            verdict::Side,
        },
    };
    use larch_test_support::{FakeRunForge, RecordedGit, git};
    use std::{
        collections::{BTreeSet, VecDeque},
        fs,
        path::{Path, PathBuf},
        slice,
        sync::{Arc, Mutex},
    };

    const APP: &str = "a/app";

    /// An epic whose one child landed, in its final review.
    pub(in super::super) struct Reviewed {
        pub epic: Epic,
        /// Whether the checkers find the condition of each repair met.
        pub holds: bool,
        /// The claim that they raise, or nothing.
        new: &'static str,
        /// What the voices say of what a round finds.
        pub judge: fn() -> Brought,
        /// The calls so far.
        launched: Mutex<Vec<String>>,
        /// What the checkers were told.
        briefs: Mutex<Vec<String>>,
        /// The next times without an answer: how many calls are answered before, how many
        /// then are not, and whether these bring an answer that is refused.
        away: Mutex<VecDeque<(usize, usize, Option<&'static str>)>>,
        /// Whether Codex is at its usage limit.
        limited: bool,
        /// The clock of the jobs.
        pace: Pace,
    }

    impl Reviewed {
        /// The first cycle's snapshot is frozen, and its round is due.
        fn new() -> Self {
            Self::on(ForgeKind::GitHub)
        }

        fn on(kind: ForgeKind) -> Self {
            let made = Self::landed(kind);
            made.epic
                .verb("epic-snapshot --cycle 1")
                .expect("a snapshot");
            made.epic.verb("checkpoint").expect("a first checkpoint");
            made.moved(Phase::GrandReview, (1, 1));
            made
        }

        /// Its one child is done, and its review hasn't begun.
        pub fn landed(kind: ForgeKind) -> Self {
            let epic = Epic::new(kind);
            set_test_programs(Arc::new(RecordedGit::new("epic_check")));
            let body = "What it is.\n\n## Acceptance\n\n1. All of it.\n";
            let mut state = epic.looped.world.forge.state();
            for issue in state.issues.values_mut() {
                body.clone_into(&mut issue.body);
            }
            drop(state);
            let made = Self {
                epic,
                holds: true,
                new: "",
                judge: kept,
                launched: Mutex::default(),
                briefs: Mutex::default(),
                away: Mutex::default(),
                limited: false,
                pace: Pace::fake(1_000_000),
            };
            made.lands("s1", 11, "one\ntwo\n");
            made
        }

        /// PR `number` of the step `name`, a new one unless it is there, lands `text`
        /// as `src/a.rs`. Nothing has recorded it yet.
        pub fn lands(&self, name: &str, number: u32, text: &str) {
            let app = self.epic.app();
            self.epic.squashed(app, number, &[("src/a.rs", text)]);
            let mut row = self.epic.step(name, StepKind::Issue, &[number]);
            row.state = StepState::Done;
            let mut steps = self.epic.run.table().expect("table").steps;
            if let Some(there) = steps.iter_mut().find(|it| it.name == name) {
                (there.mr, there.head, there.state) = (row.mr, row.head, row.state);
            } else {
                steps.push(row);
            }
            self.epic.save(steps);
        }

        fn moved(&self, phase: Phase, (cycle, round): (u8, u8)) {
            let run = &self.epic.run;
            let mut now = progress::of_run(run).expect("read").expect("one");
            now.position = Position {
                phase,
                cycle,
                round,
            };
            run.write("progress", &now.render()).expect("moved");
            self.epic.verb("checkpoint").expect("a checkpoint");
        }

        fn args(&self) -> GrandReviewArgs {
            GrandReviewArgs {
                run: self.epic.run.dir.clone(),
                lost: Vec::new(),
            }
        }

        /// `grand-review`, whose reviewer finds something if it `finds_one`.
        pub fn review(&self, finds_one: bool) -> Vec<String> {
            // A test's epic is of one thread.
            let (launched, away, limited) = (&self.launched, &self.away, self.limited);
            let done = review_at(
                &self.args(),
                &|review, begin, lost| {
                    let judge = finds_one.then_some(self.judge);
                    let own = name_of(&self.epic.run);
                    a_round_by(review, (&own, begin, lost), &|call, stage| {
                        launched.lock().expect("launched").push(call.to_string());
                        let gone = at_limit(limited, &call.reviewer).or_else(|| gone(away));
                        gone.unwrap_or_else(|| plays(call, stage, judge))
                    })
                },
                &self.pace,
                &Settings::default(),
            );
            done.expect("grand-review").lines
        }

        pub fn check(&self) -> Verb {
            let (holds, new) = (self.holds, self.new);
            let app = self.epic.app();
            let main = self.epic.repo(app).join("src/a.rs");
            let there = tree_name(app, "main");
            let (launched, away, briefs) = (&self.launched, &self.away, &self.briefs);
            let limited = self.limited;
            check_at(
                &self.args(),
                &|trees, begin, lost, act| {
                    act(&Calls {
                        runs_on: &runs_on,
                        holds: &|_| Ok(true),
                        ledger: ledger_of(&name_of(&self.epic.run)),
                        lost,
                        begin,
                        launch: &|call, _, stage| {
                            let one = format!("{} {:?}", call.reviewer, call.duty);
                            launched.lock().expect("launched").push(one);
                            if let Some(failed) =
                                at_limit(limited, &call.reviewer).or_else(|| gone(away))
                            {
                                return Ok(failed);
                            }
                            if call.duty != Duty::Check {
                                return Ok(agrees(call, stage));
                            }
                            let told = fs::read_to_string(stage.join("answers.md"));
                            let told = told.expect("the answers");
                            briefs.lock().expect("briefs").push(told);
                            let code = trees(call)?.join(&there).join("src/a.rs");
                            let read = |path: &Path| fs::read_to_string(path).expect("code");
                            assert_eq!(read(&code), read(&main));
                            Ok(checks(stage, |_| holds, new))
                        },
                    });
                    Ok(())
                },
                &self.pace,
                &Settings::default(),
            )
        }

        fn checked(&self) -> Vec<String> {
            self.check().expect("grand-check").lines
        }

        /// The driver answers all that is open in `cycle`. The names of it.
        fn answers(&self, cycle: u8) -> Vec<String> {
            self.answered(cycle, |name, answer| {
                take(&self.epic.run, cycle, name, answer).expect("taken");
            })
        }

        /// The same, where `give` takes each answer to its question.
        pub fn answered(&self, cycle: u8, give: impl Fn(&str, &str)) -> Vec<String> {
            let run = &self.epic.run;
            let mut names = Vec::new();
            for due in open(run, &dir(run, cycle)).expect("read") {
                let (of, asked) = asked_in(&due).expect("a question");
                let file = folder(run).join(&asked.file);
                let request = fs::read_to_string(file).expect("request");
                let is_round = of.starts_with("round-");
                let answer = match asked.name.as_str() {
                    "map" => {
                        let snapshot = of_cycle(run, cycle).expect("read");
                        let (snapshot, id) = snapshot.expect("a snapshot");
                        let map = judged(&snapshot, &id, Status::Satisfied);
                        let mut map: Judged = serde_json::from_str(&map).expect("a map");
                        if cycle > 1 && snapshot.touches.is_empty() {
                            map.interfaces = Answer::None("it touches none".to_owned());
                        }
                        serde_json::to_string(&map).expect("text")
                    }
                    "repairs" => {
                        let finding = if is_round {
                            format!("C{cycle}-R1-F1")
                        } else {
                            "C1-V-F1".to_owned()
                        };
                        let group = format!(
                            "## 1 in {}\ntitle: refuse the cut\nwhy: one cause\nlines: 20\nfinds: {finding}\nchanges: src/a.rs\n",
                            self.epic.app()
                        );
                        to_request(&request, &group)
                    }
                    "words" => words(&request),
                    name => panic!("{name}"),
                };
                let name = format!("{of}/{}", asked.name);
                give(&name, &answer);
                names.push(name);
            }
            names
        }

        /// Take the work of `go` on until it is done, with the driver's answers. What
        /// it was asked.
        fn to_the_end(&self, cycle: u8, go: impl Fn() -> Vec<String>) -> Vec<String> {
            let mut asked = Vec::new();
            for _ in 0..8 {
                let lines = go();
                if lines.contains(&"done".to_owned()) {
                    return asked;
                }
                let names = self.answers(cycle);
                assert!(!names.is_empty(), "{lines:?}");
                asked.extend(names);
            }
            panic!("it never ends");
        }

        /// The first round confirmed a defect, and its repair landed.
        fn repaired(&self) -> Step {
            self.to_the_end(1, || self.review(true));
            let repair = self.last(2).name;
            assert_eq!(self.due(), [Action::Wait(vec![repair.clone()])]);
            let told = reviewed(&self.epic.run, BTreeSet::new()).expect("records");
            let line = &told.findings[0];
            assert!(
                line.contains(&repair) && line.ends_with("; not checked"),
                "{line}"
            );
            self.moved(Phase::Repairs, (1, 1));
            assert_eq!(works(&self.epic.run), Ok(Vec::new()));
            self.lands(&repair, 12, "one\nthree\n");
            self.launched();
            self.last(2)
        }

        /// The repair that was filed last, of the epic's `count` steps.
        fn last(&self, count: usize) -> Step {
            let steps = self.epic.run.table().expect("table").steps;
            assert_eq!(steps.len(), count);
            let repairs = steps.into_iter().filter(|it| it.name.starts_with('b'));
            repairs.max_by_key(|it| it.name.clone()).expect("a repair")
        }

        fn due(&self) -> Vec<Action> {
            course(&self.epic.run).expect("a course").due
        }

        pub fn launched(&self) -> Vec<String> {
            let mut all = std::mem::take(&mut *self.launched.lock().expect("launched"));
            all.sort();
            all
        }

        /// After `before` answers, each of the next `calls` is refused. The lines of the job `go` are given up
        /// after them, with a question to the operator about the work `of`.
        fn refused(&self, (before, calls): (usize, usize), of: &str, go: impl Fn() -> Vec<String>) {
            self.launched();
            *self.away.lock().expect("away") = [(before, calls, Some("perhaps"))].into();
            let lines = go();
            assert!(lines.iter().any(|it| it.starts_with("held ")), "{lines:?}");
            let launched = self.launched();
            assert_eq!(launched.len(), before + calls, "{launched:#?}");
            let run = &self.epic.run;
            let stand = standing(run, &dir(run, 1), of).expect("read").expect("one");
            let ask = stand.ask.expect("a question");
            // The reason is no one's to read on the epic.
            let held = Some("each answer to some work was refused");
            assert_eq!(stand.held.as_deref(), held);
            for said in [
                &format!("{of} of cycle 1 of the epic's final review can't go on after "),
                "epic-generic and epic-generic-alternate and epic-generic-substitute (refused: ",
                "in reviews/",
            ] {
                assert!(ask.contains(said), "{ask}");
            }
            // It is asked again after a pause, which is longer each time, and no question
            // is asked.
            go();
            assert_eq!(self.launched(), Vec::<String>::new());
            let before = run
                .read_kept("refused-again")
                .expect("kept")
                .lines()
                .count();
            let pause = deciding::pause(before);
            assert_eq!(pauses(run, &ask, 1_000), Ok(true));
            assert_eq!(pauses(run, &ask, 999 + pause), Ok(true));
            assert_eq!(run.waiting(), Ok(Vec::new()));
            assert_eq!(pauses(run, &ask, 1_000 + pause), Ok(false));
            let told = run.read_kept("anomalies.md").expect("anomalies");
            assert!(!told.contains("reviewers out since "), "{told}");
        }
    }

    /// The end of a call of `who`, if it runs on Codex at its limit.
    fn at_limit(limited: bool, who: &Party) -> Option<Brought> {
        let why = "You've hit your usage limit".to_owned();
        (limited && who.as_str() == "epic-generic")
            .then(|| brought(Ran::Failed { why }, String::new()))
    }

    /// The end of a call while everybody is `away`.
    fn gone(away: &Mutex<VecDeque<(usize, usize, Option<&'static str>)>>) -> Option<Brought> {
        let mut away = away.lock().expect("away");
        let (before, left, mumbles) = away.front_mut()?;
        let (is_gone, mumbles) = (*before == 0, *mumbles);
        *(if is_gone { left } else { before }) -= 1;
        if away.front().is_some_and(|it| it.1 == 0) {
            away.pop_front();
        }
        drop(away);
        let why = || "exit 1".to_owned();
        is_gone.then(|| {
            mumbles.map_or_else(
                || brought(Ran::Failed { why: why() }, String::new()),
                |says| brought(Ran::Answered, says.to_owned()),
            )
        })
    }

    /// #10657: every answer is refused at the search, at the verdicts and at the check of
    /// the repairs. Each job asks twice as often as for one fault, ends with a question for
    /// the operator, and the next job, made after the answer, goes on.
    #[test]
    fn the_final_review_asks_the_operator_about_refused_answers() {
        let epic = Reviewed::new();
        assert_eq!(epic.review(true), ["asked map"]);
        epic.answers(1);
        epic.refused((0, 12), "round-1", || epic.review(true));
        // At the verdicts, where the one finding is answered by nobody at all.
        epic.refused((1, 20), "round-1", || epic.review(true));
        epic.review(true);
        let run = &epic.epic.run;
        let stand = standing(run, &dir(run, 1), "round-1").expect("read");
        assert_eq!(stand.expect("one").ask, None);
        epic.answers(1);
        epic.repaired();
        epic.refused((0, 16), "checks", || epic.checked());
        assert_eq!(epic.checked(), ["done"]);
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);
    }

    /// Everyone declines a part of the search. That is asked of nobody again by itself: the
    /// session is told, and no pause has the job begun anew.
    #[test]
    fn the_final_review_is_held_where_everyone_declines() {
        let epic = Reviewed::new();
        assert_eq!(epic.review(true), ["asked map"]);
        epic.answers(1);
        epic.launched();
        *epic.away.lock().expect("away") = [(0, 3, Some("declined: a part"))].into();
        let run = &epic.epic.run;
        for calls in [3, 0] {
            let lines = epic.review(true);
            assert!(lines[0].starts_with("held "), "{lines:?}");
            assert_eq!(epic.launched().len(), calls);
            let stand = standing(run, &dir(run, 1), "round-1").expect("read");
            let stand = stand.expect("one");
            assert_eq!(stand.ask, None);
            let held = stand.held.expect("why");
            assert!(
                held.contains("everyone who may do some work declined"),
                "{held}"
            );
        }
    }

    /// #10608: every reviewer is out for three looks at the search, two at the verdicts
    /// and two at the check of the repairs. Each job waits and goes on in its round:
    /// nothing is held for the session, and the operator is told once of each.
    #[test]
    fn the_final_review_waits_for_its_reviewers() {
        let epic = Reviewed::new();
        let run = &epic.epic.run;
        assert_eq!(epic.review(true), ["asked map"]);
        epic.answers(1);
        // The generic reviewer and its two stand-ins, twice each at each look.
        *epic.away.lock().expect("away") = [(0, 18, None), (1, 20, None)].into();
        let lines = epic.review(true);
        assert_eq!(lines, ["asked repairs"]);
        assert_eq!(epic.launched().len(), 18 + 1 + 20 + 2);
        let told = || {
            let text = run.read_kept("anomalies.md").expect("anomalies");
            text.matches("reviewers out since ").count()
        };
        assert_eq!(told(), 2);
        epic.answers(1);
        epic.repaired();
        *epic.away.lock().expect("away") = [(0, 16, None)].into();
        assert_eq!(epic.checked(), ["done"]);
        assert_eq!(epic.launched().len(), 16 + 2);
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);
        assert_eq!(told(), 3);
    }

    /// Codex is at its limit in the final review: the same model on Cursor searches,
    /// gives its verdict beside the peer and checks the repairs. The log names it.
    #[test]
    fn the_alternate_reviews_the_epic_while_codex_is_at_its_limit() {
        let mut epic = Reviewed::new();
        epic.limited = true;
        let calls = |epic: &Reviewed, who: &str| {
            let launched = epic.launched();
            let of = |one: &&String| one.contains(who);
            launched.iter().filter(of).count()
        };
        epic.to_the_end(1, || epic.review(true));
        // The search and its voice.
        assert_eq!(calls(&epic, "epic-generic-alternate"), 2);
        epic.repaired();
        assert_eq!(epic.checked(), ["done"]);
        assert_eq!(calls(&epic, "epic-generic-alternate"), 1);
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);
        let log = crate::implement_epic_commands::checkpoint::step_logs(&epic.epic.run);
        assert!(log.contains("epic-generic-alternate"), "{log}");
        assert!(!log.contains("epic-generic-substitute"), "{log}");
    }

    /// #9562: a round begins only on a complete snapshot. Without one nobody is called.
    #[test]
    fn no_round_begins_without_a_complete_snapshot() {
        let epic = Reviewed::new();
        let own = cycle_dir(&epic.epic.run, 1);
        let refused = || {
            let done = review_at(
                &epic.args(),
                &|_, _, _| panic!("a round began"),
                &epic.pace,
                &Settings::default(),
            );
            let done = done.expect("an answer");
            assert_eq!(done.code, 1);
            let why = "held cycle 1 has no complete snapshot: run `epic-snapshot --cycle 1` first";
            assert_eq!(done.lines, [why]);
        };
        // Something of the epic couldn't be read.
        let file = own.join("snapshot.json");
        let whole = fs::read_to_string(&file).expect("the snapshot");
        let mut snapshot: Snapshot = taken("it", &whole).expect("a snapshot");
        snapshot.missing = vec![Missing {
            what: "a/app#9".to_owned(),
            why: "nobody may read it".to_owned(),
        }];
        let text = write(&snapshot).expect("text");
        fs::write(&file, &text).expect("snapshot");
        fs::write(own.join("snapshot.id"), Digest::of(&text).to_string()).expect("its id");
        refused();
        // There is none at all.
        fs::remove_file(own.join("snapshot.id")).expect("its id");
        fs::remove_file(&file).expect("the snapshot");
        refused();
        assert_eq!(epic.launched(), [""; 0]);
    }

    /// #10608: an obligation that its reviewers answered for and left out is no outage,
    /// so the session hears of it at once.
    #[test]
    fn a_gap_that_nobody_can_close_is_held() {
        let epic = Reviewed::new();
        let gap = Gap {
            reviewer: Party::new("epic-tests").expect("party"),
            assignment: Assignment::new("whole").expect("whole"),
            what: None,
            why: "it left it out".to_owned(),
        };
        let done = review_at(
            &epic.args(),
            &|_, _, _| Ok(Stand::Held(Held::Incomplete(vec![gap.clone()]))),
            &epic.pace,
            &Settings::default(),
        );
        let done = done.expect("grand-review");
        assert_eq!(done.code, 1);
        assert!(
            done.lines[0].starts_with("held 1 obligation(s)"),
            "{done:?}"
        );
    }

    /// #10608: the session winds down in the outage. Its job ends well and holds
    /// nothing, and the next one asks nobody again who has answered.
    #[test]
    fn the_next_session_goes_on_with_the_final_review() {
        let mut epic = Reviewed::new();
        let run = epic.epic.run.clone();
        epic.review(true);
        epic.answers(1);
        *epic.away.lock().expect("away") = [(1, 10, None)].into();
        let draining = run.path("draining");
        let ends = draining.clone();
        epic.pace = Pace::fake_then(1_000_000, move |_| fs::write(&ends, "").expect("draining"));
        // It says what stood before it.
        assert_eq!(epic.review(true), ["asked map"]);
        let stand = standing(&run, &dir(&run, 1), "round-1");
        let stand = stand.expect("read").expect("it stands");
        assert_eq!((stand.held, stand.done), (None, false));
        assert_eq!(epic.launched().len(), 1 + 10);
        fs::remove_file(draining).expect("the next session");
        epic.pace = Pace::fake(1_000_600);
        epic.review(true);
        let launched = epic.launched();
        assert_eq!(launched.len(), 2, "{launched:?}");
        assert!(
            launched.iter().all(|it| it.contains("verdict-1-1")),
            "{launched:?}"
        );
    }

    /// Acceptance 3, 5 and 7 of #9567: the merged result is checked once by both
    /// generic reviewers, against what was agreed. What follows is computed, and a
    /// job that is made again pays for nothing.
    #[test]
    fn the_repairs_of_a_cycle_are_checked_where_they_landed() {
        let epic = Reviewed::new();
        let why = epic.check().expect_err("it still searches");
        assert!(why.contains("before a cycle's search is over"), "{why}");
        let repair = epic.repaired();
        assert_eq!(epic.due(), [Action::Verify { cycle: 1 }]);
        // The job records the landing first, which nothing did yet.
        assert!(epic.epic.landed().get(&repair.mr[0]).is_none());
        assert_eq!(epic.to_the_end(1, || epic.checked()), Vec::<String>::new());
        assert!(epic.epic.landed().get(&repair.mr[0]).is_some());
        assert_eq!(epic.launched(), ["epic-generic Check", "epic-peer Check"]);
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);
        // What `finish` tells the operator of the finding.
        let told = reviewed(&epic.epic.run, BTreeSet::new()).expect("records");
        let [line] = told.findings.as_slice() else {
            panic!("{:?}", told.findings);
        };
        let (issue, pr) = (repair.issue.as_ref().expect("issue"), &repair.mr[0]);
        let what = format!(": {}, {issue}, {pr}, done; checked: it holds", repair.name);
        assert!(
            line.starts_with("a/app C1-R1-F1 ") && line.ends_with(&what),
            "{line}"
        );
        let said = course(&epic.epic.run).expect("a course").decided;
        let line = &said.last().expect("a line").1;
        let log = crate::implement_epic_commands::checkpoint::step_logs(&epic.epic.run);
        assert_eq!(log.matches("round 1: C1 B0\n").count(), 1, "{log}");
        assert_eq!(log.matches(line).count(), 1, "{log}");
        let settled = "round 1: settled 1 claim (1 defect): 1 same verdict, 0 discussed, 0 left open, 2 calls (epic-generic 1, epic-peer 1)";
        assert_eq!(log.matches(settled).count(), 1, "{log}");
        for reason in [
            "repairs 1, critical 1, boundaries changed by 1, conditions not met 0",
            "a critical defect was repaired",
            "changed a shared boundary",
        ] {
            assert!(line.contains(reason), "{line}");
        }
        // A stop came between the record of the check and its posts.
        let run = &epic.epic.run;
        assert_eq!(works(run), Ok(Vec::new()));
        let stand = stand_file(&unit_name(&check_place(&run.epic(), 1).unit));
        fs::remove_file(dir(run, 1).join(stand)).expect("where it stands");
        assert_eq!(works(run), Ok(vec![Work::Repairs]));
        assert_eq!(epic.checked(), ["done"]);
        assert_eq!(works(run), Ok(Vec::new()));
        assert_eq!(epic.launched(), Vec::<String>::new());

        // What the resolution did about it since is told behind that.
        repaired_again(run, APP, None);
        let told = reviewed(run, BTreeSet::new()).expect("records");
        let then = format!(
            "{what}; then `repair` in the resolution: x9, a/app#99, dropped; it changed nothing"
        );
        assert!(told.findings[0].ends_with(&then), "{:?}", told.findings);
    }

    /// What a repair left to another step of its issue is checked with it, as one repair.
    #[test]
    fn the_rest_of_a_repair_is_checked_with_it() {
        let epic = Reviewed::new();
        let repair = epic.repaired();
        epic.lands("b-rest", 13, "one\nthree\nfour\n");
        let run = &epic.epic.run;
        let mut steps = run.table().expect("table").steps;
        let rest = steps.iter_mut().find(|it| it.name == "b-rest");
        rest.expect("the rest").issue.clone_from(&repair.issue);
        epic.epic.save(steps);
        epic.to_the_end(1, || epic.checked());
        let read = with_records(run, |records| Ok(records.read()?.verified)).expect("records");
        let [one] = read[0].repairs.as_slice() else {
            panic!("{:?}", read[0].repairs);
        };
        assert_eq!(one.step, repair.name);
        assert_eq!(one.prs, ["a/app#12", "a/app#13"]);
        let briefs = epic.briefs.lock().expect("briefs").join("\n");
        assert!(briefs.contains("landed as a/app#12, a/app#13"), "{briefs}");
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);
    }

    /// Acceptance 4 of #10655: an earlier larch began a second round of the first cycle.
    /// It is finished, counts like the first, and no other follows it.
    #[test]
    fn a_second_round_of_an_earlier_larch_is_finished() {
        let epic = Reviewed::new();
        epic.to_the_end(1, || epic.review(true));
        let repair = epic.last(2).name;
        epic.moved(Phase::GrandReview, (1, 2));
        let told = epic.epic.verb("next").expect("next").join("\n");
        let runs = "phase grand-review cycle 1 round 2 runs grand-review";
        assert!(told.contains(runs), "{told}");
        epic.launched();
        epic.to_the_end(1, || epic.review(false));
        assert_ne!(epic.launched(), Vec::<String>::new());
        assert_eq!(epic.due(), [Action::Wait(vec![repair.clone()])]);
        epic.moved(Phase::Repairs, (1, 2));
        epic.lands(&repair, 12, "one\nthree\n");
        epic.to_the_end(1, || epic.checked());
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);
        let said = course(&epic.epic.run).expect("a course").decided;
        let said: Vec<&str> = said.iter().map(|it| it.1.as_str()).collect();
        assert_eq!(said[..2], ["round 1: C1 B0", "round 2: C0 B0"]);
    }

    /// #10655: an earlier larch froze a third cycle and asked for its map. It has no
    /// search any more, so nobody is asked, and a late answer is refused. A map says
    /// that the search began, and the other cycles have one.
    #[test]
    fn a_search_that_never_began_asks_nobody() {
        let epic = Reviewed::new();
        let run = &epic.epic.run;
        for (cycle, began, asks) in [(2, false, true), (3, false, false), (3, true, true)] {
            let folder = dir(run, cycle);
            fs::create_dir_all(&folder).expect("a folder");
            let file = folder.join("map.md");
            fs::write(&file, "Judge the map\n").expect("a question");
            let question = asked(run, "map", &file).expect("a question");
            keep(run, &folder, "round-1", Standing::asking(vec![question])).expect("kept");
            if began {
                fs::write(cycle_dir(run, cycle).join("map.json"), "{}").expect("a map");
            }
            let open = open(run, &folder).expect("read");
            assert_eq!(!open.is_empty(), asks, "cycle {cycle}, {began}");
            if !asks {
                let late = take(run, cycle, "round-1/map", "satisfied").expect_err("late");
                assert!(late.contains("is not asked"), "{late}");
            }
        }
    }

    /// What a cycle hands on of a private finding's repair says so, in whatever words.
    fn a_private_repair_is_handed_on_as_private(kind: ForgeKind) {
        for private in [false, true] {
            let mut epic = Reviewed::on(kind);
            let repair = epic.repaired();
            let run = epic.epic.run.clone();
            if private {
                let dir = run.step_dir(&repair.name).expect("a directory");
                fs::write(dir.join("private-C1-R1-F1.md"), "told here").expect("a file");
            }
            // Nobody can tell whether the checker's new claim is about the repair.
            (epic.holds, epic.new) = (false, LOCK);
            epic.to_the_end(1, || epic.checked());
            let left = handed_on(&run, 1).expect("what is left");
            let marks: Vec<bool> = left
                .open
                .iter()
                .map(|it| is_kept_private(&it.item))
                .collect();
            // The defect, what the child's review left, and the new claim.
            assert_eq!(marks, [private; 3], "{:?}", left.open);
            // The next cycle has each of them once.
            let frozen = epic.epic.verb("epic-snapshot --cycle 2");
            frozen.expect("the next snapshot");
            let (next, _) = of_cycle(&run, 2).expect("read").expect("a snapshot");
            for one in &left.open {
                let carried = next.gathered.carried.iter();
                let of_it: Vec<&str> = carried
                    .filter(|it| is_harm(&it.id, &one.item, 1))
                    .map(|it| it.id.as_str())
                    .collect();
                assert_eq!(of_it.len(), 1, "{}: {of_it:?}", one.item);
                assert_eq!(of_it[0].contains("kept-private"), private, "{of_it:?}");
            }
        }
    }

    #[test]
    fn a_private_repair_is_handed_on_as_private_on_github() {
        a_private_repair_is_handed_on_as_private(ForgeKind::GitHub);
    }

    #[test]
    fn a_private_repair_is_handed_on_as_private_on_gitlab() {
        a_private_repair_is_handed_on_as_private(ForgeKind::GitLab);
    }

    /// A standing disagreement on something private is handed on as private too.
    #[test]
    fn a_private_disagreement_says_so() {
        let epic = Reviewed::new();
        epic.to_the_end(1, || epic.review(true));
        let rounds = with_records(&epic.epic.run, |records| past(&records.before(None)?));
        let mut round = rounds.expect("rounds").remove(0);
        round.settlement.items[0].apart = Some("the voices ended apart".to_owned());
        round.settlement.items[0].said[1].verdict.side = Side::Leave;
        let marked = |round: &Past| {
            let all = round.disagreements().expect("disagreements");
            all.iter()
                .map(|it| is_kept_private(&it.item))
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&round), [false]);
        let item = ItemId::new("kept-private.b1.open.R1-B001").expect("an item");
        for claim in &mut round.claims.claims {
            claim.carried.insert(item.clone());
        }
        assert_eq!(marked(&round), [true]);
        // Or its finding is private, by what was said of the defect elsewhere.
        for claim in &mut round.claims.claims {
            claim.carried.clear();
        }
        let kept =
            |round: &Past| kept_back(slice::from_ref(round)).expect("claims")[0].claims[0].kept;
        assert!(!kept(&round));
        round.findings[0].findings[0].private = true;
        assert_eq!(marked(&round), [true]);
        assert!(kept(&round), "who searches later isn't told of it");
        // Or another item of the round that is the same defect has that finding.
        let first = ItemId::new("C1-R0-B009").expect("an item");
        let finding = &mut round.findings[0].findings[0];
        finding.defect = ItemId::new("C1-R1-B009").expect("an item");
        finding.first = Some(first.clone());
        assert_eq!(marked(&round), [false]);
        round.settlement.items[0].known = Some(first.clone());
        round.shown = vec![Earlier {
            id: first,
            title: String::new(),
            failure: String::new(),
            required: String::new(),
            claims: Vec::new(),
            private: false,
        }];
        assert_eq!(marked(&round), [true]);
        // What is filed is no item: a private claim takes along those of the same defect.
        round.settlement.items.clear();
        assert!(!kept(&round));
        let mut other = round.claims.claims[0].clone();
        other.id = ClaimId::new("B099").expect("a claim");
        other.kept = true;
        let Sorting::Ended { groups, .. } = &mut round.claims.sorting else {
            panic!("it is settled")
        };
        groups[0].claims.push(other.id.clone());
        round.claims.claims.push(other);
        assert!(kept(&round));
    }

    /// Put on record that the resolution was to repair the finding `C1-R1-B001` once
    /// more in `project`, as it was `told`, and that nothing of it landed.
    pub(in super::super) fn repaired_again(run: &Run, project: &str, told: Option<Box<Told>>) {
        let open = Open {
            project: project.to_owned(),
            unworded: false,
            finding: Finding {
                number: 1,
                defect: ItemId::new("C1-R1-B001").expect("item"),
                first: None,
                severity: Severity::Critical,
                private: false,
                told,
            },
        };
        let weighed = |by: &str| Weighed {
            by: Party::new(by).expect("party"),
            opinions: (Choice::REMEDIES.into_iter())
                .map(|choice| Opinion {
                    choice,
                    judgment: if choice == Choice::Repair {
                        Judgment::Better
                    } else {
                        Judgment::Worse
                    },
                    why: "because".to_owned(),
                    breaks: "nothing".to_owned(),
                    stands: Vec::new(),
                    plans: if choice == Choice::Repair {
                        vec![Plan {
                            project: project.to_owned(),
                            title: "change it".to_owned(),
                            what: "change it".to_owned(),
                            changes: Vec::new(),
                            reverts: Vec::new(),
                            needs: Vec::new(),
                        }]
                    } else {
                        Vec::new()
                    },
                })
                .collect(),
            leaving: Some(Leaving {
                remains: "as it is".to_owned(),
                unmet: Vec::new(),
                notes: vec![Note {
                    project: project.to_owned(),
                    title: "left".to_owned(),
                    effect: "it is cut".to_owned(),
                    mitigation: "none".to_owned(),
                    changes: Vec::new(),
                }],
            }),
        };
        let events = [
            Event::Froze {
                harms: vec![Harm {
                    open: vec![open],
                    touches: BTreeSet::new(),
                }],
            },
            Event::Judged {
                series: "h1".to_owned(),
                weighed: ["driver", "epic-generic", "epic-peer"]
                    .map(weighed)
                    .to_vec(),
                touches: BTreeSet::new(),
                read: Vec::new(),
            },
            Event::Unlanded {
                number: 1,
                why: "its child was dropped".to_owned(),
            },
        ];
        let ledger = Resolution::new(&run.epic())
            .with(events)
            .expect("it follows");
        let own = epic_resolution::folder(run);
        fs::create_dir_all(&own).expect("folder");
        fs::write(own.join("ledger.json"), write(&ledger).expect("text")).expect("ledger");
        let mut step = Step::new("x9", StepKind::Issue, Some(&format!("{project}#99")));
        (step.state, step.note) = (StepState::Dropped, "repairs X1-F1".to_owned());
        let mut table = run.table().expect("table");
        table.steps.push(step);
        run.save_table(&table).expect("saved");
    }

    /// An epic whose repair fell short, which is a finding of the check. The next cycle
    /// searched while it was filed again, and neither waited. The new child.
    fn fallen_short() -> (Reviewed, Step) {
        let mut epic = Reviewed::new();
        epic.repaired();
        epic.holds = false;
        epic.to_the_end(1, || epic.checked());
        assert_eq!(epic.due(), [Action::Freeze { cycle: 2 }]);

        // The second cycle reads the same as the first here.
        let run = epic.epic.run.clone();
        let (mut snapshot, _) = of_cycle(&run, 1).expect("read").expect("a snapshot");
        snapshot.place.unit = Unit::Epic { cycle: 2 };
        let text = write(&snapshot).expect("text");
        let two = folder(&run).join("cycle-2");
        let trees = epic_snapshot::trees(&run, &two);
        fs::create_dir_all(&two).expect("folder");
        fs::create_dir_all(&trees).expect("folder");
        fs::write(two.join("snapshot.json"), &text).expect("snapshot");
        let id = Digest::of(&text);
        fs::write(two.join("snapshot.id"), format!("{id}\n")).expect("id");
        let questions = serde_json::to_string(&Judged::open(&snapshot, &id)).expect("text");
        fs::write(two.join(TO_JUDGE), questions).expect("questions");
        let tree = trees.join("a~app@main");
        let from = epic.epic.repo(APP).display().to_string();
        git(&two, &["clone", "-q", &from, &tree.display().to_string()]);
        let head = snapshot.revisions[0].head.to_string();
        git(&tree, &["checkout", "-q", "--detach", &head]);
        epic.moved(Phase::GrandReview, (2, 1));
        let place = check_place(&run.epic(), 1);
        let search = Action::Search { cycle: 2, round: 1 };
        assert_eq!(epic.due(), [Action::Repair(place), search]);
        assert_eq!(epic.review(false), ["asked map"]);
        let names = epic.answers(2);
        assert_eq!(names, ["file-@repairs-1.repairs-1/repairs", "round-1/map"]);
        epic.last(2);
        assert!(epic.review(false).contains(&"done".to_owned()));
        let again = epic.last(3);
        assert_eq!(epic.due(), [Action::Wait(vec![again.name.clone()])]);
        (epic, again)
    }

    /// Acceptance 7, 8 and 9.
    #[test]
    fn a_failed_repair_is_filed_beside_the_next_round() {
        let (mut epic, again) = fallen_short();
        let run = epic.epic.run.clone();
        // The first cycle's map alone has the interface that this repair changes.
        epic.moved(Phase::Repairs, (2, 1));
        epic.lands(&again.name, 14, "one\nfour\n");
        epic.holds = true;
        epic.to_the_end(2, || epic.checked());
        let said = course(&run).expect("a course").decided;
        let line = &said.last().expect("a line").1;
        assert!(line.contains("boundaries changed by 1"), "{line}");
    }

    /// #10649: what the check found insufficient ends no child of it. A PR that landed
    /// later does, and so does the owner's evidence that the check is wrong, which the
    /// next check reads.
    #[test]
    fn a_child_isnt_done_by_what_fell_short() {
        let (mut epic, again) = fallen_short();
        let run = epic.epic.run.clone();
        let step = run.step_dir(&again.name).expect("its folder");
        let record = |done_by: &str| {
            let name = &again.name;
            let number = requests_of(&step).expect("requests").len() + 1;
            let number = u32::try_from(number).expect("few");
            let (session, key) = run.session();
            let of = run.dir.display().to_string();
            let by = (of.as_str(), session, key.as_str());
            let mut request = Request::start(by, (name, number, "owner"), Cause::Begin, 1);
            request.given = Some(1);
            save(&step, &request).expect("a request");
            let text = format!(
                "handback: 3\nrequest: {name}.{number}\nstep: {name}\nverdict: already-done\nmr: -\nhead: -\ndone_by: {done_by}\nend: handback\n"
            );
            let account = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
            fs::write(step.join("account.md"), account.concat()).expect("account");
            fs::write(step.join("handback.md"), &text).expect("hand-back");
            // The owner hears of it in its own turn already.
            let heard = tell_owner(&run, &again, &text);
            let run = run.dir.clone();
            let step = again.name.clone();
            let done = record(&StepOnlyArgs { run, step });
            assert_eq!(heard.is_err(), done.is_err(), "{heard:?} {done:?}");
            done
        };
        let refused = |done_by: &str, why: &str| {
            let done = record(done_by);
            let said = done.map_or_else(|why| why, |it| it.lines.join("\n"));
            assert!(said.contains(why), "{said}");
            assert!(said.contains("hand back `done_by: check wrong`"), "{said}");
            assert!(!said.contains("line 1"), "its words may be private: {said}");
        };
        let old = epic.epic.pr(APP, 12);
        refused(&old, "a/app#12 had landed before that check");
        // One that came in with the old one, which was squashed.
        let app = epic.epic.app();
        epic.epic
            .open(app, 20, "main", &[&[("src/b.rs", "inner\n")]]);
        let inner = epic.epic.pr(app, 20);
        let head = epic.epic.looped.world.forge.state().changes[&inner]
            .head
            .clone();
        epic.epic.merged(app, 20, &head);
        let text = run.read_kept("landed").expect("the landings");
        let mut landed = Landings::parse(&text).expect("landings");
        let mut one = landed.get(&old).expect("the old one").clone();
        (one.pr, one.within) = (inner.clone(), Some(old.clone()));
        one.last = Some(head);
        landed.landings.push(one);
        run.write("landed", &landed.render()).expect("landings");
        refused(&inner, "a/app#20 had landed before that check");
        refused("nothing to change", "no PR is named");
        refused("check wrong", "has no evidence");
        for op in [Op::AlreadyDone(old), Op::Done("nothing".to_owned())] {
            let forge = &epic.epic.looped.world.forge;
            let done = block_on(step_op(forge.as_ref(), &run, &again.name, &op));
            assert!(done.expect_err("refused").contains("still open"));
        }
        epic.epic.squashed(APP, 14, &[("src/a.rs", "one\nfour\n")]);
        let later = epic.epic.pr(APP, 14);
        let change = block_on(epic.epic.looped.world.forge.read_change(&later)).expect("the PR");
        let forge = epic.epic.looped.world.forge.as_ref();
        let by = refusal(forge, &run, &again, By::Change(&change));
        assert_eq!(block_on(by), Ok(None));

        fs::write(step.join("check-wrong.md"), "The cut is refused.\n").expect("evidence");
        let done = record("check wrong").expect("recorded");
        assert!(
            done.lines.contains(&"next already-done".to_owned()),
            "{done:?}"
        );
        epic.moved(Phase::Repairs, (2, 1));
        epic.holds = true;
        epic.to_the_end(2, || epic.checked());
        let told = epic.briefs.lock().expect("briefs").join("\n");
        assert!(
            told.contains("holds that the check before was wrong"),
            "{told}"
        );
        assert!(told.contains("> The cut is refused."), "{told}");
    }

    const YES: &str = "end step";

    /// A repair child under way whose finding the last check found open (#10700).
    struct Ending {
        epic: Reviewed,
        name: String,
        issue: String,
    }

    impl Ending {
        fn new() -> Self {
            let (epic, again) = fallen_short();
            let (name, issue) = (again.name, again.issue.expect("its issue"));
            let it = Self { epic, name, issue };
            it.changed(|step| step.state = StepState::Doing);
            it
        }

        fn run(&self) -> &Run {
            &self.epic.epic.run
        }

        fn forge(&self) -> &FakeRunForge {
            &self.epic.epic.looped.world.forge
        }

        fn end(&self, reference: &str) -> Verb {
            end(self.run(), &self.name, reference, &Pace::fake(0))
        }

        /// Save the step as `change` makes it. The table that was there.
        fn changed(&self, change: impl FnOnce(&mut Step)) -> StateTable {
            let before = self.run().table().expect("table");
            let mut table = before.clone();
            change(table.get_mut(&self.name).expect("the step"));
            self.run().save_table(&table).expect("table");
            before
        }

        fn step(&self) -> Step {
            let table = self.run().table().expect("table");
            table.get(&self.name).expect("the step").clone()
        }

        fn dir(&self) -> PathBuf {
            self.run().step_dir(&self.name).expect("its folder")
        }

        fn all(&self) -> (StateTable, Vec<WaitingRow>, usize, String, RunLists) {
            let run = self.run();
            let log = fs::read_to_string(self.dir().join("log.md")).unwrap_or_default();
            let comments = self.forge().state().issues[&self.issue].comments.len();
            let (table, rows) = (run.table().expect("table"), run.waiting().expect("rows"));
            (table, rows, comments, log, run.lists().expect("lists"))
        }

        /// Refused for `why`, and nothing was written.
        fn refuses(&self, reference: &str, why: &str) {
            let before = self.all();
            let said = self.end(reference).expect_err("refused");
            assert!(said.contains(why), "{said}");
            assert_eq!(self.all(), before, "{said}");
        }

        fn why(&self, reference: &str) -> String {
            let rows = self.run().waiting().expect("rows");
            let row = rows.iter().find(|it| it.reference == reference);
            row.expect("its row").why.clone()
        }

        /// The operator says `text`, shown `question`.
        fn answer(&self, reference: &str, text: &str, question: &str) -> Result<(), String> {
            let input = Input {
                id: format!("{reference} {text}"),
                asked: Some(format!("{reference}: {question}")),
                text: text.to_owned(),
            };
            let dir = self.epic.epic.looped.dir();
            let pace = Pace::fake(0);
            record_answer_from(&dir, reference, text, None, &[input], &pace).map(drop)
        }

        /// The question is asked and answered [`YES`].
        fn is_answered(&self) {
            self.end("-").expect("asked");
            self.answer("q1", YES, &self.why("q1")).expect("an answer");
        }

        fn settles(&self, reference: &str, withdrawn: Option<&str>) -> Verb {
            settle_two(self.run(), reference, None, withdrawn, &Pace::fake(0))
        }
    }

    /// #10700: nothing but the operator's own answer to larch's question about the step as
    /// it is ends it so.
    #[test]
    fn a_child_that_fell_short_ends_on_the_operators_word_alone() {
        let it = Ending::new();
        it.refuses("q1", "doesn't ask whether to end");
        assert_eq!(it.end("-").expect("asked").lines, ["waiting q1 added"]);
        assert!(
            it.why("q1")
                .contains("repairs of cycle 1 found it insufficient")
        );
        assert_eq!(it.end("-").expect("again").lines, ["waiting q1 kept"]);
        it.refuses("q1", "isn't recorded");
        // Only the question whole and alone may have been answered so.
        let refusal = it.answer("q1", YES, "Is it done?").expect_err("not shown");
        assert!(refusal.contains("nothing recorded"), "{refusal}");
        it.answer("q1", "end step once it is read", &it.why("q1"))
            .expect("other words");
        it.refuses("q1", "is not `end step`");
        it.settles("q1", None).expect("settled");

        // Taken back, and listed again as by a lost session.
        it.end("-").expect("asked");
        it.answer("q2", YES, &it.why("q2")).expect("an answer");
        let early = it.settles("q2", None).expect_err("it ends the step");
        assert!(early.contains("`step done"), "{early}");
        let listed = it.run().waiting().expect("rows");
        it.settles("q2", Some("wait")).expect("taken back");
        it.run().save_waiting(&listed).expect("rows");
        it.refuses("q2", "was taken back");
        it.run().save_waiting(&[]).expect("rows");

        // Given before the last check, or of another step.
        let old = question(&it.name, &it.issue, None);
        let other = question("s9", &it.issue, Some("check of the repairs of cycle 1"));
        for (at, asks) in ["q3", "q4"].into_iter().zip([old, other]) {
            ask_once(it.run(), std::slice::from_ref(&it.name), &asks).expect("asked");
            it.answer(at, YES, &asks).expect("an answer");
            it.refuses(at, "doesn't ask whether to end");
        }
    }

    /// The same of a step that isn't as it has to be.
    #[test]
    fn no_word_ends_a_child_that_may_go_on() {
        let it = Ending::new();
        it.is_answered();
        let before = it.changed(|step| step.state = StepState::Todo);
        it.refuses("q1", "ends a step in doing");
        it.run().save_table(&before).expect("table");

        let idle = it.run().lists().expect("lists");
        let mut lists = idle.clone();
        lists.running.push(it.name.clone());
        it.run().save_lists(&lists).expect("lists");
        it.refuses("q1", "its owner may be at work");
        it.run().save_lists(&idle).expect("lists");

        // A PR that no hand-back named, and one on the row.
        let (_, number) = it.issue.split_once('#').expect("a number");
        let pr = "a/app#77";
        it.forge()
            .add_change(pr, &format!("{number}-fix"), &"7".repeat(40));
        let said = format!("Part of {}.", it.issue);
        let mut state = it.forge().state();
        state.changes.get_mut(pr).expect("a PR").description = said;
        drop(state);
        let reserved = it.dir().join("round-1");
        fs::write(&reserved, format!("2027-01-01T00:00:00Z\t{pr}\n")).expect("a reservation");
        it.refuses("q1", "it isn't closed");
        it.refuses("-", "it isn't closed");
        fs::remove_file(&reserved).expect("a reservation");
        it.changed(|step| step.mr = vec![pr.to_owned()]);
        it.refuses("q1", "it isn't closed");

        // The review's records are on another machine.
        let (here, away) = (folder(it.run()), folder(it.run()).with_extension("away"));
        fs::rename(&here, &away).expect("the records");
        it.refuses("q1", "lacks the review's records");
        fs::rename(&away, &here).expect("the records");

        // One that was closed without a merge is no open PR.
        let mut state = it.forge().state();
        state.changes.get_mut(pr).expect("a PR").state = ChangeState::Closed;
        drop(state);
        it.end("q1").expect("ended");
        assert_eq!((it.step().state, it.step().mr), (StepState::Done, vec![]));
    }

    /// An ending that was cut off is finished once, and nothing but the operator's answer
    /// makes one.
    #[test]
    fn an_ending_by_the_operators_word_is_finished_once() {
        let it = Ending::new();
        it.is_answered();
        let entry = format!("ended by the operator q1 of {}", it.issue);
        let before = it.changed(|step| step.note = format!("{}; {entry}", step.note));
        assert_eq!(it.run().table().expect("table"), before);

        // Cut off after the step was saved, and before the comment.
        let (listed, lists) = (
            it.run().waiting().expect("rows"),
            it.run().lists().expect("lists"),
        );
        let denied = "post_comment".to_owned();
        it.forge().state().denied.insert(denied.clone());
        it.end("q1").expect_err("no comment");
        it.run().save_waiting(&listed).expect("rows");
        it.run().save_lists(&lists).expect("lists");
        it.forge().state().denied.remove(&denied);
        let late = it.settles("q1", Some("late")).expect_err("it counts");
        assert!(late.contains("settles it"), "{late}");
        // The entry outlives another note, and closes no other issue.
        it.changed(|step| step.note = "words".to_owned());
        assert!(it.step().note.contains(&entry), "{}", it.step().note);
        let before = it.changed(|step| step.issue = Some("a/app#3".to_owned()));
        it.refuses("q1", "has another issue now");
        it.run().save_table(&before).expect("table");

        it.end("q1").expect("finished");
        it.end("q1").expect("nothing more");
        let (_, rows, comments, log, lists) = it.all();
        assert_eq!(
            (it.step().state, rows, comments),
            (StepState::Done, vec![], 1)
        );
        assert!(lists.finished.contains(&it.name), "{lists:?}");
        assert!(!lists.running.contains(&it.name), "{lists:?}");
        assert_eq!(log.matches("The operator ended step").count(), 1, "{log}");
        assert_eq!(log.matches("answer: q1").count(), 1, "{log}");
        it.refuses("q2", "is in done");
    }

    /// Acceptance 9 and 10: what lands once the last cycle is over gets its check by
    /// the generic reviewer, in the closing too, and a defect of it is left to the
    /// resolution.
    #[test]
    fn late_work_is_checked_in_the_closing() {
        let mut epic = Reviewed::new();
        epic.to_the_end(1, || epic.review(false));
        for phase in [Phase::Resolution, Phase::Closing] {
            epic.moved(phase, (1, 1));
        }
        assert_eq!(epic.due(), [Action::Resolve(Vec::new())]);
        epic.lands("late", 13, "one\nlate\n");
        let prs = vec!["a/app#13".to_owned()];
        // Known before its landing is on record.
        assert_eq!(epic.due(), [Action::CheckLate(prs.clone())]);
        let work = Work::Late { number: 1, prs };
        assert_eq!(works(&epic.epic.run), Ok(vec![work]));
        assert_eq!(position(&epic.epic.run), Ok(None));
        epic.launched();
        // Nobody is asked about a change that the forge doesn't show.
        let forge = &epic.epic.looped.world.forge;
        let change = forge.state().changes.remove("a/app#13");
        let lines = epic.checked().join("\n");
        assert!(lines.contains("nobody can check a/app#13"), "{lines}");
        assert_eq!(epic.launched(), Vec::<String>::new());
        let mut state = forge.state();
        state
            .changes
            .insert("a/app#13".to_owned(), change.expect("the PR"));
        drop(state);

        (epic.new, epic.holds) = (LOCK, false);
        // The voices settle what it found, and the driver is asked nothing.
        assert_eq!(epic.checked(), ["done"]);
        assert_eq!(position(&epic.epic.run), Ok(None));
        let mut launched = epic.launched();
        launched.retain(|it| it.ends_with(" Check"));
        assert_eq!(launched, ["epic-generic Check"]);
        let due = epic.due();
        let [Action::Resolve(harms)] = due.as_slice() else {
            panic!("{due:?}");
        };
        // Nobody knows what the review of the late child left, and that isn't well. It
        // names whose review it was (#10476).
        assert_eq!(harms[0].prs, ["a/app#13"]);
        let harms: Vec<&str> = harms.iter().map(|it| it.defect.as_str()).collect();
        assert_eq!(harms, ["late.no-remainder", "closing-late-1-R1-B001"]);
        assert_eq!(epic.checked(), ["done"]);
    }

    /// A new defect is of the one late PR that changed its file, unless another's commits
    /// aren't all known: what is missing may have changed it too.
    #[test]
    fn a_late_defect_is_of_no_pr_while_anothers_commits_are_missing() {
        for is_whole in [true, false] {
            let mut epic = Reviewed::new();
            epic.to_the_end(1, || epic.review(false));
            for phase in [Phase::Resolution, Phase::Closing] {
                epic.moved(phase, (1, 1));
            }
            epic.lands("late", 13, "one\nlate\n");
            let app = epic.epic.app();
            epic.epic.squashed(app, 14, &[("b.txt", "b\n")]);
            let mut row = epic.epic.step("later", StepKind::Issue, &[14]);
            row.state = StepState::Done;
            let mut steps = epic.epic.run.table().expect("table").steps;
            steps.push(row);
            epic.epic.save(steps);
            let mut landed = epic.epic.record();
            if !is_whole {
                let one = landed.landings.iter_mut().find(|it| it.pr == "a/app#14");
                let one = one.expect("the landing");
                one.how = How::Rebase;
                one.sure = Sure::Partly("1 of the PR's commits are not found".to_owned());
                let run = &epic.epic.run;
                run.write("landed", &landed.render()).expect("landings");
            }
            (epic.new, epic.holds) = (LOCK, true);
            epic.to_the_end(1, || epic.checked());
            let due = epic.due();
            let [Action::Resolve(harms)] = due.as_slice() else {
                panic!("{due:?}");
            };
            let new = harms.iter().find(|it| it.defect.as_str().contains("-B001"));
            let expected: &[&str] = if is_whole { &["a/app#13"] } else { &[] };
            assert_eq!(new.expect("the defect").prs, expected);
        }
    }

    /// The check of late work says whether its step's review is kept on this machine, be
    /// there something that it left or not.
    #[test]
    fn late_work_of_a_private_repair_is_checked_as_private() {
        for private in [false, true] {
            let mut epic = Reviewed::new();
            epic.to_the_end(1, || epic.review(false));
            for phase in [Phase::Resolution, Phase::Closing] {
                epic.moved(phase, (1, 1));
            }
            epic.lands("late", 13, "one\nlate\n");
            let run = epic.epic.run.clone();
            if private {
                let dir = run.step_dir("late").expect("a directory");
                fs::write(dir.join("private-C1-R1-F1.md"), "told here").expect("a file");
            }
            (epic.new, epic.holds) = (LOCK, false);
            epic.checked();
            let all = fs::read_dir(folder(&run)).expect("the checks");
            let all = all.map(|it| it.expect("a check").path());
            let mut late = all.filter(|it| it.to_string_lossy().contains("late-1"));
            let subject = late.find_map(|it| fs::read_to_string(it.join(SUBJECT)).ok());
            let subject = subject.expect("what it reads");
            assert_eq!(subject.contains("\"kept\": true"), private, "{subject}");
        }
    }

    /// #9568: a repair that fell short in the last cycle is a harm of the resolution,
    /// with the condition that was settled for it.
    #[test]
    fn what_the_last_cycle_left_is_the_first_inventory() {
        let mut epic = Reviewed::new();
        epic.repaired();
        epic.holds = false;
        epic.to_the_end(1, || epic.checked());
        epic.moved(Phase::Resolution, (1, 1));
        let done = epic.epic.verb("grand-resolve").expect("grand-resolve");
        assert_eq!(done, ["asked harms-1"]);
        let run = &epic.epic.run;
        let asked = open(run, &dir(run, 1)).expect("read");
        let (_, asked) = asked_in(&asked[0]).expect("a question");
        let request = fs::read_to_string(folder(run).join(&asked.file)).expect("request");
        for line in [
            format!("## C1-R1-B001 in {APP}"),
            "> required: None of this happens any more".to_owned(),
        ] {
            assert!(request.contains(&line), "{line} in {request}");
        }
    }

    /// What a remedy left of its issue is checked with the remedy, and not as late work.
    #[test]
    fn the_rest_of_a_remedy_is_no_late_work() {
        let epic = Reviewed::new();
        epic.to_the_end(1, || epic.review(false));
        repaired_again(&epic.epic.run, APP, None);
        epic.moved(Phase::Resolution, (1, 1));
        epic.lands("rest", 13, "one\nrest\n");
        let is_late = |it: &Action| matches!(it, Action::CheckLate(_));
        assert!(epic.due().iter().any(is_late));
        let run = &epic.epic.run;
        let mut table = run.table().expect("table");
        table.get_mut("rest").expect("step").issue = Some(format!("{APP}#99"));
        run.save_table(&table).expect("saved");
        assert!(!epic.due().iter().any(is_late), "{:?}", epic.due());
    }

    /// Every project is frozen where the forge shows it, and stays so in its folder.
    fn a_check_reads_every_project(kind: ForgeKind) {
        let mut review = Landed::landed(kind);
        set_test_programs(Arc::new(RecordedGit::new("epic_check")));
        let before = review.snapshot(1).revisions;
        let before: Vec<Revision> = before.iter().map(Pinned::revision).collect();
        let (app, lib) = review.projects();
        review.land(app, 3, 15, &[("a.txt", "a\nb\nc\ne5\n")]);
        let run = &review.epic.run;
        let frozen = |name: &str| {
            let forge = review.epic.looped.world.dyn_forge();
            block_on(freeze(forge, run, &run.dir.join(name), &before)).expect("frozen")
        };
        let one = frozen("one");
        let main = [app, lib].map(|it| review.epic.git(it, &["rev-parse", "main"]));
        let heads: Vec<&str> = one.revisions.iter().map(|it| it.head.as_str()).collect();
        assert_eq!(heads, main);
        assert!(one.changes[0].own.contains("+e5"), "{}", one.changes[0].own);
        assert_eq!(one.changes[1].files, []);
        for revision in &one.revisions {
            assert!(one.trees.join(&revision.of).is_dir());
        }
        review.epic.on_main(app, "later", &[("a.txt", "later\n")]);
        assert_eq!(frozen("one").revisions, one.revisions);
        assert_ne!(frozen("two").revisions, one.revisions);
    }

    /// What others landed between two looks is theirs, and a file of both is of both.
    #[test]
    fn a_check_tells_the_work_of_others_from_the_epics() {
        let mut review = Landed::landed(ForgeKind::GitHub);
        set_test_programs(Arc::new(RecordedGit::new("epic_check")));
        let before = review.snapshot(1).revisions;
        let before: Vec<Revision> = before.iter().map(Pinned::revision).collect();
        let (app, _) = review.projects();
        let epic = &review.epic;
        let first = epic.on_main(app, "theirs", &[("b.txt", "b\n"), ("both.txt", "1\n")]);
        review.land(app, 3, 15, &[("c.txt", "c\n"), ("both.txt", "1\n2\n")]);
        let own = review.epic.git(app, &["rev-parse", "main"]);
        review.epic.on_main(app, "more", &[("d.txt", "d\n")]);
        review.land(app, 3, 16, &[("e.txt", "e\n")]);
        let run = &review.epic.run;
        let forge = review.epic.looped.world.dyn_forge();
        let frozen = block_on(freeze(forge, run, &run.dir.join("one"), &before)).expect("frozen");
        let change = &frozen.changes[0];
        let files: Vec<(Origin, &str)> = (change.files.iter())
            .map(|(origin, path)| (*origin, path.as_str()))
            .collect();
        let expected = [
            (Origin::Target, "b.txt"),
            (Origin::Both, "both.txt"),
            (Origin::Own, "c.txt"),
            (Origin::Target, "d.txt"),
            (Origin::Own, "e.txt"),
        ];
        assert_eq!(files, expected);
        assert!(!change.own.contains("b.txt") && !change.own.contains("d.txt"));
        assert!(change.target.contains("b.txt") && change.target.contains("d.txt"));
        let of = |id: &str| {
            let mut all = change.pushes[0].commits.iter();
            all.find(|it| it.1.as_str() == id).map(|it| it.0)
        };
        let origins = (of(&first), of(&own));
        assert_eq!(origins, (Some(Origin::Target), Some(Origin::Own)));
    }

    /// What a check of `before` reads in the first project, frozen in the folder `name`.
    fn of_app(review: &Landed, name: &str, before: &[Revision]) -> Result<PrChange, String> {
        let run = &review.epic.run;
        let forge = review.epic.looped.world.dyn_forge();
        let frozen = block_on(freeze(forge, run, &run.dir.join(name), before))?;
        Ok(frozen.changes.into_iter().next().expect("a change"))
    }

    /// Two landings of the epic with another's commit between them. What was read before.
    fn two_landings() -> (Landed, Vec<Revision>) {
        let mut review = Landed::landed(ForgeKind::GitHub);
        set_test_programs(Arc::new(RecordedGit::new("epic_check")));
        let before = review.snapshot(1).revisions;
        let before = before.iter().map(Pinned::revision).collect();
        let app = review.projects().0;
        review.land(app, 3, 15, &[("c.txt", "c\n")]);
        review.epic.on_main(app, "theirs", &[("d.txt", "d\n")]);
        review.land(app, 3, 16, &[("e.txt", "e\n")]);
        (review, before)
    }

    /// Nobody can tell the commits of the landing of PR `number` any more.
    fn unsure(review: &Landed, number: u32, sure: Sure, how: How) {
        let mut landed = review.epic.landed();
        let pr = review.epic.pr(review.projects().0, number);
        let one = landed.landings.iter_mut().find(|it| it.pr == pr);
        let one = one.expect("the landing");
        (one.sure, one.how) = (sure, how);
        let run = &review.epic.run;
        run.write("landed", &landed.render()).expect("landings");
    }

    /// The commits of a landing are read once for a check: whoever reads later, or again,
    /// is told the same of them.
    #[test]
    fn a_check_keeps_whose_each_change_is() {
        let (review, before) = two_landings();
        let first = of_app(&review, "one", &before).expect("frozen");
        unsure(&review, 15, Sure::Unknown("lost".to_owned()), How::Squash);
        assert_eq!(of_app(&review, "one", &before), Ok(first.clone()));
        assert_ne!(of_app(&review, "two", &before), Ok(first));
        // A check that an earlier build began was told that all of it is the epic's.
        let pinned = review.epic.run.dir.join("one/pinned.json");
        let text = fs::read_to_string(&pinned).expect("the commits");
        let mut kept: serde_json::Value = serde_json::from_str(&text).expect("the commits");
        for one in kept["targets"].as_array_mut().expect("the branches") {
            one.as_object_mut().expect("a branch").remove("landed");
        }
        fs::write(&pinned, kept.to_string()).expect("the commits");
        let change = of_app(&review, "one", &before).expect("frozen");
        assert!(
            change
                .files
                .iter()
                .all(|(origin, _)| *origin == Origin::Own)
        );
        assert_eq!(change.target, "");
    }

    /// Where the commits of a landing aren't known, or not all of them, nothing else is
    /// called the work of others.
    #[test]
    fn a_check_says_where_nobody_knows_whose_a_change_is() {
        let (review, before) = two_landings();
        for (name, sure, how, own) in [
            (
                "unknown",
                Sure::Unknown("lost".to_owned()),
                How::Squash,
                Origin::Unknown,
            ),
            (
                "partly",
                Sure::Partly("one is lost".to_owned()),
                How::Rebase,
                Origin::Own,
            ),
        ] {
            unsure(&review, 15, sure, how);
            let change = of_app(&review, name, &before).expect("frozen");
            let files: Vec<(Origin, &str)> = (change.files.iter())
                .map(|(origin, path)| (*origin, path.as_str()))
                .collect();
            let expected = [
                (own, "c.txt"),
                (Origin::Unknown, "d.txt"),
                (Origin::Own, "e.txt"),
            ];
            assert_eq!(files, expected, "{name}");
            assert_eq!(change.target, "");
            for path in ["c.txt", "d.txt", "e.txt"] {
                assert!(change.own.contains(path), "{name}: {path}");
            }
            let commits = change.pushes[0].commits.iter().map(|it| it.0);
            assert_eq!(
                commits.collect::<Vec<_>>(),
                [own, Origin::Unknown, Origin::Own]
            );
        }
    }

    /// Only the merges that the epic landed are told as its own.
    #[test]
    fn a_check_reads_no_merge_of_others_as_the_epics() {
        let (review, before) = two_landings();
        let app = review.projects().0;
        let epic = &review.epic;
        let merge = |branch: &str, path: &str| {
            epic.git(app, &["checkout", "-q", "-b", branch]);
            epic.commit(app, "one side", &[(path, "one\n")]);
            epic.on_main(app, "other side", &[("o.txt", branch)]);
            epic.git(app, &["merge", "-q", "--no-ff", "--no-commit", branch]);
            epic.commit(app, "by hand", &[(path, "by hand\n")]);
            epic.shown(app)
        };
        merge("theirs", "theirs.txt");
        epic.open(app, 17, "main", &[&[("x.txt", "x\n")]]);
        let from = epic.git(app, &["rev-parse", "main"]);
        epic.git(app, &["merge", "-q", "--no-ff", "--no-commit", "b17"]);
        let ours = epic.commit(app, "land 17", &[("x.txt", "x by hand\n")]);
        epic.merged(app, 17, &ours);
        let mut table = epic.run.table().expect("table");
        table.steps.push(epic.step("s3-17", StepKind::Issue, &[17]));
        epic.save(table.steps);
        let landed = epic.record();
        let range = landed.get(&epic.pr(app, 17)).and_then(Landing::range);
        assert_eq!(range, Some((&*from, &*ours)));
        let change = of_app(&review, "one", &before).expect("frozen");
        let merges = change.resolutions.lines();
        let merges = merges.filter_map(|it| it.strip_prefix("merge ")?.split(' ').next());
        assert_eq!(merges.collect::<Vec<_>>(), [&*ours]);
    }

    /// A repair whose branch was deleted before its landing was recorded is read at its
    /// own commit, and a check that can't read it gives nothing.
    #[test]
    fn a_check_reads_a_repair_on_a_branch_that_was_gone_at_once() {
        let (review, before) = two_landings();
        let app = review.projects().0;
        let epic = &review.epic;
        let commit = epic.squashed(app, 17, &[("x.txt", "x\n")]);
        let mut table = epic.run.table().expect("table");
        table.steps.push(epic.step("s3-17", StepKind::Issue, &[17]));
        epic.save(table.steps);
        let mut state = epic.looped.world.forge.state();
        state.branches.remove(&format!("{app}:main"));
        drop(state);
        let mut landed = epic.record();
        let change = of_app(&review, "one", &before).expect("frozen");
        assert_eq!(change.now.head.as_str(), commit);
        assert!(change.own.contains("x.txt"), "{}", change.own);
        let one = landed.landings.last_mut().expect("the landing");
        // The forge had no commit of it.
        (one.sure, one.last) = (Sure::Unknown(GONE.to_owned()), None);
        let text = landed.render();
        epic.run.write("landed", &text).expect("landings");
        let why = of_app(&review, "two", &before).expect_err("no commit");
        assert!(why.contains("nobody knows which commits"), "{why}");
        // Nor is one left out of which a branch without a record has the commit.
        let one = landed.landings.last_mut().expect("the landing");
        one.sure = Sure::Unknown("the forge names no commit that it began at".to_owned());
        one.branch = "next".to_owned();
        (one.before, one.last) = (None, Some(commit));
        let text = landed.render();
        epic.run.write("landed", &text).expect("landings");
        let why = of_app(&review, "three", &before).expect_err("no branch");
        assert!(why.contains("landed in next"), "{why}");
    }

    /// A branch that was deleted after the epic landed in it is read at the last commit
    /// that the epic knows of it.
    #[test]
    fn a_check_reads_a_branch_that_is_gone() {
        let mut review = Landed::landed(ForgeKind::GitHub);
        set_test_programs(Arc::new(RecordedGit::new("epic_check")));
        let (app, _) = review.projects();
        let old = review.snapshot(1).revisions;
        let old: Vec<Revision> = old.iter().map(Pinned::revision).collect();
        review.land(app, 3, 15, &[("a.txt", "a\nb\nc\ne5\n")]);
        let seen = review.epic.git(app, &["rev-parse", "main"]);
        let later = review.epic.on_main(app, "later", &[("b.txt", "b\n")]);
        let read_later = Revision {
            head: Commit::new(&later).expect("a commit"),
            ..old[0].clone()
        };
        let mut state = review.epic.looped.world.forge.state();
        state.branches.remove(&format!("{app}:main"));
        drop(state);
        let run = &review.epic.run;
        let head = |name: &str, before: &[Revision]| {
            let forge = review.epic.looped.world.dyn_forge();
            let frozen = block_on(freeze(forge, run, &run.dir.join(name), before));
            frozen.expect("frozen").revisions[0].head.to_string()
        };
        assert_eq!(head("none", &[]), seen);
        assert_eq!(head("before", &old), seen);
        assert_eq!(head("after", &[read_later]), later);
        // The branch was put back and went on without what was read.
        let apart = review.epic.squashed(app, 18, &[("d.txt", "d\n")]);
        let apart = Revision {
            head: Commit::new(&apart).expect("a commit"),
            ..old[0].clone()
        };
        review.epic.git(app, &["reset", "-q", "--hard", &seen]);
        let on = review.epic.on_main(app, "on", &[("f.txt", "f\n")]);
        let mut landed = review.epic.landed();
        let target = landed.targets.iter_mut().find(|it| it.project == app);
        target.expect("the branch").seen = on;
        let mut state = review.epic.looped.world.forge.state();
        state.branches.remove(&format!("{app}:main"));
        drop(state);
        run.write("landed", &landed.render()).expect("landings");
        let forge = review.epic.looped.world.dyn_forge();
        let why = block_on(freeze(forge, run, &run.dir.join("apart"), &[apart]));
        let why = why.err().expect("two histories");
        assert!(why.contains("don't hold each other"), "{why}");
    }

    #[test]
    fn a_check_reads_every_project_on_github() {
        a_check_reads_every_project(ForgeKind::GitHub);
    }

    #[test]
    fn a_check_reads_every_project_on_gitlab() {
        a_check_reads_every_project(ForgeKind::GitLab);
    }
}
