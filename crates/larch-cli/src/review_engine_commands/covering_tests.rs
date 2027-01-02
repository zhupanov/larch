#[cfg(test)]
mod review_engine_covering_tests {
    use super::super::{
        covering::{Cover, Covered, cover},
        driving::{Brought, CONVERSATION, Ended, Out, Work, drive, untaken},
        keeping_tests::review_engine_keeping_tests::ledger,
        outages::{GivenUp, Waits, given_up, is_declined_by_all, is_question, question, told},
    };
    use crate::implement_epic_commands::account::infrastructure_stop;
    use larch_core::{
        implement_epic::{cost::prices::Billing, panel_answer::Fault},
        review_engine::{
            call::{CallId, Duty},
            conversation::{
                ATTEMPTS, Began, Conversation, ConversationId, DECLINED, End, Launch, PASSED, Ran,
                RunsOn, Spent, State,
            },
            panel::{Panel, Reviewer, SHIPPED},
            record::{read, write},
            subject::{Assignment, Party, Place, Unit},
        },
    };
    use larch_test_support::RunFolder;
    use std::{
        cell::{Cell, RefCell},
        fs,
        os::unix::fs::PermissionsExt as _,
        path::Path,
    };

    const ROLE: &str = "child-generic";
    const ALTERNATE: &str = "child-generic-alternate";
    const STAND_IN: &str = "child-generic-substitute";
    const ABSENT: &str = "passed over: not installed: no cursor-agent on PATH";

    /// An answer that was read, with the call that gave it.
    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Read(CallId, String);

    impl AsRef<CallId> for Read {
        fn as_ref(&self) -> &CallId {
            &self.0
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn call(by: &str, round: u8, duty: Duty) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round,
            },
            reviewer: party(by),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    /// What a launch comes to.
    #[derive(Clone, Copy, Debug)]
    enum Does {
        Answers,
        /// Says that it leaves out a part, in no form.
        Declines,
        /// In a form that can't be read.
        Mumbles,
        Fails,
        SignedOut,
        Refused,
        LosesLogin,
        /// Signed in as somebody else than the epic's account.
        IsAnother,
        Stops,
    }

    /// By whom, on what model, how its session began, and what it read.
    type Launching = (String, String, Began, Vec<String>);

    /// One role's directory, the panel, who is out, and what was launched.
    struct Child {
        dir: RunFolder,
        panel: Panel,
        out: RefCell<Vec<(&'static str, Out)>>,
        launched: RefCell<Vec<Launching>>,
        /// The run whose jobs wait.
        run: Cell<&'static str>,
    }

    impl Child {
        /// On a machine without the alternate's program.
        fn new() -> Self {
            Self::on(SHIPPED)
        }

        /// On one that can call everybody.
        fn with_all() -> Self {
            let child = Self::new();
            child.is_out(ALTERNATE, None);
            child
        }

        fn on(panel: &str) -> Self {
            let why = ABSENT.strip_prefix(PASSED).expect("passed over").to_owned();
            Self {
                dir: RunFolder::new(),
                panel: Panel::parse(panel).expect("a panel"),
                out: RefCell::new(vec![(ALTERNATE, Out::Unavailable(why))]),
                launched: RefCell::default(),
                run: Cell::new("run-1"),
            }
        }

        fn is_out(&self, who: &'static str, why: Option<Out>) {
            let mut out = self.out.borrow_mut();
            out.retain(|(id, _)| *id != who);
            out.extend(why.map(|why| (who, why)));
        }

        fn runs_on(&self, one: &Reviewer) -> Result<RunsOn, Out> {
            let out = self.out.borrow();
            if let Some((_, why)) = out.iter().find(|(id, _)| *id == one.role.id) {
                return Err(why.clone());
            }
            Ok(RunsOn {
                setup: one.setup.clone(),
                account: "a".to_owned(),
                billing: Billing::Metered,
            })
        }

        /// Have `call` covered, its launches coming to `does` in turn. No more
        /// than those are made.
        fn cover(&self, call: &CallId, does: &[Does]) -> Result<Covered<Read>, String> {
            self.cover_beside(call, does, &[])
        }

        fn cover_beside(
            &self,
            call: &CallId,
            does: &[Does],
            takes_part: &[Party],
        ) -> Result<Covered<Read>, String> {
            self.cover_with(call, does, (takes_part, [ATTEMPTS; 2]))
        }

        fn cover_with(
            &self,
            call: &CallId,
            does: &[Does],
            (takes_part, attempts): (&[Party], [u32; 2]),
        ) -> Result<Covered<Read>, String> {
            let mut left = does.iter();
            let with = Cover {
                dir: self.dir.path(),
                panel: &self.panel,
                runs_on: &|one| self.runs_on(one),
                attempts,
                takes_part,
            };
            let covered = cover(call, &with, &mut |id, runs_on| {
                let mut launch = |launch: &Launch, stage: &Path| {
                    let does = left.next().expect("a launch that was not due");
                    self.launches(id, launch, stage, *does)
                };
                self.drive(id, runs_on, &mut launch)
            });
            assert!(left.next().is_none(), "a launch is missing: {covered:?}");
            covered
        }

        fn drive(
            &self,
            id: &CallId,
            runs_on: Result<&RunsOn, &Out>,
            launch: &mut dyn FnMut(&Launch, &Path) -> Result<Brought, String>,
        ) -> Result<Ended<Read>, String> {
            let work = Work {
                dir: self.dir.path(),
                call: id,
                runs_on,
                bound: "the change",
                files: &|_, _| vec![("brief.md".to_owned(), "look".to_owned())],
                read: &|reply| {
                    if reply.answer.is_empty() {
                        return Err(Fault::new("it is empty".to_owned()));
                    }
                    Ok(Read(reply.of.call.clone(), reply.answer.clone()))
                },
                lost: None,
                holds: &|_| Ok(true),
                ledger: ledger(),
                most: ATTEMPTS,
                restored: &|_| Ok(None),
            };
            drive(&work, &mut |_, chosen, stage| launch(chosen, stage))
        }

