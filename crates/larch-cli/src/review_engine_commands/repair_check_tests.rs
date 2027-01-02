#[cfg(test)]
mod review_engine_repair_check_tests {
    use super::super::{
        child_rounds::touched,
        covering::{Cover, Covered, cover},
        driving::{Brought, CONVERSATION, Ended},
        keeping::{Keeper, Shown},
        keeping_tests::review_engine_keeping_tests::ledger,
        repair_check::{Asked, check, since},
    };
    use crate::implement_epic_commands::review_cli::ReviewClone;
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        VendorProgram,
        implement_epic::{cost::prices::Billing, forge::ForgeKind},
        review_engine::{
            call::{CallId, Duty},
            checked::Checked,
            claims::{Inventory, Sorting},
            conversation::{
                ATTEMPTS, Began, Charge, Conversation, ConversationId, End, Launch, Launched,
                Missed, Ran, Reply, RunsOn, Spent, Terms,
            },
            left::Cause,
            material::{Material, Origin, PrChange},
            panel::{Panel, Setup},
            record::{RecordRef, read, write},
            repairs::{Answer, Due, Repairs, answered},
            subject::{
                Assignment, Commit, Evidence, EvidenceKind, ItemId, Party, Place, Revision,
                Severity, Unit,
            },
        },
        reviewer_panel::PanelUsage,
    };
    use larch_test_support::{
        AnsweringRunner, FakeRunForge, ProcessOutputBuilder, RecordedGit, RunFolder, git,
        recorded_merge,
    };
    use std::{
        cell::RefCell,
        fs,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
    };

    const THREAD: &str = "s1";

    fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn call(round: u8, duty: Duty) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round,
            },
            reviewer: Party::new("child-generic").expect("party"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    fn stand_in(call: &CallId) -> CallId {
        CallId {
            reviewer: Party::new("child-proposer").expect("party"),
            stands_for: Some(call.reviewer.clone()),
            ..call.clone()
        }
    }

    fn nth(call: &CallId, launch: u32) -> Launched {
        Launched {
            call: call.clone(),
            launch,
        }
    }

    fn runs_on(account: &str) -> RunsOn {
        RunsOn {
            setup: Setup {
                cli: VendorProgram::Codex,
                model: "m".to_owned(),
                effort: None,
            },
            account: account.to_owned(),
            billing: Billing::Metered,
        }
    }

    fn terms() -> Terms<'static> {
        let ledger = ledger();
        Terms {
            session: ledger.session,
            run: ledger.run,
            at: "2026-01-01T00:00:00Z",
            rate: (ledger.prices.lookup("m", Billing::Metered)).expect("a price"),
        }
    }

    /// The first launch of `id` came back with `answer`.
    fn reply(id: &CallId, answer: &str, spent: Spent) -> Reply {
        Reply {
            of: nth(id, 1),
            ran: Ran::Answered,
            answer: answer.to_owned(),
            session: Some(THREAD.to_owned()),
            spent,
            ended: "2026-01-01T00:01:00Z".to_owned(),
        }
    }

    /// A report of `total` tokens on the thread `on`, as Codex resumes one.
    fn spent(on: &str, total: u64) -> Spent {
        let usage = PanelUsage {
            input: total,
            ..PanelUsage::default()
        };
        Spent {
            usage,
            whole: true,
            thread: Some(on.to_owned()),
            total: Some(usage),
        }
    }

    /// The repairs of a round at `head`, their record's name, and the change.
    struct Round {
        repairs: Repairs,
        named: RecordRef,
        changes: Vec<PrChange>,
    }

    fn due() -> Due {
        Due {
            cause: Cause::Item(ItemId::new("7b-1").expect("item id")),
            severity: Severity::Critical,
            failure: "a cut file reads as empty".to_owned(),
            required: "every cut file is refused by name".to_owned(),
            cases: vec!["cut to nothing".to_owned(), "cut in a line".to_owned()],
            proof: "cut it after each byte".to_owned(),
            evidence: vec![Evidence {
                kind: EvidenceKind::Run,
                reference: "crash_run".to_owned(),
                shows: "the tail is gone".to_owned(),
            }],
        }
    }

    fn round(number: u8, head: char, recovery: &str) -> Round {
        let now = Revision {
            of: "acme/widgets#12".to_owned(),
            base: commit('a'),
            head: commit(head),
        };
        let text = format!(
            "## 7b-1. fixed in {}\nchange: it asks for the length\nfailed: run checks/1: it fails\ncase 1: test cut: refused\ncase 2: test cut: refused\nnearby: none: no other reader\nrecovery: {recovery}\nelsewhere: no other\n",
            now.head
        );
        let place = call(number, Duty::Check).place;
        let revisions = [now.clone()];
        let repairs = answered((&place, &revisions), &[due()], &text, &|_| true).expect("answers");
        let named = RecordRef::of(&repairs, &write(&repairs).expect("written"));
        let change = PrChange {
            reviewed: Revision {
                head: commit('b'),
                ..now.clone()
            },
            now,
            goes_on: true,
            pushes: Vec::new(),
            files: Vec::new(),
            own: "own".to_owned(),
            target: String::new(),
            resolutions: String::new(),
        };
        Round {
            repairs,
            named,
            changes: vec![change],
        }
    }

    fn says(head: char, body: &str) -> String {
        format!(
            "<<<IMPLEMENT-EPIC-ANSWER\nheads: {}\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n",
            commit(head)
        )
    }

    const DONE: &str = "## 7b-1. done: refused at each byte\ncase 1: holds: refused\ncase 2: holds: refused\nnew: 0";

    /// A reviewer's directory whose search took 100 tokens, and the launches.
    struct Reviewer {
        dir: RunFolder,
        launches: RefCell<Vec<Launch>>,
    }

    impl Reviewer {
        fn new() -> Self {
            let search = call(1, Duty::Search);
            let mut conversation = Conversation::new(&search);
            let on = runs_on("a");
            conversation.plan(&search, &on).expect("planned");
            let found = reply(&search, "the lock stays", spent(THREAD, 100));
            conversation.start(&search, terms()).expect("started");
            (conversation.end(&search, End::Answered, Some(&found))).expect("ended");
            let reviewer = Self {
                dir: RunFolder::new(),
                launches: RefCell::default(),
            };
            fs::create_dir_all(reviewer.path()).expect("a directory");
            reviewer.keep(&conversation);
            let kept = reviewer.path().join("search-1-1/child-generic-1");
            fs::create_dir_all(&kept).expect("a directory");
            fs::write(kept.join("reply-1.json"), write(&found).expect("written")).expect("kept");
            reviewer
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("7b/child-generic/whole")
        }

        fn keep(&self, conversation: &Conversation) {
            let text = write(conversation).expect("written");
            fs::write(self.path().join(CONVERSATION), text).expect("kept");
        }

        fn conversation(&self) -> Conversation {
            let text = fs::read_to_string(self.path().join(CONVERSATION)).expect("read");
            let id = ConversationId::of(&call(1, Duty::Search));
            read(CONVERSATION, Some(&text), &id)
                .expect("a record")
                .expect("one")
        }

        /// Check `round` as `id` on `account`, each call answered by `reply`.
        fn check(
            &self,
            (round, id, account): (&Round, &CallId, &str),
            lost: Option<&Launched>,
            reply: &dyn Fn(&Launch, &Path) -> Result<Brought, String>,
        ) -> Result<Ended<Checked>, String> {
            self.check_beside((round, id, account), &[], lost, reply)
        }

        /// [`Self::check`], beside the claims `before`.
        fn check_beside(
            &self,
            (round, id, account): (&Round, &CallId, &str),
            before: &[Inventory],
            lost: Option<&Launched>,
            reply: &dyn Fn(&Launch, &Path) -> Result<Brought, String>,
        ) -> Result<Ended<Checked>, String> {
            self.check_on((round, id, &runs_on(account)), before, lost, reply)
        }

        /// The same, on all that `on` names.
        fn check_on(
            &self,
            (round, id, on): (&Round, &CallId, &RunsOn),
            before: &[Inventory],
            lost: Option<&Launched>,
            reply: &dyn Fn(&Launch, &Path) -> Result<Brought, String>,
        ) -> Result<Ended<Checked>, String> {
            let review = [("diff-1.patch".to_owned(), "the whole".to_owned())];
            let material = Material {
                note: "the note",
                directions: "",
                repairs: &round.repairs,
                changes: &round.changes,
                review: &review,
                before,
            };
            check(
                &Asked {
                    demands: None,
                    dir: &self.path(),
                    call: id,
                    runs_on: Ok(on),
                    material: &material,
                    repairs: &round.named,
                    dispute: None,
                    holds: &|_| Ok(true),
                    ledger: ledger(),
                    lost,
                },
                &mut |_, launch, stage| {
                    self.launches.borrow_mut().push(launch.clone());
                    reply(launch, stage)
                },
            )
        }

        fn launched(&self) -> usize {
            self.launches.borrow().len()
        }
    }

    fn brought(session: &str, answer: String, total: u64) -> Brought {
        Brought {
            ran: Ran::Answered,
            answer,
            session: Some(session.to_owned()),
            spent: spent(session, total),
        }
    }

    fn never(_: &Launch, _: &Path) -> Result<Brought, String> {
        panic!("a call that was not due")
    }

    /// The input tokens of all its launches, and how many of them used more, or an
    /// unknown amount.
    fn charged(conversation: &Conversation) -> (u64, usize) {
        let calls = conversation.calls.iter();
        let charges = calls.flat_map(|call| call.executions.iter().map(|it| it.charge));
        charges.fold((0, 0), |(input, open), charge| match charge {
            Charge::Known(usage) => (input + usage.input, open),
            Charge::AtLeast(usage) => (input + usage.input, open + 1),
            Charge::Unknown => (input, open + 1),
        })
    }

    /// The claims that a check is told not to raise again are part of its question: beside
    /// another list the same repairs are checked again, once, in the same conversation.
    #[test]
    fn another_list_of_earlier_claims_asks_for_a_new_check() {
        let reviewer = Reviewer::new();
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let done = |_: &Launch, _: &Path| Ok(brought(THREAD, says('c', DONE), 130));
        let ended = reviewer.check((&first, &id, "a"), None, &done);
        let Ok(Ended::Answered(checked)) = ended else {
            panic!("{ended:?}");
        };
        let before = [checked.inventory(&[]).expect("inventory")];
        for asked in [&done as &dyn Fn(&Launch, &Path) -> _, &never] {
            let again = reviewer.check_beside((&first, &id, "a"), &before, None, asked);
            let Ok(Ended::Answered(again)) = again else {
                panic!("{again:?}");
            };
            assert_eq!(again.call.part, 2);
        }
        let old = reviewer.check((&first, &id, "a"), None, &never);
        assert_eq!(old, Ok(Ended::Answered(checked)));
    }

    /// #10608: a new part of an answered check is waited for by itself, and has its
    /// attempts again. The answer that is there stays.
    #[test]
    fn an_outage_at_a_later_part_of_a_check_is_waited_for() {
        let reviewer = Reviewer::new();
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let done = |_: &Launch, _: &Path| Ok(brought(THREAD, says('c', DONE), 130));
        let ended = reviewer.check((&first, &id, "a"), None, &done);
        let Ok(Ended::Answered(checked)) = ended else {
            panic!("{ended:?}");
        };
        let before = [checked.inventory(&[]).expect("inventory")];
        let fails = |_: &Launch, _: &Path| {
            Ok(Brought {
                ran: Ran::Failed {
                    why: "exit 1".to_owned(),
                },
                ..brought(THREAD, String::new(), 130)
            })
        };
        let out = reviewer.check_beside((&first, &id, "a"), &before, None, &fails);
        assert_eq!(out, Ok(Ended::Failed("exit 1".to_owned())));
        let spent = reviewer.check_beside((&first, &id, "a"), &before, None, &never);
        assert_eq!(spent, out);

        let mut conversation = reviewer.conversation();
        let due = CallId {
            part: 2,
            ..id.clone()
        };
        let waits: Vec<CallId> = (conversation.outages().iter())
            .map(|it| it.call.clone())
            .collect();
        assert_eq!(waits, [due]);
        conversation.wait_for(&waits, "2026-12-31T10:00:00Z");
        conversation.renew();
        reviewer.keep(&conversation);
        let back = reviewer.check_beside((&first, &id, "a"), &before, None, &done);
        let Ok(Ended::Answered(back)) = back else {
            panic!("{back:?}");
        };
        assert_eq!((back.call.part, back.call.attempt), (2, 3));
        assert_eq!(reviewer.conversation().outages(), Vec::<&Missed>::new());
        let old = reviewer.check((&first, &id, "a"), None, &never);
        assert_eq!(old, Ok(Ended::Answered(checked)));
    }

    /// #9830: the first repair satisfies the example alone and fails its
    /// check, which finds a regression too. The second one carries evidence
    /// for the recovery. Both checks go on in the search's session.
    #[test]
    fn a_superficial_repair_fails_its_check_and_a_complete_one_passes() {
        let reviewer = Reviewer::new();
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let found = "## 7b-1. not done: a file cut in a line still reads\ncase 1: holds: refused\ncase 2: fails: it reads\n## new 1. the lock stays\nat: src/a.rs:20\nAfter a refusal nobody can write.\nAssumption: none\nRepair: let it go\nnew: 1";
        let ended = reviewer
            .check((&first, &id, "a"), None, &|launch, stage| {
                assert_eq!(launch.resume.as_deref(), Some(THREAD));
                let settled = fs::read_to_string(stage.join("settled.md")).expect("settled");
                assert!(settled.contains("case 2: cut in a line"), "{settled}");
                assert!(stage.join("review/diff-1.patch").is_file());
                Ok(brought(THREAD, says('c', found), 130))
            })
            .expect("checked");
        let Ended::Answered(checked) = ended else {
            panic!("{ended:?}");
        };
        assert_eq!(checked.still_due(&first.repairs), [due()]);
        let inventory = checked.inventory(&[]).expect("inventory");
        assert_eq!(inventory.sorting, Sorting::Pending);
        assert_eq!(inventory.claims.len(), 1);
        // Asked for again, it gives the same claims and launches nothing.
        let again = reviewer.check((&first, &id, "a"), None, &never);
        assert_eq!(again, Ok(Ended::Answered(checked)));

        let second = round(2, 'd', "test a_stop_while_reading: the file stays");
        let Answer::Fixed(fix) = &second.repairs.answers[0] else {
            panic!("a repair");
        };
        assert!(
            (fix.evidence().iter()).any(|one| one.reference == "a_stop_while_reading"),
            "the recovery"
        );
        let ended = reviewer.check((&second, &call(3, Duty::Check), "a"), None, &|_, _| {
            Ok(brought(THREAD, says('d', DONE), 150))
        });
        let Ok(Ended::Answered(checked)) = ended else {
            panic!("{ended:?}");
        };
        assert_eq!(checked.still_due(&second.repairs), []);
        let conversation = reviewer.conversation();
        assert_eq!(conversation.generations.len(), 1);
        assert_eq!(charged(&conversation).0, 150);
        assert_eq!(reviewer.launched(), 2);
    }

    /// A lost session, another account and a stand-in each begin a session
    /// that gets everything, and the claims come out the same.
    #[test]
    fn a_session_that_cannot_go_on_is_replaced_with_its_reason() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let stand_in = stand_in(&id);
        for (id, account, began, calls) in [
            (&id, "a", Began::Lost, 2),
            (&id, "b", Began::OtherAccount, 1),
            (&stand_in, "a", Began::StandIn, 1),
        ] {
            let reviewer = Reviewer::new();
            let ended = reviewer.check((&first, id, account), None, &|launch, stage| {
                if launch.resume.is_some() {
                    return Ok(Brought {
                        ran: Ran::SessionLost {
                            why: "no such session".to_owned(),
                        },
                        answer: String::new(),
                        session: None,
                        spent: Spent {
                            whole: true,
                            ..Spent::default()
                        },
                    });
                }
                assert_eq!(launch.began, began);
                let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
                assert!(brief.contains("the repository's rules in full"), "{brief}");
                assert!(stage.join("review/diff-1.patch").is_file());
                Ok(brought("s2", says('c', DONE), 40))
            });
            assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
            assert_eq!(reviewer.launched(), calls);
            let conversation = reviewer.conversation();
            assert_eq!(conversation.generations.len(), 2);
            assert_eq!(conversation.generations[1].began, began);
            assert_eq!(charged(&conversation).0, 140);
            assert!(reviewer.check((&first, id, account), None, &never).is_ok());
        }
    }

    /// A stop before the launch, after it, after the answer and while the usage
    /// is written.
    #[test]
    fn a_stopped_check_goes_on_and_repeats_no_call() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        // Before the launch: a choice with a session stands, whatever the account is now.
        let reviewer = Reviewer::new();
        let mut conversation = reviewer.conversation();
        conversation.plan(&id, &runs_on("a")).expect("planned");
        reviewer.keep(&conversation);
        let started = RefCell::new(String::new());
        let file = reviewer.path().join(CONVERSATION);
        let answer = |launch: &Launch, _: &Path| {
            assert_eq!(launch.runs_on, runs_on("a"));
            assert_eq!(launch.resume.as_deref(), Some(THREAD));
            *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
            Ok(brought(THREAD, says('c', DONE), 130))
        };
        let ended = reviewer.check((&first, &id, "b"), None, &answer);
        let after = fs::read_to_string(&file).expect("saved");
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
        // After the answer, the usage not yet written.
        fs::write(&file, &*started.borrow()).expect("as at the stop");
        assert_eq!(reviewer.check((&first, &id, "a"), None, &never), ended);
        assert_eq!(fs::read_to_string(&file).expect("saved"), after);
        assert_eq!(charged(&reviewer.conversation()).0, 130);
        // After the launch, with no reply.
        let reply = reviewer
            .path()
            .join("check-2-1/child-generic-1/reply-1.json");
        let kept = fs::read(&reply).expect("the reply");
        fs::remove_file(&reply).expect("removed");
        fs::write(&file, &*started.borrow()).expect("as at the stop");
        let ended = reviewer.check((&first, &id, "a"), None, &never);
        assert_eq!(ended, Ok(Ended::Uncertain(Box::new(nth(&id, 1)))));
        let ended = reviewer.check((&first, &id, "a"), Some(&nth(&id, 1)), &|_, _| {
            Ok(brought(THREAD, says('c', DONE), 160))
        });
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
        let conversation = reviewer.conversation();
        assert_eq!(charged(&conversation).0, 160);
        assert_eq!(charged(&conversation).1, 1, "the lost call stays visible");
        assert_eq!(reviewer.launched(), 2);
        // The late reply is kept from the answers, and is below what was seen.
        fs::write(&reply, kept).expect("late");
        let again = reviewer.check((&first, &id, "a"), None, &never);
        assert_eq!(again, ended);
        assert_eq!(charged(&reviewer.conversation()).0, 160);
    }

    #[test]
    fn an_answer_that_cannot_be_read_gets_one_more_attempt() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let reviewer = Reviewer::new();
        let ended = reviewer.check((&first, &id, "a"), None, &|_, stage| {
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            let second = stage.starts_with(reviewer.path().join("check-2-1/child-generic-2"));
            assert_eq!(
                brief.contains("could not be taken: not judged: 7b-1"),
                second
            );
            Ok(brought(THREAD, says('c', "new: 0"), 110))
        });
        assert_eq!(ended, Ok(Ended::Refused("not judged: 7b-1".to_owned())));
        assert_eq!(reviewer.launched(), 2);
        assert_eq!(
            reviewer.check((&first, &id, "a"), Some(&nth(&id, 2)), &never),
            ended
        );
        // Begun for one head, it is no check of another.
        let other = round(1, 'd', "none: it writes nothing");
        let refused = reviewer.check((&other, &id, "a"), None, &never);
        assert!(
            refused
                .expect_err("other commits")
                .contains("begun for something else")
        );
    }

    /// A launch that was stopped, had no login or never began ends the work for
    /// now, on either attempt and after a stop of larch too. It spends none.
    #[test]
    fn a_launch_that_was_no_attempt_leaves_the_attempt() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let ran = |ran: Ran| Brought {
            ran,
            ..brought(THREAD, String::new(), 110)
        };
        let why = || "no such directory".to_owned();
        for (ran, expected, used) in [
            (Ok(ran(Ran::Stopped)), Ended::Stopped, 110),
            (Ok(ran(Ran::SignedOut)), Ended::SignedOut, 110),
            (Err(why()), Ended::NotLaunched(why()), 100),
        ] {
            for failed_before in [false, true] {
                let reviewer = Reviewer::new();
                let file = reviewer.path().join(CONVERSATION);
                let started = RefCell::new(String::new());
                let halts = |launch: &Launch, _: &Path| {
                    assert_eq!(launch.runs_on, runs_on("a"));
                    if failed_before && reviewer.launched() == 1 {
                        return Ok(brought(THREAD, says('c', "new: 0"), 100));
                    }
                    *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
                    ran.clone()
                };
                for account in ["a", "b", "a"] {
                    let ended = reviewer.check((&first, &id, account), None, &halts);
                    assert_eq!(ended, Ok(expected.clone()));
                }
                // Stopped after the reply was saved.
                fs::write(&file, &*started.borrow()).expect("as at the stop");
                let ended = reviewer.check((&first, &id, "a"), None, &never);
                assert_eq!(ended, Ok(expected.clone()));
                assert_eq!(charged(&reviewer.conversation()).0, used);
                let launched = reviewer.launched();
                let ended = reviewer.check((&first, &id, "a"), None, &|_, _| {
                    Ok(brought(THREAD, says('c', "new: 0"), 120))
                });
                assert_eq!(ended, Ok(Ended::Refused("not judged: 7b-1".to_owned())));
                let left = if failed_before { 1 } else { 2 };
                assert_eq!(reviewer.launched() - launched, left);
                assert_eq!(charged(&reviewer.conversation()).0, 120);
            }
        }
    }

    /// B587 of #10465: a first call ends before it has a session, and another account
    /// takes the place of its own under the same name. Each launch costs what the
    /// account it was made on pays.
    #[test]
    fn a_launch_without_a_session_is_priced_by_the_account_it_is_made_on() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let model = "gpt-6.3-astra";
        let paid = |billing: Billing| RunsOn {
            setup: Setup {
                model: model.to_owned(),
                ..runs_on("epic").setup
            },
            billing,
            ..runs_on("epic")
        };
        let [old, new] = [Billing::Subscription, Billing::Metered];
        for ran in [Ran::Stopped, Ran::SignedOut] {
            let reviewer = Reviewer::new();
            reviewer.keep(&Conversation::new(&id));
            let halts = |_: &Launch, _: &Path| {
                Ok(Brought {
                    ran: ran.clone(),
                    answer: String::new(),
                    session: None,
                    spent: Spent::default(),
                })
            };
            for billing in [old, old, new] {
                let ended = reviewer.check_on((&first, &id, &paid(billing)), &[], None, &halts);
                assert!(
                    matches!(ended, Ok(Ended::Stopped | Ended::SignedOut)),
                    "{ended:?}"
                );
            }
            let ended = reviewer.check_on((&first, &id, &paid(new)), &[], None, &|_, _| {
                Ok(brought("s2", says('c', DONE), 40))
            });
            assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
            let expected = [old, old, new, new];
            let launched: Vec<RunsOn> = (reviewer.launches.borrow().iter())
                .map(|launch| launch.runs_on.clone())
                .collect();
            assert_eq!(launched, expected.map(paid));
            let conversation = reviewer.conversation();
            let rates: Vec<_> = (conversation.calls[0].executions.iter())
                .map(|one| one.rate)
                .collect();
            let prices = ledger().prices;
            let due = expected.map(|billing| prices.lookup(model, billing).expect("a price"));
            assert_eq!(rates, due);
            assert_eq!(conversation.generations.len(), 2, "one for each account");
        }
    }

    /// A stand-in finds the call of the one it stands for: its saved answer is
    /// the work's, and without one nothing is launched until it counts as lost.
    #[test]
    fn a_stand_in_takes_no_work_that_may_be_done() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let stand_in = stand_in(&id);
        let reviewer = Reviewer::new();
        let file = reviewer.path().join(CONVERSATION);
        let started = RefCell::new(String::new());
        let ended = reviewer.check((&first, &id, "a"), None, &|_, _| {
            *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
            Ok(brought(THREAD, says('c', DONE), 130))
        });
        for _ in 0..2 {
            fs::write(&file, &*started.borrow()).expect("as at the stop");
            assert_eq!(
                reviewer.check((&first, &stand_in, "a"), None, &never),
                ended
            );
            assert_eq!(charged(&reviewer.conversation()), (130, 0));
            assert_eq!(
                reviewer.check((&first, &stand_in, "a"), None, &never),
                ended
            );
        }
        fs::remove_file(
            reviewer
                .path()
                .join("check-2-1/child-generic-1/reply-1.json"),
        )
        .expect("removed");
        fs::write(&file, &*started.borrow()).expect("as at the stop");
        let uncertain = reviewer.check((&first, &stand_in, "a"), None, &never);
        assert_eq!(uncertain, Ok(Ended::Uncertain(Box::new(nth(&id, 1)))));
        let ended = reviewer.check(
            (&first, &stand_in, "a"),
            Some(&nth(&id, 1)),
            &|launch, _| {
                assert_eq!(launch.began, Began::StandIn);
                Ok(brought("s2", says('c', DONE), 40))
            },
        );
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
        assert_eq!(reviewer.launched(), 2);
    }

    /// A decision that a launch is lost holds for that one: not for a
    /// stand-in's begun since, and not for a later launch of the same call.
    #[test]
    fn a_launch_counts_as_lost_only_by_its_own_name() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let other = stand_in(&id);
        let reviewer = Reviewer::new();
        let mut conversation = reviewer.conversation();
        conversation.plan(&id, &runs_on("a")).expect("planned");
        conversation.start(&id, terms()).expect("started");
        let stopped = reply(&id, "", spent(THREAD, 110));
        conversation.again(&stopped).expect("stopped");
        conversation.start(&id, terms()).expect("started again");
        reviewer.keep(&conversation);
        let lost = nth(&id, 1);
        let ended = reviewer.check((&first, &id, "a"), Some(&lost), &never);
        let open = nth(&id, 2);
        assert_eq!(ended, Ok(Ended::Uncertain(Box::new(open.clone()))));
        conversation.end(&id, End::Superseded, None).expect("lost");
        conversation.plan(&other, &runs_on("a")).expect("planned");
        conversation.start(&other, terms()).expect("started");
        reviewer.keep(&conversation);
        let ended = reviewer.check((&first, &id, "a"), Some(&open), &never);
        assert_eq!(ended, Ok(Ended::Uncertain(Box::new(nth(&other, 1)))));
        assert_eq!(reviewer.conversation(), conversation);
    }

    /// A missing login stops the check until the same account has one, on
    /// either attempt: a stand-in doesn't get round it. It may take the work of
    /// a call that was only chosen.
    #[test]
    fn a_stand_in_gets_round_no_missing_login() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let answers = |launch: &Launch, _: &Path| {
            let session = launch.resume.as_deref().unwrap_or("s2");
            Ok(brought(session, says('c', DONE), 130))
        };
        for (failed_before, chosen_before) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let reviewer = Reviewer::new();
            if chosen_before {
                let mut conversation = reviewer.conversation();
                let other = stand_in(&id);
                conversation.plan(&other, &runs_on("a")).expect("planned");
                reviewer.keep(&conversation);
            }
            let ended = reviewer.check((&first, &id, "a"), None, &|_, _| {
                if failed_before && reviewer.launched() == 1 {
                    return Ok(brought(THREAD, says('c', "new: 0"), 100));
                }
                Ok(Brought {
                    ran: Ran::SignedOut,
                    ..brought(THREAD, String::new(), 110)
                })
            });
            assert_eq!(ended, Ok(Ended::SignedOut));
            let before = reviewer.conversation();
            for _ in 0..2 {
                let refused = reviewer.check((&first, &stand_in(&id), "a"), None, &never);
                let why = refused.expect_err("the account has no login");
                assert!(why.contains("once its account is signed in"), "{why}");
                assert_eq!(reviewer.conversation(), before);
            }
            // A refused launch says nothing of the login.
            let ended = reviewer.check((&first, &id, "a"), None, &|_, _| Err("no".to_owned()));
            assert_eq!(ended, Ok(Ended::NotLaunched("no".to_owned())));
            let refused = reviewer.check((&first, &stand_in(&id), "a"), None, &never);
            assert!(refused.is_err(), "{refused:?}");
            let ended = reviewer.check((&first, &id, "b"), None, &answers);
            assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
            let last = reviewer.launches.borrow().last().cloned();
            assert_eq!(last.map(|launch| launch.runs_on), Some(runs_on("a")));
            assert_eq!(charged(&reviewer.conversation()), (130, 0));
        }
        let reviewer = Reviewer::new();
        let mut conversation = reviewer.conversation();
        conversation.plan(&id, &runs_on("a")).expect("planned");
        reviewer.keep(&conversation);
        let ended = reviewer.check((&first, &stand_in(&id), "a"), None, &answers);
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
    }

    /// The machine fails after the second launch of a call that was stopped
    /// before. The first one's reply is still there, and is not the second's.
    #[test]
    fn an_earlier_launchs_reply_is_never_a_later_ones() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let reviewer = Reviewer::new();
        let file = reviewer.path().join(CONVERSATION);
        let started = RefCell::new(String::new());
        let stops = |_: &Launch, _: &Path| {
            *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
            Ok(Brought {
                ran: Ran::Stopped,
                spent: Spent {
                    thread: None,
                    total: None,
                    ..spent(THREAD, 20)
                },
                ..brought(THREAD, String::new(), 20)
            })
        };
        for _ in 0..2 {
            let ended = reviewer.check((&first, &id, "a"), None, &stops);
            assert_eq!(ended, Ok(Ended::Stopped));
        }
        let replies = reviewer.path().join("check-2-1/child-generic-1");
        assert!(replies.join("reply-1.json").is_file());
        fs::remove_file(replies.join("reply-2.json")).expect("removed");
        fs::write(&file, &*started.borrow()).expect("as at the failure");
        let ended = reviewer.check((&first, &id, "a"), None, &never);
        assert_eq!(ended, Ok(Ended::Uncertain(Box::new(nth(&id, 2)))));
        let (used, open) = charged(&reviewer.conversation());
        assert_eq!((used, open), (120, 1));
    }

    /// The frontier reviewer checks every repair, whoever found the defect.
    /// When it fails twice, its stand-in checks them all in the same round,
    /// after reading what the search found. The proposer is never asked.
    #[test]
    fn a_stand_in_checks_every_repair() {
        let first = round(1, 'c', "none: it writes nothing");
        let panel = Panel::shipped().expect("a panel");
        let reviewer = Reviewer::new();
        let with = Cover {
            dir: &reviewer.path(),
            panel: &panel,
            runs_on: &|_| Ok(runs_on("a")),
            attempts: [ATTEMPTS; 2],
            takes_part: &[],
        };
        let covered = cover(&call(2, Duty::Check), &with, &mut |id, _| {
            reviewer.check((&first, id, "a"), None, &|launch, stage| {
                if launch.began != Began::StandIn {
                    return Ok(brought(THREAD, String::new(), 110));
                }
                let read = |name| fs::read_to_string(stage.join(name)).expect("staged");
                assert_eq!(
                    read("earlier/search-1-1-child-generic.md"),
                    "the lock stays"
                );
                let settled = read("settled.md");
                assert!(settled.contains("settled on: run crash_run: the tail is gone"));
                let brief = read("brief.md");
                assert!(brief.contains("the repository's rules in full"), "{brief}");
                Ok(brought("s2", says('c', DONE), 40))
            })
        });
        let Ok(Covered::Answered { answer, instead_of }) = covered else {
            panic!("{covered:?}");
        };
        assert_eq!(answer.verdicts.len(), first.repairs.due.len());
        assert_eq!(answer.call.reviewer.as_str(), "child-generic-substitute");
        assert_eq!(answer.call.place.round, 2);
        let out = instead_of.expect("who was out");
        assert_eq!(out.call.reviewer.as_str(), "child-generic");
        assert_eq!(reviewer.launched(), 3);
        let mut proposer = call(2, Duty::Check);
        proposer.reviewer = Party::new("child-proposer").expect("party");
        let refused = cover::<Checked>(&proposer, &with, &mut |_, _| panic!("no call"));
        assert!(refused.expect_err("no right").contains("may not check"));
    }

    fn commit_file(dir: &Path, name: &str, text: &str, subject: &str) -> Commit {
        fs::write(dir.join(name), text).expect("written");
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "--quiet", "-m", subject]);
        head(dir)
    }

    fn head(dir: &Path) -> Commit {
        Commit::new(&git(dir, &["rev-parse", "HEAD"])).expect("commit")
    }

    /// Two pushes since the review: the repair, then a merge of the target,
    /// resolved by hand.
    #[test]
    fn the_change_since_the_review_marks_what_the_target_brought() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "--quiet", "-b", "main"]);
        let base = commit_file(dir, "a.txt", "one\n", "base");
        git(dir, &["checkout", "--quiet", "-b", "pr"]);
        let reviewed = commit_file(dir, "a.txt", "ours\n", "the change");
        let repaired = commit_file(dir, "repair.txt", "repair\n", "the repair");
        git(dir, &["checkout", "--quiet", "main"]);
        fs::write(dir.join("a.txt"), "theirs\n").expect("written");
        let target = commit_file(dir, "later.txt", "later\n", "the target");
        git(dir, &["checkout", "--quiet", "pr"]);
        let merge = ["merge", "--no-ff", "--no-edit", "main"];
        assert!(!recorded_merge("repair_check", dir, &merge), "a conflict");
        fs::write(dir.join("a.txt"), "both\n").expect("written");
        git(dir, &["add", "a.txt"]);
        git(dir, &["commit", "--quiet", "--no-edit"]);
        let merged = head(dir);
        let at = |base: &Commit, head: &Commit| Revision {
            of: "acme/widgets#12".to_owned(),
            base: base.clone(),
            head: head.clone(),
        };
        let runner = RecordedGit::new("repair_check");
        let clone = ReviewClone::new(dir, &runner);
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let change = runtime
            .block_on(since(
                &clone,
                (&at(&base, &reviewed), &at(&target, &merged)),
                std::slice::from_ref(&repaired),
            ))
            .expect("the change");
        assert!(change.goes_on);
        assert_eq!(
            change.files,
            [
                (Origin::Both, "a.txt".to_owned()),
                (Origin::Target, "later.txt".to_owned()),
                (Origin::Own, "repair.txt".to_owned()),
            ]
        );
        assert!(change.own.contains("+both") && change.own.contains("+repair"));
        assert!(!change.own.contains("later.txt"), "{}", change.own);
        assert!(change.target.contains("+later") && !change.target.contains("a.txt"));
        assert!(!change.target.contains("repair.txt"), "{}", change.target);
        assert!(change.resolutions.contains("conflict in a.txt"));
        let pushes: Vec<_> = (change.pushes.iter())
            .map(|push| {
                let commits = push.commits.iter();
                let commits: Vec<_> = commits.map(|(origin, id, _)| (*origin, id)).collect();
                (&push.head, commits)
            })
            .collect();
        assert_eq!(
            pushes,
            [
                (&repaired, vec![(Origin::Own, &repaired)]),
                (
                    &merged,
                    vec![(Origin::Target, &target), (Origin::Own, &merged)]
                ),
            ]
        );

        // All of it is the PR's own: no path is named, however many there are.
        let change = runtime.block_on(since(
            &clone,
            (&at(&base, &reviewed), &at(&base, &repaired)),
            std::slice::from_ref(&repaired),
        ));
        let change = change.expect("the change");
        assert_eq!(change.files, [(Origin::Own, "repair.txt".to_owned())]);
        assert!(change.own.contains("+repair"));
        assert_eq!(change.target, "");
    }

    /// The target's change came in by a plain merge, and a later commit of the PR undid it:
    /// between the two heads nothing shows that.
    #[test]
    fn what_undoes_the_targets_change_is_the_prs_own() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "--quiet", "-b", "main"]);
        let base = commit_file(dir, "rule.txt", "old\n", "base");
        git(dir, &["checkout", "--quiet", "-b", "pr"]);
        let reviewed = commit_file(dir, "a.txt", "ours\n", "the change");
        git(dir, &["checkout", "--quiet", "main"]);
        fs::write(dir.join("later.txt"), "later\n").expect("written");
        let target = commit_file(dir, "rule.txt", "checked\n", "the target");
        git(dir, &["checkout", "--quiet", "pr"]);
        git(dir, &["merge", "--quiet", "--no-edit", "main"]);
        let merged = head(dir);
        let undone = commit_file(dir, "rule.txt", "old\n", "the repair");
        let at = |base: &Commit, head: &Commit| Revision {
            of: "acme/widgets#12".to_owned(),
            base: base.clone(),
            head: head.clone(),
        };
        let runner = RecordedGit::new("repair_check");
        let clone = ReviewClone::new(dir, &runner);
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let (read, now) = (at(&base, &reviewed), at(&target, &undone));
        let change = runtime.block_on(since(&clone, (&read, &now), &[]));
        let change = change.expect("the change");
        assert_eq!(
            change.files,
            [
                (Origin::Target, "later.txt".to_owned()),
                (Origin::Both, "rule.txt".to_owned()),
            ]
        );
        let own = &change.own;
        assert!(own.contains("-checked\n+old"), "{own}");
        assert!(!own.contains("later.txt"), "{own}");
        let kept = runtime.block_on(touched(&clone, &read, &now));
        let kept = kept.expect("read").expect("a change");
        assert_eq!(kept.paths, ["rule.txt"]);
        assert!(!kept.equivalent);
        let plain = runtime.block_on(touched(&clone, &read, &at(&target, &merged)));
        let plain = plain.expect("read").expect("a change");
        assert!(plain.paths.is_empty() && plain.equivalent, "{plain:?}");
    }

    /// Git carries what the target changed to the path that the PR renamed the file to. What
    /// undoes it there is the PR's own too, though the target never had that path.
    #[test]
    fn what_undoes_the_targets_change_in_a_renamed_file_is_the_prs_own() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "--quiet", "-b", "main"]);
        let text =
            |checks: &str| format!("one\ntwo\nthree\nfour\nfive\nsix\n{checks}seven\neight\n");
        let base = commit_file(dir, "old.rs", &text(""), "base");
        git(dir, &["checkout", "--quiet", "-b", "pr"]);
        fs::remove_file(dir.join("old.rs")).expect("removed");
        let reviewed = commit_file(dir, "new.rs", &text(""), "the change");
        git(dir, &["checkout", "--quiet", "main"]);
        let target = commit_file(dir, "old.rs", &text("check\n"), "the target");
        git(dir, &["checkout", "--quiet", "pr"]);
        git(dir, &["merge", "--quiet", "--no-edit", "main"]);
        let merged = head(dir);
        let carried = fs::read_to_string(dir.join("new.rs")).expect("read");
        assert_eq!(carried, text("check\n"));
        fs::write(dir.join("fix.rs"), "fixed\n").expect("written");
        let undone = commit_file(dir, "new.rs", &text(""), "the repair");
        let at = |base: &Commit, head: &Commit| Revision {
            of: "acme/widgets#12".to_owned(),
            base: base.clone(),
            head: head.clone(),
        };
        let runner = RecordedGit::new("repair_check");
        let clone = ReviewClone::new(dir, &runner);
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let (read, now) = (at(&base, &reviewed), at(&target, &undone));
        let change = runtime.block_on(since(&clone, (&read, &now), &[]));
        let own = change.expect("the change").own;
        assert!(own.contains("new.rs") && own.contains("-check\n"), "{own}");
        let kept = runtime.block_on(touched(&clone, &read, &now));
        let kept = kept.expect("read").expect("a change");
        assert_eq!(kept.paths, ["fix.rs", "new.rs"]);
        let plain = runtime.block_on(touched(&clone, &read, &at(&target, &merged)));
        let plain = plain.expect("read").expect("a change");
        assert_eq!(plain.paths, ["new.rs"], "{plain:?}");
    }

    /// A landing reads a bare clone, where git has no attributes. So a merge that only they
    /// made clean counts as the PR's own here too, where its author can still name it.
    #[test]
    fn a_merge_by_an_attribute_is_the_prs_own() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "--quiet", "-b", "main"]);
        commit_file(dir, "log.txt", "one\n", "base");
        git(dir, &["checkout", "--quiet", "-b", "pr"]);
        let reviewed = commit_file(dir, "ours.txt", "ours\n", "the change");
        git(dir, &["checkout", "--quiet", "main"]);
        let target = commit_file(dir, "log.txt", "one\ntheirs\n", "the target");
        git(dir, &["checkout", "--quiet", "pr"]);
        git(dir, &["merge", "--quiet", "--no-edit", "main"]);
        let merged = head(dir);
        // What git says inside the repository's folder of a file with `merge=union`.
        let tree = git(dir, &["rev-parse", "HEAD:"]);
        let runner = AnsweringRunner::new(move |asked| {
            let plain = asked.line()[1] == "merge-tree" && asked.directory.ends_with(".git");
            plain.then(|| {
                let said = format!("{tree}\0log.txt\0");
                ProcessOutputBuilder::failure(1).stdout(said).build()
            })
        });
        let clone = ReviewClone::new(dir, &runner);
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let made = |before: &Commit, now: &Commit| {
            runtime.block_on(clone.made(target.as_str(), before.as_str(), now.as_str()))
        };
        assert_eq!(made(&reviewed, &merged), Ok(vec![merged.to_string()]));
        // A head without what was read is no repair of it.
        let why = made(&merged, &reviewed).expect_err("left behind");
        assert!(why.contains("doesn't go on from"), "{why}");
    }

    /// More paths than one program may be given are asked for in parts, and none is lost.
    #[test]
    fn a_diff_of_many_paths_is_read_in_parts() {
        let folder = RunFolder::new();
        let paths: Vec<String> = (0..3_000)
            .map(|it| format!(":(top,literal){}/{it}.txt", "long".repeat(25)))
            .collect();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let asked_for = Arc::clone(&calls);
        let runner = AnsweringRunner::new(move |asked| {
            let line = asked.line();
            let at = line.iter().position(|it| *it == "--").expect("paths");
            let own = line[at + 1..].join("\n") + "\n";
            asked_for.lock().expect("calls").push(own.len());
            Some(ProcessOutputBuilder::success().stdout(own).build())
        });
        let clone = ReviewClone::new(folder.path(), &runner);
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let diff = runtime.block_on(clone.diff(&"a".repeat(40), &"b".repeat(40), &paths, false));
        let diff = String::from_utf8(diff.expect("the diff")).expect("text");
        assert!(diff.lines().eq(paths.iter().map(String::as_str)));
        let calls = calls.lock().expect("calls").clone();
        assert!(
            calls.len() > 1 && calls.iter().all(|it| *it <= 128 * 1024),
            "{calls:?}"
        );
    }

    /// Elsewhere the check is given again with its repairs, and calls nobody.
    #[test]
    fn a_check_and_its_repairs_come_back_from_their_comments() {
        const TARGET: &str = "acme/widgets#12";
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let (first, id) = (
            round(1, 'c', "none: it writes nothing"),
            call(2, Duty::Check),
        );
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let forge = FakeRunForge::new(kind);
            forge.add_project("acme/widgets");
            forge.add_issue(TARGET, "The change", "");
            let (here, there) = (Reviewer::new(), RunFolder::new());
            let ended = here.check((&first, &id, "a"), None, &|_, _| {
                Ok(brought(THREAD, says('c', DONE), 130))
            });
            let Ok(Ended::Answered(checked)) = &ended else {
                panic!("{ended:?}");
            };
            let keeper = |root| Keeper {
                root,
                subject: "acme/widgets#7",
                unit: &id.place.unit,
            };
            let mine = keeper(here.dir.path());
            mine.keep(checked).expect("kept");
            let step = here.dir.path().join("step");
            fs::create_dir_all(step.join("review-1")).expect("a round");
            let repairs = write(&first.repairs).expect("text");
            fs::write(step.join("review-1/repairs-1.json"), &repairs).expect("repairs");
            let keep = |_: &str| Ok(());
            let posted = mine.post_all(&forge, TARGET, &step, Shown::ToReaders, &keep);
            let posted = runtime.block_on(posted);
            assert_eq!(posted, Ok(()));

            let theirs = keeper(there.path());
            let fetched = runtime.block_on(theirs.fetch(&forge, TARGET));
            fetched.expect("fetched");
            let there = Reviewer {
                dir: there,
                launches: RefCell::default(),
            };
            assert_eq!(there.check((&first, &id, "a"), None, &never), ended);
            let other = round(1, 'd', "none: it writes nothing");
            let refused = there.check((&other, &id, "a"), None, &never);
            assert!(
                refused
                    .expect_err("other repairs")
                    .contains("other repairs")
            );
        }
    }
}