        fn launches(
            &self,
            id: &CallId,
            launch: &Launch,
            stage: &Path,
            does: Does,
        ) -> Result<Brought, String> {
            let earlier = fs::read_dir(stage.join("earlier"));
            let mut earlier: Vec<String> = (earlier.into_iter().flatten())
                .map(|file| fs::read_to_string(file.expect("a file").path()).expect("read"))
                .collect();
            earlier.sort();
            self.launched.borrow_mut().push((
                id.reviewer.to_string(),
                launch.runs_on.setup.model.clone(),
                launch.began,
                earlier,
            ));
            let ran = match does {
                Does::Answers | Does::Declines | Does::Mumbles => Ran::Answered,
                Does::Fails => Ran::Failed {
                    why: "the launcher failed".to_owned(),
                },
                Does::SignedOut => Ran::SignedOut,
                Does::Stops => Ran::Stopped,
                Does::Refused => return Err("no such directory".to_owned()),
                Does::LosesLogin => return Err(infrastructure_stop("no usable login: x", "")),
                Does::IsAnother => return Err(infrastructure_stop("identity-mismatch", "")),
            };
            Ok(Brought {
                ran,
                answer: match does {
                    Does::Answers => format!("{} in round {}", id.reviewer, id.place.round),
                    Does::Declines => "declined: ways to get at private data".to_owned(),
                    _ => String::new(),
                },
                session: Some(id.reviewer.to_string()),
                spent: Spent {
                    whole: true,
                    ..Spent::default()
                },
            })
        }

        fn who(&self) -> Vec<String> {
            let launched = self.launched.borrow();
            launched.iter().map(|it| it.0.clone()).collect()
        }

        fn conversation(&self) -> Conversation {
            self.conversation_of(&call(ROLE, 1, Duty::Search))
        }

        fn conversation_of(&self, call: &CallId) -> Conversation {
            let text = fs::read_to_string(self.dir.path().join(CONVERSATION)).expect("read");
            let id = ConversationId::of(call);
            read(CONVERSATION, Some(&text), &id)
                .expect("a record")
                .expect("one")
        }
    }

    /// Who answered, and for whom and why.
    fn by(covered: &Result<Covered<Read>, String>) -> (&str, Option<(&str, &str)>) {
        let Ok(Covered::Answered { answer, instead_of }) = covered else {
            panic!("{covered:?}");
        };
        let instead_of = instead_of.as_ref();
        let role = answer.0.stands_for.as_ref().map(Party::as_str);
        assert_eq!(role, instead_of.map(|it| it.call.reviewer.as_str()));
        let instead_of = instead_of.map(|it| (it.call.reviewer.as_str(), it.why.as_str()));
        (answer.0.reviewer.as_str(), instead_of)
    }

    /// Who gave no answer and why, without the alternate where it isn't installed.
    fn missing(covered: &Result<Covered<Read>, String>) -> Vec<(&str, &str)> {
        let Ok(Covered::NoReviewer(missed)) = covered else {
            panic!("{covered:?}");
        };
        (missed.iter())
            .map(|it| (it.call.reviewer.as_str(), it.why.as_str()))
            .filter(|it| it.1 != ABSENT)
            .collect()
    }

    /// The reviewer is at its limit. The alternate is asked, and the last stand-in only
    /// once that one is out too. Each has attempts of its own, the record says who stood
    /// in on which model, and the reviewer takes its work back once it answers.
    #[test]
    fn two_stand_ins_take_turns() {
        use Does::{Answers, Fails, Mumbles, Stops};
        for duty in [
            Duty::Search,
            Duty::Position,
            Duty::Discuss,
            Duty::Check,
            Duty::Confirm,
        ] {
            let (child, work) = (Child::with_all(), call(ROLE, 1, duty));
            let covered = child.cover(&work, &[Fails, Fails, Answers]);
            let why = Some((ROLE, "the launcher failed"));
            assert_eq!(by(&covered), (ALTERNATE, why));
            assert_eq!(child.launched.borrow()[2].1, "gpt-6.3-astra-medium");
            assert_eq!(child.cover(&work, &[]), covered);

            // Stopped within the alternate's work, and between the two stand-ins.
            let next = call(ROLE, 2, duty);
            let stops: [&[Does]; 3] =
                [&[Fails, Fails, Mumbles, Stops], &[Fails, Stops], &[Answers]];
            for (does, who) in stops.iter().zip([None, None, Some(STAND_IN)]) {
                let covered = child.cover(&next, does);
                match who {
                    None => assert_eq!(covered, Ok(Covered::Stopped)),
                    Some(who) => assert_eq!(by(&covered), (who, why)),
                }
            }
            let calls = child.conversation_of(&next).calls;
            let calls: Vec<_> = (calls.iter().filter(|it| it.id.place.round == 2))
                .map(|it| (it.id.reviewer.as_str().to_owned(), it.id.attempt))
                .collect();
            let of = |who: &str, attempt| (who.to_owned(), attempt);
            assert_eq!(
                calls,
                [
                    of(ROLE, 1),
                    of(ROLE, 2),
                    of(ALTERNATE, 1),
                    of(ALTERNATE, 2),
                    of(STAND_IN, 1)
                ]
            );
            // The last one was told what the other two had said before.
            let read = child.launched.borrow()[8].3.clone();
            assert_eq!(read, ["child-generic-alternate in round 1"]);

            assert_eq!(
                by(&child.cover(&call(ROLE, 3, duty), &[Answers])),
                (ROLE, None)
            );
        }
    }

    /// The alternate has no login, by the probe or at its launch. Nobody waits for that,
    /// the record says it, and signed in again it takes its turn. The reviewer's own
    /// missing login still stops the work.
    #[test]
    fn an_alternate_without_a_login_is_passed_over() {
        use Does::{Answers, Fails, SignedOut};
        let no_login = "passed over: it has no login";
        let work = call(ROLE, 1, Duty::Check);
        for probed in [true, false] {
            let child = Child::with_all();
            let does: &[Does] = if probed {
                child.is_out(ALTERNATE, Some(Out::SignedOut));
                &[Fails, Fails, Answers]
            } else {
                &[Fails, Fails, SignedOut, Answers]
            };
            assert_eq!(by(&child.cover(&work, does)).0, STAND_IN);
            let conversation = child.conversation_of(&work);
            let missed: Vec<_> = (conversation.missed.iter())
                .map(|it| (it.call.reviewer.as_str(), it.why.as_str()))
                .collect();
            assert_eq!(
                missed,
                [(ROLE, "the launcher failed"), (ALTERNATE, no_login)]
            );
            let shown = conversation.without_output();
            assert!(shown.missed[1].why.starts_with(PASSED), "{shown:?}");
            assert!(!shown.missed[0].why.contains("launcher"));
        }
        // The last one is out too: the wait is for the two others, and then it is back.
        let child = Child::with_all();
        let all: &[Does] = &[Fails, Fails, SignedOut, Fails, Fails];
        let (ended, waited) = child.waits(&work, 0, &[all, &[Fails, Fails, Answers]]);
        assert_eq!(by(&ended).0, ALTERNATE);
        assert_eq!(
            waited.told,
            [format!("{ROLE} {STAND_IN} 1970-01-01T00:00:00Z")]
        );
        let child = Child::with_all();
        let signed_out = Ok(Covered::SignedOut(party(ROLE)));
        assert_eq!(child.cover(&work, &[SignedOut]), signed_out);
    }

    /// An older larch left a call of the last stand-in open, and one that found no login.
    /// Both go on.
    #[test]
    fn a_record_from_before_the_alternate_goes_on() {
        use Does::{Answers, Fails, SignedOut};
        let work = call(ROLE, 1, Duty::Search);
        let child = Child::new();
        let covered = child.cover(&work, &[Fails, Fails, SignedOut]);
        assert_eq!(covered, Ok(Covered::SignedOut(party(STAND_IN))));
        let mut old = child.conversation_of(&work);
        old.missed.retain(|it| it.call.reviewer == party(ROLE));
        let path = child.dir.path().join(CONVERSATION);
        fs::write(&path, write(&old).expect("written")).expect("kept");
        child.is_out(ALTERNATE, None);
        assert_eq!(by(&child.cover(&work, &[Answers])).0, ALTERNATE);

        fs::write(&path, write(&old).expect("written")).expect("kept");
        child.is_out(ALTERNATE, Some(Out::SignedOut));
        assert_eq!(by(&child.cover(&work, &[Answers])).0, STAND_IN);
        let covered = child.cover(&work, &[]);
        let mut old = child.conversation_of(&work);
        old.missed.retain(|it| it.call.reviewer == party(ROLE));
        old.calls.last_mut().expect("a call").state = State::Started;
        fs::write(&path, write(&old).expect("written")).expect("kept");
        child.is_out(ALTERNATE, None);
        assert_eq!(child.cover(&work, &[]), covered);
    }

    /// A later question goes to whoever answered the one before it, and not to a stand-in
    /// before that one, which declined. That one's own follow-up begins with it.
    #[test]
    fn a_later_question_goes_to_whoever_answered() {
        use Does::{Answers, Declines, Fails};
        for (does, who) in [
            (&[Fails, Fails, Declines, Answers][..], STAND_IN),
            (&[Fails, Fails, Answers], ALTERNATE),
        ] {
            let (child, work) = (Child::with_all(), call(ROLE, 1, Duty::Search));
            assert_eq!(by(&child.cover(&work, does)).0, who);
            let next = CallId { part: 2, ..work };
            let covered = child.cover_with(&next, &[Answers], (&[], [0, ATTEMPTS]));
            assert_eq!(by(&covered).0, who);
            let again = child.cover_with(&next, &[], (&[], [0, ATTEMPTS]));
            assert_eq!(again, covered);
        }
    }

    /// The alternate's login is lost between the look at it and its launch. It is passed over.
    #[test]
    fn a_login_of_the_alternate_that_is_lost_stops_nothing() {
        use Does::{Answers, Fails, IsAnother, LosesLogin};
        let work = call(ROLE, 1, Duty::Search);
        let child = Child::with_all();
        let covered = child.cover(&work, &[Fails, Fails, LosesLogin, Answers]);
        assert_eq!(by(&covered).0, STAND_IN);
        let why = child.conversation_of(&work).missed[1].why.clone();
        assert!(why.starts_with(PASSED) && why.contains("login"), "{why}");

        let covered = Child::with_all().cover(&work, &[Fails, Fails, IsAnother]);
        assert!(
            matches!(covered, Ok(Covered::NotLaunched(_))),
            "{covered:?}"
        );
    }

    /// An answer that leaves out a part is none. The next one does all of the work, and
    /// nobody asks for the same again by itself.
    #[test]
    fn what_is_declined_goes_to_the_next_one() {
        use Does::{Answers, Declines, Fails, Mumbles};
        for duty in [Duty::Search, Duty::Position, Duty::Check, Duty::Confirm] {
            let (child, work) = (Child::with_all(), call(ROLE, 1, duty));
            let covered = child.cover(&work, &[Declines, Declines, Answers]);
            assert_eq!(by(&covered), (STAND_IN, Some((ROLE, DECLINED))));
            assert_eq!(child.who(), [ROLE, ALTERNATE, STAND_IN]);
            let shown = child.conversation_of(&work).without_output();
            assert_eq!(shown.missed[1].why, DECLINED);
        }
        let search = call("child-proposer", 1, Duty::Search);
        let Ok(Covered::Gap(gap)) = Child::new().cover(&search, &[Declines]) else {
            panic!("a gap");
        };
        assert_eq!(gap.why, DECLINED);

        // A wait is for those alone who are out.
        let (child, work) = (Child::with_all(), call(ROLE, 1, Duty::Search));
        let out: &[Does] = &[Fails, Fails, Declines, Fails, Fails];
        let (ended, waited) = child.waits(&work, 0, &[out, &[Fails, Fails, Answers]]);
        assert_eq!((by(&ended).0, &*waited.looks), (STAND_IN, &[60][..]));
        assert!(!waited.told[0].contains(ALTERNATE));

        // All three do, or the last one's answers can't be read: the work is given up, and
        // neither another run nor the end of a pause has anybody asked again who declined.
        for last in [&[Declines][..], &[Mumbles; 2]] {
            let child = Child::with_all();
            let first = [&[Declines; 2], last].concat();
            let again = if last.len() == 1 { &[] } else { last };
            let (ended, _) = child.waits(&work, 0, &[&first, again, &[]]);
            assert_eq!(missing(&ended).len(), 3);
            let all = || {
                let all = given_up(vec![child.dir.path().to_owned()], "run-2", &|_| true);
                all.expect("read")
            };
            assert_eq!(all()[0].goes_on, last.len() > 1);
            assert!(all()[0].told.contains("declined"), "{}", all()[0].told);
            assert_eq!(all()[0].declined, last.len() == 1);
            let asks = question("the review", (Path::new("/reviews"), 3), &all());
            assert_eq!(is_declined_by_all(&asks), last.len() == 1, "{asks}");
            assert_eq!(is_question(&asks), last.len() > 1, "{asks}");
            told(&all()).expect("told");
            assert_eq!(all()[0].goes_on, last.len() > 1);
            if last.len() > 1 {
                let (ended, _) = child.waits(&work, 9, &[&[Answers]]);
                assert_eq!(by(&ended).0, STAND_IN);
            } else {
                let (ended, _) = child.waits(&work, 9, &[&[]]);
                assert_eq!(missing(&ended).len(), 3);
            }
        }
    }

    /// What everyone declined ends nothing while another one is only out: the round may do
    /// without it.
    #[test]
    fn what_is_declined_ends_no_wait_for_others() {
        use Does::{Declines, Fails, Mumbles};
        let search = call(ROLE, 1, Duty::Search);
        let (declined, other) = (Child::with_all(), Child::with_all());
        assert_eq!(missing(&declined.cover(&search, &[Declines; 3])).len(), 3);
        let all = || {
            let dirs = [&declined, &other].map(|it| it.dir.path().to_owned());
            given_up(dirs.to_vec(), "run-1", &|_| true).expect("read")
        };
        assert!(matches!(&all()[..], [one] if one.declined));
        other.cover(&search, &[Fails; 6]).expect("out");
        assert_eq!(all(), Vec::new());

        let other = Child::with_all();
        let (ended, _) = other.waits(&search, 0, &[&[Mumbles; 6], &[Mumbles; 6], &[]]);
        ended.expect("given up");
        let dirs = [&declined, &other].map(|it| it.dir.path().to_owned());
        let all = given_up(dirs.to_vec(), "run-1", &|_| true).expect("read");
        assert!(matches!(&all[..], [one] if !one.declined), "{all:?}");
    }

    /// Both kinds of failure take from the one retry, in either order. The
    /// stand-in then has the work, in the same round, for every duty of the
    /// role. Asked for again, nothing is launched.
    #[test]
    fn a_frontier_reviewer_that_fails_twice_is_stood_in_for() {
        use Does::{Answers, Fails, Mumbles};
        for duty in [Duty::Search, Duty::Position, Duty::Check] {
            let work = call(ROLE, 2, duty);
            let child = Child::new();
            assert_eq!(by(&child.cover(&work, &[Answers])), (ROLE, None));
            for once in [Mumbles, Fails] {
                let child = Child::new();
                assert_eq!(by(&child.cover(&work, &[once, Answers])), (ROLE, None));
                assert_eq!(child.who(), [ROLE; 2]);
            }
            for (twice, why) in [
                ([Mumbles, Fails], "the launcher failed"),
                ([Fails, Mumbles], "it is empty"),
            ] {
                let child = Child::new();
                let covered = child.cover(&work, &[twice[0], twice[1], Answers]);
                assert_eq!(by(&covered), (STAND_IN, Some((ROLE, why))));
                assert_eq!(child.cover(&work, &[]), covered);
                assert_eq!(child.who(), [ROLE, ROLE, STAND_IN]);
                let conversation = child.conversation();
                let calls: Vec<(u8, u32)> = (conversation.calls.iter())
                    .map(|it| (it.id.place.round, it.id.attempt))
                    .collect();
                assert_eq!(calls, [(2, 1), (2, 2), (2, 1)]);
            }
        }
    }

    /// A stop of larch after any launch renews no attempt and no choice.
    #[test]
    fn a_restart_between_attempts_goes_on_where_it_was() {
        use Does::{Answers, Fails, Mumbles, Stops};
        let work = call(ROLE, 1, Duty::Search);
        let child = Child::new();
        assert_eq!(child.cover(&work, &[Mumbles, Stops]), Ok(Covered::Stopped));
        assert_eq!(
            child.cover(&work, &[Fails, Fails, Stops]),
            Ok(Covered::Stopped)
        );
        assert_eq!(child.cover(&work, &[Stops]), Ok(Covered::Stopped));
        let covered = child.cover(&work, &[Answers]);
        assert_eq!(
            by(&covered),
            (STAND_IN, Some((ROLE, "the launcher failed")))
        );
    }

    /// Without a frontier reviewer there is no answer of any kind, even when
    /// the proposer gave one. A proposer that is out is a gap, and no more.
    #[test]
    fn no_missing_answer_passes_for_one() {
        use Does::{Answers, Fails};
        let child = Child::new();
        let failed = "the launcher failed";
        let covered = child.cover(&call(ROLE, 1, Duty::Search), &[Fails; 4]);
        assert_eq!(missing(&covered), [(ROLE, failed), (STAND_IN, failed)]);
        let again = child.cover(&call(ROLE, 1, Duty::Search), &[]);
        assert_eq!(again, covered);
        assert_eq!(child.conversation().missed.len(), 3, "on record");

        let sonnet = Child::new();
        let search = call("child-proposer", 1, Duty::Search);
        assert_eq!(
            by(&sonnet.cover(&search, &[Answers])),
            ("child-proposer", None)
        );
        let sonnet = Child::new();
        let Ok(Covered::Gap(gap)) = sonnet.cover(&search, &[Fails, Fails]) else {
            panic!("a gap");
        };
        assert_eq!(
            (gap.reviewer, gap.why),
            (party("child-proposer"), "it gave no answer".to_owned())
        );
        assert_eq!(gap.assignment.as_str(), "whole");
        // It gets no check and no position, not even for a reviewer that is out.
        for duty in [Duty::Position, Duty::Check] {
            assert!(sonnet.cover(&call("child-proposer", 2, duty), &[]).is_err());
        }
        // Sonnet stands in for an epic's second voice, and both out is no mere gap.
        let mut peer = call("epic-peer", 1, Duty::Position);
        peer.place.unit = Unit::Epic { cycle: 1 };
        let covered = Child::new().cover(&peer, &[Fails; 4]);
        let both = ["epic-peer", "epic-peer-substitute"];
        assert_eq!(missing(&covered), both.map(|it| (it, failed)));
    }

    /// The probe says who is out. A missing login waits, whoever finds it, and
    /// so does a launch that was refused before anything ran.
    #[test]
    fn only_a_reviewer_that_is_out_is_replaced() {
        use Does::{Answers, Refused, SignedOut};
        let work = call(ROLE, 2, Duty::Check);
        let child = Child::new();
        child.is_out(ROLE, Some(Out::SignedOut));
        let waits = Ok(Covered::SignedOut(party(ROLE)));
        assert_eq!(child.cover(&work, &[]), waits);
        child.is_out(ROLE, None);
        assert_eq!(child.cover(&work, &[SignedOut]), waits);
        for _ in 0..3 {
            let refused = child.cover(&work, &[Refused]);
            assert_eq!(
                refused,
                Ok(Covered::NotLaunched("no such directory".to_owned()))
            );
        }
        assert_eq!(child.who(), [ROLE; 4]);
        assert_eq!(by(&child.cover(&work, &[Answers])), (ROLE, None));

        // A call that was chosen and never ran is no reason to wait for it.
        let child = Child::new();
        child.cover(&work, &[Refused]).expect("refused");
        let gone = "not installed: no codex on PATH";
        child.is_out(ROLE, Some(Out::Unavailable(gone.to_owned())));
        assert_eq!(
            child.cover(&work, &[SignedOut]),
            Ok(Covered::SignedOut(party(STAND_IN)))
        );
        // The reviewer is back, and waits for no login of its stand-in.
        child.is_out(ROLE, None);
        assert_eq!(by(&child.cover(&work, &[Answers])), (ROLE, None));
    }

    /// What is on record is taken first, whatever the probe says now: an
    /// answer, a reply that a stop kept from being read, and spent attempts.
    #[test]
    fn a_probe_undoes_nothing_on_record() {
        use Does::{Answers, Fails, Stops};
        let everyone = [ROLE, ALTERNATE, STAND_IN, "child-proposer"];
        let outs = [Out::SignedOut, Out::Unavailable("gone".to_owned())];
        for (role, does, who) in [
            (ROLE, vec![Answers], ROLE),
            (ROLE, vec![Fails, Fails, Answers], STAND_IN),
            ("child-proposer", vec![Answers], "child-proposer"),
        ] {
            let work = call(role, 1, Duty::Search);
            let child = Child::new();
            let covered = child.cover(&work, &does);
            assert_eq!(by(&covered).0, who);
            let kept = child.conversation_of(&work);
            // As at a stop between the reply and its reading.
            let mut stopped = kept.clone();
            let last = stopped.calls.last_mut().expect("a call");
            last.state = State::Started;
            for out in &outs {
                for one in everyone {
                    child.is_out(one, Some(out.clone()));
                }
                for before in [&kept, &stopped] {
                    let text = write(before).expect("written");
                    fs::write(child.dir.path().join(CONVERSATION), text).expect("kept");
                    let again = child.cover_beside(&work, &[], &[party(STAND_IN)]);
                    assert_eq!(again, covered);
                    assert_eq!(child.conversation_of(&work), kept);
                }
            }
        }
        // Spent attempts need no login: the stand-in goes on.
        let work = call(ROLE, 1, Duty::Search);
        let child = Child::new();
        assert_eq!(
            child.cover(&work, &[Fails, Fails, Stops]),
            Ok(Covered::Stopped)
        );
        child.is_out(ROLE, Some(Out::SignedOut));
        let covered = child.cover(&work, &[Answers]);
        assert_eq!(
            by(&covered),
            (STAND_IN, Some((ROLE, "the launcher failed")))
        );
    }

    /// A reviewer that was called and had no login is awaited, also where its program
    /// is gone by now: nobody stands in, and signed in again it goes on.
    #[test]
    fn a_reviewer_without_a_login_is_awaited_whatever_a_probe_says() {
        let work = call(ROLE, 1, Duty::Search);
        let child = Child::new();
        let waits = Ok(Covered::SignedOut(party(ROLE)));
        assert_eq!(child.cover(&work, &[Does::SignedOut]), waits);
        child.is_out(ROLE, Some(Out::Unavailable("gone".to_owned())));
        assert_eq!(child.cover(&work, &[]), waits);
        child.is_out(ROLE, None);
        assert_eq!(by(&child.cover(&work, &[Does::Answers])), (ROLE, None));

        // No call of these was ever begun: a probe alone found it.
        for (role, duty) in [
            (ROLE, Duty::Search),
            (ROLE, Duty::Check),
            (ROLE, Duty::Confirm),
            ("child-proposer", Duty::Search),
        ] {
            let work = call(role, 1, duty);
            let child = Child::new();
            let waits = Ok(Covered::SignedOut(party(role)));
            for out in [Out::SignedOut, Out::Unavailable("gone".to_owned())] {
                child.is_out(role, Some(out));
                assert_eq!(child.cover(&work, &[]), waits);
            }
            child.is_out(role, None);
            assert_eq!(by(&child.cover(&work, &[Does::Answers])), (role, None));
            assert_eq!(child.conversation_of(&work).awaits.len(), 0);
        }
    }

    /// One answer is never two judgments.
    #[test]
    fn nobody_who_takes_part_stands_in() {
        let child = Child::new();
        child.is_out(ROLE, Some(Out::Unavailable("gone".to_owned())));
        let work = call(ROLE, 2, Duty::Check);
        let covered = child.cover_beside(&work, &[], &[party("owner"), party(STAND_IN)]);
        assert_eq!(
            missing(&covered),
            [
                (ROLE, "gone"),
                (STAND_IN, "it takes part in this review already")
            ]
        );
    }

    /// A stand-in reads what the reviewer found before it was out. The reviewer
    /// is back in the next round, in its own session, and reads once what its
    /// stand-in said. Who stood in stays on record.
    #[test]
    fn a_stand_in_and_a_reviewer_that_returns_go_on_from_the_record() {
        use Does::Answers;
        let child = Child::new();
        let cover = |round, duty| child.cover(&call(ROLE, round, duty), &[Answers]);
        assert_eq!(by(&cover(1, Duty::Search)), (ROLE, None));
        child.is_out(ROLE, Some(Out::Unavailable("gone".to_owned())));
        assert_eq!(by(&cover(2, Duty::Check)), (STAND_IN, Some((ROLE, "gone"))));
        child.is_out(ROLE, None);
        let again = child.cover(&call(ROLE, 2, Duty::Check), &[]);
        assert_eq!(by(&again), (STAND_IN, Some((ROLE, "gone"))));
        assert_eq!(by(&cover(3, Duty::Check)), (ROLE, None));
        assert_eq!(by(&cover(3, Duty::Discuss)), (ROLE, None));
        let launched = child.launched.borrow();
        let read: Vec<(&str, Began, Vec<&str>)> = (launched.iter())
            .map(|(by, _, began, read)| {
                (
                    by.as_str(),
                    *began,
                    read.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (ROLE, Began::First, vec![]),
                (STAND_IN, Began::StandIn, vec!["child-generic in round 1"]),
                (
                    ROLE,
                    Began::First,
                    vec!["child-generic-substitute in round 2"]
                ),
                (ROLE, Began::First, vec![]),
            ]
        );
    }

    /// Another assignment of the stand-in changes its calls alone.
    #[test]
    fn an_assignment_changes_only_its_own_calls() {
        use Does::{Answers, Fails};
        let row = "child-generic\tclaude\tclaude-opus-5-6\tmedium";
        assert_eq!(SHIPPED.matches(row).count(), 1);
        let other = SHIPPED.replace(row, "child-generic\tcodex\tanother\thigh");
        let models = |panel: &str| -> Vec<String> {
            let child = Child::on(panel);
            let covered = child.cover(&call(ROLE, 1, Duty::Search), &[Fails, Fails, Answers]);
            assert_eq!(by(&covered).0, STAND_IN);
            let launched = child.launched.borrow();
            launched.iter().map(|it| it.1.clone()).collect()
        };
        let (shipped, changed) = (models(SHIPPED), models(&other));
        assert_eq!(shipped[..2], changed[..2]);
        assert_eq!((&*shipped[2], &*changed[2]), ("claude-opus-5-6", "another"));
    }

    /// What a wait showed: how long each sleep between two looks was, and who was told of.
    struct Waited {
        looks: Vec<i64>,
        told: Vec<String>,
    }

    impl Child {
        /// Have `work` covered by a job that begins at `began` and waits. Each of `looks`
        /// has its launches, and the session ends in the wait after the last of them.
        fn waits(
            &self,
            work: &CallId,
            began: i64,
            looks: &[&[Does]],
        ) -> (Result<Covered<Read>, String>, Waited) {
            let now = Cell::new(began);
            let at = RefCell::new(Vec::new());
            let told = RefCell::new(Vec::new());
            let waits = Waits {
                run: self.run.get(),
                conversations: &|| {
                    let dir = self.dir.path().to_owned();
                    let is_there = dir.join(CONVERSATION).exists();
                    Ok(is_there.then_some(dir).into_iter().collect())
                },
                holds: &|_| true,
                now: &|| now.get(),
                sleep: &|seconds| now.set(now.get() + i64::try_from(seconds).expect("few")),
                stops: &|| at.borrow().len() == looks.len(),
                stirs: &|| Ok(false),
                tell: &|who, since| {
                    let who: Vec<&str> = who.iter().map(Party::as_str).collect();
                    told.borrow_mut().push(format!("{} {since}", who.join(" ")));
                    Ok(())
                },
            };
            let is_outage = |it: &Covered<Read>| matches!(it, Covered::NoReviewer(_));
            let ended = waits.through(is_outage, || {
                let look = at.borrow().len();
                at.borrow_mut().push(now.get());
                self.cover(work, looks[look])
            });
            let at = at.into_inner();
            let looks = at.windows(2).map(|it| it[1] - it[0]).collect();
            let told = told.into_inner();
            let ended = ended.map(|(covered, waits)| {
                assert!(!waits || is_outage(&covered));
                covered
            });
            (ended, Waited { looks, told })
        }
    }

    /// #10608: nobody who may do the work answers for several looks. The review waits
    /// longer each time and tells of it once, and each reviewer has its attempts again,
    /// in the same round.
    #[test]
    fn an_outage_uses_up_no_attempt() {
        use Does::{Answers, Fails};
        const OUT: &[Does] = &[Fails; 4];
        for duty in [Duty::Search, Duty::Position, Duty::Check] {
            let (child, work) = (Child::new(), call(ROLE, 2, duty));
            let (ended, waited) = child.waits(&work, 0, &[OUT, OUT, OUT, OUT, &[Fails, Answers]]);
            assert_eq!(by(&ended), (ROLE, None));
            assert_eq!(waited.looks, [60, 60, 120, 240]);
            let told = format!("{ROLE} {STAND_IN} 1970-01-01T00:00:00Z");
            assert_eq!(waited.told, [told]);
            let calls = child.conversation_of(&work).calls;
            assert_eq!(calls.last().expect("one").id.attempt, 10);
            assert!(calls.iter().all(|it| it.id.place.round == 2));
            // Nobody is asked again for what was answered.
            let (again, waited) = child.waits(&work, 9000, &[&[]]);
            assert_eq!((by(&again), waited.told.len()), ((ROLE, None), 0));
        }
    }

    /// The time between two looks grows to an hour, and a job ends well before the host
    /// ends it.
    #[test]
    fn a_long_outage_is_looked_at_each_hour() {
        let child = Child::new();
        let gone = || Some(Out::Unavailable("gone".to_owned()));
        child.is_out(ROLE, gone());
        child.is_out(STAND_IN, gone());
        let looks = [&[][..]; 40];
        let (ended, waited) = child.waits(&call(ROLE, 1, Duty::Search), 0, &looks);
        assert_eq!(missing(&ended), [(ROLE, "gone"), (STAND_IN, "gone")]);
        assert_eq!(waited.looks.iter().max(), Some(&3600));
        assert!(waited.looks.iter().sum::<i64>() <= 20 * 3600);
        assert_eq!(waited.told.len(), 1);
    }

    /// A session ends in the outage. The next one looks at once, and its outage is as
    /// old as it was. Without a wait the attempts stay spent.
    #[test]
    fn the_next_session_goes_on_with_an_outage() {
        use Does::{Answers, Fails};
        let (child, work) = (Child::new(), call(ROLE, 1, Duty::Search));
        let (ended, _) = child.waits(&work, 0, &[&[Fails; 4]]);
        assert_eq!(missing(&ended).len(), 2);
        assert_eq!(missing(&child.cover(&work, &[])).len(), 2);
        child.is_out(ROLE, Some(Out::Unavailable("gone".to_owned())));
        let (ended, waited) = child.waits(&work, 600, &[&[Fails; 2], &[Fails, Answers]]);
        assert_eq!(by(&ended), (STAND_IN, Some((ROLE, "gone"))));
        assert_eq!(waited.looks, [600]);
        assert!(waited.told[0].ends_with(" 1970-01-01T00:00:00Z"));
    }

    /// #10657: all answers are refused, and time repairs none. Each of the two has one
    /// more set of attempts at once, in a new session that is told of every reason. Then
    /// nobody asks by itself, and the next job gives one more.
    #[test]
    fn refused_answers_are_not_asked_for_again_and_again() {
        use Does::{Answers, Mumbles};
        const REFUSED: &[Does] = &[Mumbles; 4];
        for duty in [Duty::Search, Duty::Position, Duty::Check] {
            let (child, work) = (Child::new(), call(ROLE, 2, duty));
            // The first job ends before the new attempts, and the next one makes them.
            let (_, waited) = child.waits(&work, 0, &[REFUSED]);
            assert_eq!((waited.looks.len(), waited.told.len()), (0, 0));
            let third = CallId {
                attempt: 3,
                ..work.clone()
            };
            let told = child.conversation_of(&work).refused_before(&third);
            assert_eq!(told.as_deref(), Some("it is empty"));
            let (ended, waited) = child.waits(&work, 9, &[REFUSED, &[], &[]]);
            assert_eq!(missing(&ended).len(), 2);
            assert_eq!((waited.looks.len(), waited.told.len()), (0, 0));
            let began = |at: usize| child.launched.borrow()[at].2;
            assert_eq!([began(4), began(5), began(6)], [Began::Lost; 3]);
            let conversation = child.conversation_of(&work);
            assert_eq!(conversation.given_up().len(), 2);
            assert_eq!(conversation.outages(), Vec::<&_>::new());
            // No job of the same run asks, also where another work waits for an outage.
            let (ended, _) = child.waits(&work, 20, &[&[], &[]]);
            assert_eq!(missing(&ended).len(), 2);
            let other = call(ROLE, 3, duty);
            let (ended, waited) = child.waits(&other, 30, &[&[Does::Fails; 4], &[]]);
            assert_eq!(missing(&ended).len(), 2);
            assert_eq!((waited.looks.len(), waited.told.len()), (0, 0));
            child.run.set("run-2");
            let (ended, _) = child.waits(&work, 99, &[&[Mumbles, Mumbles, Mumbles, Answers]]);
            assert_eq!(by(&ended).0, STAND_IN);
            assert_eq!(child.conversation_of(&work).given_up(), Vec::<&_>::new());
        }
    }

    /// A record that can't be read could hide work that was given up, so the job ends and
    /// names it.
    #[test]
    fn a_damaged_conversation_is_no_end_of_a_question() {
        let (child, work) = (Child::new(), call(ROLE, 1, Duty::Check));
        let (ended, _) = child.waits(&work, 0, &[&[Does::Mumbles; 4]]);
        assert_eq!(missing(&ended).len(), 2);
        let all = || vec![child.dir.path().to_owned()];
        assert_eq!(given_up(all(), "run-1", &|_| true), Ok(Vec::new()));
        fs::write(child.dir.path().join(CONVERSATION), "{").expect("damaged");
        for failed in [
            given_up(all(), "run-1", &|_| true).map(drop),
            child.waits(&work, 9, &[&[]]).0.map(drop),
        ] {
            assert!(failed.is_err_and(|why| why.contains(CONVERSATION)));
        }
    }

    /// The epic shows the question, so it has no word that the reviewer wrote, and no folder
    /// above that of the reviews.
    #[test]
    fn the_question_has_no_private_word() {
        let (child, work) = (Child::new(), call(ROLE, 1, Duty::Check));
        let refused: &[Does] = &[Does::Mumbles; 4];
        child
            .waits(&work, 0, &[refused, refused, &[]])
            .0
            .expect("gone on");
        let path = child.dir.path().join(CONVERSATION);
        let text = fs::read_to_string(&path).expect("kept");
        let own = "D1: no earlier defect private-name was shown";
        assert!(text.contains("it is empty"));
        fs::write(&path, text.replace("it is empty", own)).expect("changed");
        let all = given_up(vec![child.dir.path().to_owned()], "run-1", &|_| true);
        let all: Vec<GivenUp> = (all.expect("read").into_iter())
            .map(|one| GivenUp {
                dir: "/home/reviews/customer/run/reviews/s1/generic".into(),
                ..one
            })
            .collect();
        let reviews = Path::new("/home/reviews/customer/run/reviews");
        let ask = question("the review", (reviews, 8), &all);
        assert!(ask.starts_with("the review can't go on after 8 calls: "));
        assert!(ask.contains("an entry that is missing or refused"));
        assert!(ask.contains("in reviews/s1/generic."), "{ask}");
        for private in ["private-name", "customer"] {
            assert!(!ask.contains(private), "{ask}");
        }
        // The step's log tells of the next attempt, and the epic shows the log.
        let why = own.to_owned();
        assert_eq!(
            untaken(&End::Refused { why, of: None }),
            "its answer was refused: an entry that is missing or refused"
        );
    }

    /// A new set of attempts that can't be recorded isn't given: the job ends instead.
    #[test]
    fn new_attempts_that_cannot_be_kept_are_not_given() {
        let (child, work) = (Child::new(), call(ROLE, 1, Duty::Check));
        let refused: &[Does] = &[Does::Mumbles; 4];
        let (ended, _) = child.waits(&work, 0, &[refused, refused, &[]]);
        assert_eq!(missing(&ended).len(), 2);
        let (dir, launched) = (child.dir.path(), child.launched.borrow().len());
        assert_eq!(child.conversation_of(&work).given_up().len(), 2);
        let mode = |mode| fs::set_permissions(dir, fs::Permissions::from_mode(mode));
        mode(0o500).expect("closed");
        child.run.set("run-2");
        let (ended, _) = child.waits(&work, 9, &[&[Does::Answers]]);
        mode(0o700).expect("open");
        assert!(ended.is_err());
        assert_eq!(child.launched.borrow().len(), launched);
    }

    /// #10657: one is out and the other's answers are refused. The review waits for the
    /// one that is out, and asks the other no more meanwhile.
    #[test]
    fn a_mixture_waits_for_the_one_that_is_out() {
        use Does::{Answers, Fails, Mumbles};
        let out: &[Does] = &[Fails; 2];
        let work = call(ROLE, 1, Duty::Check);
        for (first, who) in [
            ([Fails, Fails, Mumbles, Mumbles], ROLE),
            ([Mumbles, Mumbles, Fails, Fails], STAND_IN),
            ([Mumbles, Fails, Mumbles, Mumbles], ROLE),
        ] {
            let child = Child::new();
            let (ended, waited) = child.waits(&work, 0, &[&first, out, out, &[Answers]]);
            assert_eq!(by(&ended).0, who);
            assert_eq!(waited.looks, [60, 60, 120]);
            assert_eq!(waited.told, [format!("{who} 1970-01-01T00:00:00Z")]);
            // It is back, and its answers are refused too.
            let child = Child::new();
            let looks: [&[Does]; 4] = [&first, &[Mumbles; 2], &[Mumbles; 4], &[]];
            let (ended, waited) = child.waits(&work, 0, &looks);
            assert_eq!(missing(&ended).len(), 2);
            assert_eq!(waited.looks, [60, 0]);
            assert_eq!(child.conversation_of(&work).given_up().len(), 2);
        }
    }
}
