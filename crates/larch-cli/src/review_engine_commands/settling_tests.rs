#[cfg(test)]
mod review_engine_settling_tests {
    use super::super::{
        driving::{Brought, Out},
        keeping::{Keeper, Shown},
        keeping_tests::review_engine_keeping_tests::ledger,
        outages::Waits,
        settling::{Asked, Held, SETTLEMENT, SORTED, Settled, Trees, again, contest, settle},
    };
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        implement_epic::{
            cost::prices::Billing,
            forge::ForgeKind,
            panel_answer::{CLOSE, OPEN},
        },
        review_engine::{
            call::{CallId, Duty},
            claims::{Inventory, Proposal},
            conversation::{Launch, Launched, Ran, RunsOn, Spent},
            panel::{Panel, Reviewer},
            record::write,
            settled::{Contested, Settled as Outcome, Settlement},
            settling::{Ground, Material},
            subject::{
                Assignment, Commit, Digest, FindingRef, ItemId, Party, Place, Revision, Unit,
            },
        },
    };
    use larch_test_support::{FakeRunForge, RunFolder, git};
    use std::{
        cell::RefCell,
        fs,
        path::{Path, PathBuf},
        sync::{Condvar, Mutex},
        time::Duration,
    };

    const REPAIR: &str = "repair | moderate | src/a.rs:1 loses it";
    const SEVERE: &str = "repair | severe | src/a.rs:1 loses a day's work";
    const LEAVE: &str = "leave | slight | src/a.rs:2 stops it";
    const STAYS: &str = "repair | moderate | stays | src/a.rs:2 runs too late";
    const STAYS_SEVERE: &str = "repair | severe | stays | src/a.rs:2 runs too late";
    const STAYS_LEFT: &str = "leave | slight | stays | src/a.rs:3 runs first";
    const GIVES_WAY: &str = "leave | slight | changed: src/a.rs:2 | src/a.rs:2 stops it before";
    const NO_FACT: &str = "leave | slight | changed: I am convinced | src/a.rs:2 stops it";
    const ASTRA: &str = "child-generic";
    const PEER: &str = "child-peer";
    const TARGET: &str = "acme/widgets#12";

    fn child() -> Unit {
        Unit::Child {
            step: "7b".to_owned(),
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    /// What a voice's call brings, by its brief.
    type Says<'a> = dyn Fn(&CallId, &str) -> Brought + Sync + 'a;

    fn says(answer: &str) -> Brought {
        Brought {
            ran: Ran::Answered,
            answer: format!("{OPEN}\n{answer}\n{CLOSE}\n"),
            session: Some("s1".to_owned()),
            spent: Spent {
                whole: true,
                ..Spent::default()
            },
        }
    }

    fn ends(ran: Ran) -> Brought {
        Brought {
            ran,
            session: None,
            ..says("")
        }
    }

    fn fails() -> Brought {
        ends(Ran::Failed {
            why: "rate".to_owned(),
        })
    }

    /// The claims that a brief asks about.
    fn ids(brief: &str) -> Vec<&str> {
        let heads = brief.lines().filter_map(|line| line.strip_prefix("## B"));
        heads.map(|line| &line[..3]).collect()
    }

    /// `verdict` for each claim of the brief.
    fn all(brief: &str, verdict: &str) -> Brought {
        let ids = ids(brief);
        let lines = ids.iter().map(|id| format!("B{id} | {verdict}"));
        says(&lines.collect::<Vec<_>>().join("\n"))
    }

    fn is_first(call: &CallId) -> bool {
        call.reviewer.as_str().contains("generic")
    }

    /// The verdicts of each exchange in turn: of the reviewer that searches first, then of
    /// its peer.
    fn course<'a>(words: &'a [[&'a str; 2]]) -> impl Fn(&CallId, &str) -> Brought + Sync + 'a {
        |call, brief| {
            let exchange = match call.duty {
                Duty::Discuss => call.part as usize,
                _ => 0,
            };
            all(brief, words[exchange][usize::from(!is_first(call))])
        }
    }

    fn nobody(_: &CallId, _: &str) -> Brought {
        panic!("a call")
    }

    /// A round's claims, one a file, and the calls made for them.
    struct Round {
        folder: RunFolder,
        inventory: Inventory,
        material: Vec<(String, String)>,
        calls: Mutex<Vec<String>>,
        out: Vec<(&'static str, Out)>,
        lost: Vec<Launched>,
        /// The duty whose batches may not begin.
        refused: Option<Duty>,
        /// Whether no stand-in may begin.
        alone: bool,
    }

    impl Round {
        fn new(unit: Unit, count: u32) -> Self {
            let place = Place {
                subject: "acme/widgets#7".to_owned(),
                unit,
                round: 1,
            };
            let epic = !matches!(place.unit, Unit::Child { .. });
            let whole = Assignment::new("whole").expect("assignment");
            let search = CallId {
                place: place.clone(),
                reviewer: party(if epic { "epic-generic" } else { ASTRA }),
                stands_for: None,
                assignment: whole.clone(),
                duty: Duty::Search,
                part: 1,
                attempt: 1,
            };
            let places: Vec<String> = (1..=count).map(|it| format!("src/f{it:02}.rs:1")).collect();
            let proposals = (1..).zip(&places).map(|(number, at)| Proposal {
                from: FindingRef {
                    place: place.clone(),
                    finder: search.reviewer.clone(),
                    assignment: whole.clone(),
                    number,
                    record: Digest::of("the search"),
                },
                title: "it is lost",
                at,
                text: "Situation: a stop between two writes",
                older: None,
                beside: None,
                carried: std::collections::BTreeSet::new(),
                kept: false,
            });
            let revision = Revision {
                of: TARGET.to_owned(),
                base: Commit::new(&"a".repeat(40)).expect("commit"),
                head: Commit::new(&"b".repeat(40)).expect("commit"),
            };
            let inventory = Inventory::collect(
                (&place, &[revision]),
                vec![search.clone()],
                Vec::new(),
                proposals.collect(),
                &[],
            );
            Self {
                folder: RunFolder::new(),
                inventory: inventory.expect("claims"),
                material: vec![(
                    "issue.md".to_owned(),
                    "It must keep every write.".to_owned(),
                )],
                calls: Mutex::default(),
                out: Vec::new(),
                lost: Vec::new(),
                refused: None,
                alone: false,
            }
        }

        fn child(count: u32) -> Self {
            Self::new(child(), count)
        }

        fn dir(&self) -> PathBuf {
            self.folder.path().join("step/review-1")
        }

        fn keeper(&self) -> Keeper<'_> {
            Keeper {
                root: self.folder.path(),
                subject: "acme/widgets#7",
                unit: &self.inventory.place.unit,
            }
        }

        fn settle(&self, says: &Says<'_>) -> Result<Settled, String> {
            let (panel, dir) = (Panel::shipped().expect("panel"), self.dir());
            let runs_on = |one: &Reviewer| {
                if let Some((_, out)) = self.out.iter().find(|(id, _)| *id == one.role.id) {
                    return Err(out.clone());
                }
                Ok(RunsOn {
                    setup: one.setup.clone(),
                    account: "own".to_owned(),
                    billing: Billing::Metered,
                })
            };
            let asked = Asked {
                dir: &dir,
                keeper: &self.keeper(),
                inventory: &self.inventory,
                earlier: &[],
                panel: &panel,
                runs_on: &runs_on,
                holds: &|_| Ok(true),
                ledger: ledger(),
                material: &Material {
                    scope: "`issue.md` is the issue.",
                    files: &self.material,
                    spec: &["issue.md"],
                    known_as: &[],
                    closed: &[],
                },
                lines: &|name| Ok(usize::from(name == "src/a.rs") * 3),
                lost: &self.lost,
                begin: &|batch| {
                    let refused = batch.iter().any(|it| {
                        Some(it.duty) == self.refused || self.alone && it.stands_for.is_some()
                    });
                    Ok(refused.then(|| "the tripwire".to_owned()))
                },
            };
            settle(&asked, &|call: &CallId, chosen: &Launch, stage: &Path| {
                let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
                assert!(stage.join("issue.md").is_file());
                self.calls.lock().expect("calls").push(format!(
                    "{} {:?} {} {}",
                    call.reviewer,
                    call.duty,
                    call.assignment,
                    chosen.resume.as_deref().unwrap_or("new")
                ));
                Ok(says(call, &brief))
            })
        }

        fn done(&self, says: &Says<'_>) -> Held {
            match self.settle(says).expect("settled") {
                Settled::Done(held) => *held,
                other => panic!("{other:?}"),
            }
        }

        /// The owner contests the round's item `number` with `fact`.
        fn contest(&self, number: u32, fact: &str) -> Result<(), String> {
            let ground = Ground {
                lines: &|name| Ok(usize::from(name == "src/a.rs") * 3),
                spec: vec!["It must keep every write."],
                files: &[],
            };
            let item = Contested {
                item: ItemId::new(&format!("R1-B{number:03}")).expect("item"),
                fact: fact.to_owned(),
            };
            let of = (&self.keeper(), &*self.dir(), &self.inventory.place);
            contest(of, &ground, vec![item])
        }

        fn again(&self) -> Result<Held, String> {
            again(&self.keeper(), &self.dir(), &self.inventory.place)
        }

        fn calls(&self) -> Vec<String> {
            let mut calls = std::mem::take(&mut *self.calls.lock().expect("calls"));
            calls.sort();
            calls
        }
    }

    fn outcome(held: &Held) -> &Outcome {
        &held.settlement.items[0].outcome
    }

    fn is_repaired(held: &Held) -> bool {
        matches!(outcome(held), Outcome::Repair { .. })
    }

    /// Acceptance 1 and 2 at both levels: both voices answer at the same time, each in a
    /// new conversation and without the other's word, and the same command again calls
    /// nobody.
    #[test]
    fn two_separate_verdicts_that_agree_settle_a_round() {
        for (unit, voices) in [
            (child(), [ASTRA, PEER]),
            (Unit::Epic { cycle: 1 }, ["epic-generic", "epic-peer"]),
        ] {
            let round = Round::new(unit, 2);
            let (begun, more) = (Mutex::new(0), Condvar::new());
            let held = round.done(&|_, brief| {
                assert!(!brief.contains("loses it") && !brief.contains("**You:**"));
                *begun.lock().expect("begun") += 1;
                more.notify_all();
                let limit = Duration::from_secs(30);
                let both =
                    more.wait_timeout_while(begun.lock().expect("begun"), limit, |it| *it < 2);
                assert!(both.is_ok_and(|(both, _)| *both >= 2), "not at once");
                says(&format!("B001 | {REPAIR}\nB002 | {LEAVE}"))
            });
            let names = voices.map(|it| format!("{it} Position verdict-1-1 new"));
            assert_eq!(round.calls(), names);
            assert_eq!(held.settlement.items.len(), 1);
            assert!(is_repaired(&held));
            assert_eq!(
                held.line(),
                format!(
                    "settled 2 claims (2 defects): 2 same verdicts, 0 discussed, 0 left open, 2 calls ({} 1, {} 1)",
                    voices[0], voices[1]
                )
            );
            assert_eq!(round.done(&nobody), held);
            assert_eq!(round.again(), Ok(held));
        }
    }

    /// Acceptance 5: both go on in their conversations, and a change of side without a
    /// fact is refused and asked again. What is on record is asked for once.
    #[test]
    fn a_difference_is_discussed_in_the_same_conversations() {
        let round = Round::child(1);
        let words = [
            [REPAIR, LEAVE],
            [STAYS, STAYS_LEFT],
            [GIVES_WAY, STAYS_LEFT],
        ];
        let stopped = round.settle(&|call, brief| match call.duty {
            Duty::Discuss if is_first(call) => ends(Ran::Stopped),
            _ => course(&words)(call, brief),
        });
        assert_eq!(stopped, Ok(Settled::Stopped));
        assert_eq!(round.calls().len(), 4);
        let held = round.done(&|call, brief| {
            if brief.contains("the fact that changed your side") && brief.contains("not be taken") {
                return all("## B001", GIVES_WAY);
            }
            if call.part == 2 && is_first(call) {
                return all(brief, NO_FACT);
            }
            course(&words)(call, brief)
        });
        let own = format!("{ASTRA} Discuss verdict-1-1 s1");
        let peers = format!("{PEER} Discuss verdict-1-1 s1");
        // The first exchange lacked one answer. In the second one Astra is asked twice.
        assert_eq!(round.calls(), [own.clone(), own.clone(), own, peers]);
        assert_eq!(held.settlement.items, [], "both leave it");
        let line = held.line();
        for told in [
            "1 discussed, gave way: child-generic 1, 0 left open",
            "7 calls",
        ] {
            assert!(line.contains(told), "{line}");
        }
        assert_eq!(round.again(), Ok(held));
    }

    /// Acceptance 6: what stays apart is repaired only when a voice maintains a severe
    /// effect, and both last answers are on record either way.
    #[test]
    fn what_stays_apart_is_repaired_only_when_it_is_severe() {
        for (words, repaired) in [
            (
                [[REPAIR, LEAVE], [STAYS, STAYS_LEFT], [STAYS, STAYS_LEFT]],
                false,
            ),
            (
                [
                    [SEVERE, LEAVE],
                    [STAYS_SEVERE, STAYS_LEFT],
                    [STAYS_SEVERE, STAYS_LEFT],
                ],
                true,
            ),
        ] {
            let round = Round::child(1);
            let held = round.done(&course(&words));
            assert_eq!(round.calls().len(), 6);
            assert_eq!(is_repaired(&held), repaired);
            let last = held.settlement.items[0].split().expect("apart");
            assert_eq!(last.map(|it| it.by.as_str()), [ASTRA, PEER]);
            assert!(held.line().contains("1 left open"), "{}", held.line());
            assert_eq!(round.again(), Ok(held));
        }
    }

    #[test]
    fn an_empty_inventory_calls_nobody() {
        let round = Round::child(0);
        let held = round.done(&nobody);
        assert_eq!(held.settlement.items, []);
        assert_eq!(round.again(), Ok(held));

        // No claim can go or come once the round is begun.
        for (from, to) in [(0, 1), (1, 0)] {
            let mut round = Round::child(from);
            round.settle(&|_, _| ends(Ran::Stopped)).expect("begun");
            round.inventory = Round::child(to).inventory;
            let why = round.settle(&nobody).expect_err("other claims");
            assert!(why.contains("other claims"), "{why}");
        }
    }

    /// A saved result counts only when the voices' answers give it.
    #[test]
    fn an_altered_result_is_refused_without_a_call() {
        let round = Round::child(1);
        let words = [
            [SEVERE, LEAVE],
            [STAYS_SEVERE, STAYS_LEFT],
            [STAYS_SEVERE, STAYS_LEFT],
        ];
        let held = round.done(&course(&words));
        round.calls();
        let altered = |name: &str, text: String| {
            let path = round.dir().join(name);
            let good = fs::read_to_string(&path).expect("the result");
            assert_ne!(good, text);
            fs::write(&path, text).expect("altered");
            let why = round.settle(&nobody).expect_err("another result");
            assert!(
                why.contains("the reviewers' answers") || why.contains("claims"),
                "{why}"
            );
            assert!(round.again().is_err());
            fs::write(&path, good).expect("restored");
            assert_eq!(round.done(&nobody), held);
        };
        let mut other = held.settlement.clone();
        other.items[0].outcome = Outcome::Left;
        altered(SETTLEMENT, write(&other).expect("written"));
        let mut other = held.settlement.clone();
        other.items[0].said[0].verdict.why.push_str(", they say");
        altered(SETTLEMENT, write(&other).expect("written"));
        let mut other = held.settlement.clone();
        other.verdicts.pop();
        altered(SETTLEMENT, write(&other).expect("written"));
        let mut claims = held.claims.clone();
        claims.claims[0].title = "another".to_owned();
        altered(SORTED, write(&claims).expect("written"));

        // What follows from the answers is made again, and nobody is asked for it.
        for name in ["claims.json", SETTLEMENT] {
            fs::remove_file(round.dir().join(name)).expect("gone");
        }
        assert_eq!(round.done(&nobody), held);
    }

    /// A begun round takes no other claims and no other material.
    #[test]
    fn a_begun_round_is_about_what_it_began_with() {
        let mut round = Round::child(1);
        let stopped = round.settle(&|call, brief| {
            if is_first(call) {
                all(brief, REPAIR)
            } else {
                ends(Ran::Stopped)
            }
        });
        assert_eq!(stopped, Ok(Settled::Stopped));
        round.calls();
        round.material[0].1.push_str(" And more.");
        let why = round.settle(&nobody).expect_err("another issue text");
        assert!(why.contains("another brief or material"), "{why}");
        "It must keep every write.".clone_into(&mut round.material[0].1);
        "another failure".clone_into(&mut round.inventory.claims[0].title);
        let why = round.settle(&nobody).expect_err("another claim");
        assert!(why.contains("other claims"), "{why}");
        "it is lost".clone_into(&mut round.inventory.claims[0].title);
        round.done(&|_, brief| all(brief, REPAIR));
        assert_eq!(round.calls(), [format!("{PEER} Position verdict-1-1 new")]);
    }

    /// Each batch is let begin when it is due: a verdict, an exchange, and a stand-in by
    /// itself.
    #[test]
    fn each_batch_is_let_begin_when_it_is_due() {
        let mut round = Round::child(1);
        let words = [[REPAIR, LEAVE], [GIVES_WAY, STAYS_LEFT]];
        let refused = Ok(Settled::Refused("the tripwire".to_owned()));
        round.refused = Some(Duty::Position);
        assert_eq!(round.settle(&nobody), refused);
        round.refused = Some(Duty::Discuss);
        assert_eq!(round.settle(&course(&words)), refused);
        assert_eq!(round.calls().len(), 2);
        round.refused = None;
        let held = round.done(&course(&words));
        assert_eq!(round.calls().len(), 2);
        // What is only read again asks for nothing.
        round.refused = Some(Duty::Position);
        assert_eq!(round.done(&nobody), held);

        let mut round = Round::child(1);
        round.alone = true;
        let fails_first = |call: &CallId, brief: &str| {
            if call.reviewer.as_str() == PEER {
                fails()
            } else {
                all(brief, REPAIR)
            }
        };
        let halted = Ok(Settled::NotLaunched("the tripwire".to_owned()));
        assert_eq!(round.settle(&fails_first), halted);
        assert_eq!(round.calls().len(), 3);
        round.alone = false;
        round.done(&fails_first);
        let stand_in = "child-peer-substitute Position verdict-1-1 new";
        assert_eq!(round.calls(), [stand_in]);
    }

    /// A second command finds the round taken, and changes nothing.
    #[test]
    fn one_command_at_a_time_settles_a_round() {
        let round = Round::child(1);
        round.done(&|_, brief| {
            let why = round.settle(&nobody).expect_err("the round is taken");
            assert!(why.contains("another review is running"), "{why}");
            all(brief, REPAIR)
        });
    }

    /// Acceptance 8: each voice is called once more, then its stand-in, which keeps its
    /// place to the end. With nobody left the other one goes on alone, and what it wants
    /// repaired is, with the reason on record.
    #[test]
    fn a_voice_that_fails_is_replaced_and_then_done_without() {
        for (failing, other, stand_in) in [
            (ASTRA, PEER, "child-generic-alternate"),
            (PEER, ASTRA, "child-peer-substitute"),
        ] {
            let round = Round::child(1);
            let words = [[REPAIR, LEAVE], [STAYS, STAYS_LEFT], [STAYS, STAYS_LEFT]];
            let held = round.done(&|call, brief| {
                if call.reviewer.as_str() == failing {
                    fails()
                } else {
                    course(&words)(call, brief)
                }
            });
            let calls = round.calls();
            let of = |who: &str| {
                let own = format!("{who} Position");
                calls.iter().filter(|it| it.starts_with(&own)).count()
            };
            assert_eq!([of(failing), of(stand_in), of(other)], [2, 1, 1]);
            let last = held.settlement.items[0].split().expect("apart");
            assert!(last.iter().any(|it| it.by.as_str() == stand_in));

            let round = Round::child(2);
            let is_out = |call: &CallId| {
                let role = call.stands_for.as_ref().unwrap_or(&call.reviewer);
                role.as_str() == failing
            };
            let held = round.done(&|call, _| {
                if is_out(call) {
                    fails()
                } else {
                    says(&format!("B001 | {REPAIR}\nB002 | {LEAVE}"))
                }
            });
            // An answer, two attempts of the one and one or two of its stand-in.
            assert!(round.calls().len() >= 4);
            assert_eq!(held.settlement.items.len(), 1, "what it leaves is left");
            assert!(is_repaired(&held));
            let why = held.settlement.items[0].apart.as_deref().expect("a reason");
            assert!(why.contains("alone"), "{why}");
            assert!(held.line().contains("2 answered by one voice alone"));
            assert_eq!(round.again(), Ok(held));
            assert_eq!(round.calls().len(), 0);
        }
    }

    /// Without any voice nothing is settled, and neither where a login lacks.
    #[test]
    fn a_round_without_a_voice_is_not_settled() {
        let round = Round::child(1);
        let Ok(Settled::Nobody(missed)) = round.settle(&|_, _| says("I found nothing.")) else {
            panic!("nobody answered");
        };
        let who: Vec<&str> = missed.iter().map(|it| it.call.reviewer.as_str()).collect();
        let all_five = [
            ASTRA,
            "child-generic-alternate",
            "child-generic-substitute",
            PEER,
            "child-peer-substitute",
        ];
        assert_eq!(who, all_five);
        assert!(round.again().is_err());

        let mut round = Round::child(1);
        round.out = vec![(PEER, Out::SignedOut)];
        let signed_out = Ok(Settled::SignedOut(party(PEER)));
        assert_eq!(round.settle(&|_, brief| all(brief, REPAIR)), signed_out);
        round.out = Vec::new();
        round.done(&|_, brief| all(brief, REPAIR));
        assert_eq!(round.calls().len(), 2, "nobody is asked twice");

        let gone = || Out::Unavailable("not installed".to_owned());
        let mut round = Round::child(1);
        round.out = vec![(ASTRA, gone())];
        round.done(&|_, brief| all(brief, REPAIR));
        let first = "child-generic-alternate Position verdict-1-1 new";
        assert_eq!(round.calls()[0], first);
    }

    /// Both generic stand-ins are out and the peer goes on alone: the record still says why
    /// the alternate was passed over.
    #[test]
    fn why_the_alternate_was_passed_over_outlasts_a_lone_voice() {
        let mut round = Round::child(1);
        round.out = vec![("child-generic-alternate", Out::SignedOut)];
        round.done(&|call, brief| {
            if call.reviewer.as_str() == PEER {
                all(brief, REPAIR)
            } else {
                fails()
            }
        });
        let keeper = round.keeper();
        let kept: String = (keeper.conversations().expect("listed").iter())
            .filter_map(|dir| fs::read_to_string(dir.join("conversation.json")).ok())
            .collect();
        assert!(kept.contains("passed over: it has no login"), "{kept}");
    }

    /// A launch whose end nobody knows is made again only once it is counted.
    #[test]
    fn a_lost_launch_holds_the_round_until_it_is_counted() {
        let mut round = Round::child(1);
        let killed = round.settle(&|call, brief| {
            assert!(!is_first(call), "killed");
            all(brief, REPAIR)
        });
        killed.expect_err("a call panicked");
        let Ok(Settled::Uncertain(open)) = round.settle(&nobody) else {
            panic!("nobody knows how it ended");
        };
        assert_eq!(open.len(), 1);
        round.lost = open;
        round.done(&|_, brief| all(brief, REPAIR));
        let first = format!("{ASTRA} Position verdict-1-1 new");
        assert_eq!(round.calls()[..2], [first.clone(), first]);
    }

    /// Both voices are out for two looks, and then go on. One that is back after the
    /// other went on alone is not asked any more.
    #[test]
    fn two_voices_that_are_out_are_waited_for() {
        let round = Round::child(1);
        let now = RefCell::new(0);
        let waits = Waits {
            run: "run-1",
            conversations: &|| round.keeper().conversations(),
            holds: &|_| true,
            now: &|| *now.borrow(),
            sleep: &|_| *now.borrow_mut() += 5,
            stops: &|| false,
            stirs: &|| Ok(false),
            tell: &|who, _| {
                assert_eq!(who.len(), 5);
                Ok(())
            },
        };
        let is_out = |it: &Settled| matches!(it, Settled::Nobody(_));
        let looks = RefCell::new(0);
        let ended = waits.through(is_out, || {
            *looks.borrow_mut() += 1;
            let is_back = *looks.borrow() == 3;
            round.settle(&|_, brief| {
                if is_back { all(brief, REPAIR) } else { fails() }
            })
        });
        let (ended, waiting) = ended.expect("an end");
        assert!(matches!(ended, Settled::Done(_)) && !waiting);

        let alone = Round::child(1);
        let words = [[REPAIR, LEAVE], [STAYS, STAYS_LEFT], [STAYS, STAYS_LEFT]];
        let first = alone.settle(&|call, brief| {
            let role = call.stands_for.as_ref().unwrap_or(&call.reviewer);
            if role.as_str() == PEER {
                fails()
            } else {
                // The other one is known to be out only once it was asked.
                std::thread::sleep(Duration::from_millis(20));
                all(brief, REPAIR)
            }
        });
        let Ok(Settled::Done(held)) = first else {
            panic!("{first:?}");
        };
        alone.calls();
        let waits = Waits {
            run: "run-2",
            conversations: &|| alone.keeper().conversations(),
            ..waits
        };
        let again = waits.through(is_out, || alone.settle(&course(&words)));
        assert_eq!(again, Ok((Settled::Done(held), false)));
        assert_eq!(alone.calls().len(), 0);
    }

    /// Acceptance 7: the owner contests an item once, with a fact that the discussion
    /// didn't have, and both voices answer it once more.
    #[test]
    fn an_owner_contests_an_item_once_and_with_a_fact() {
        const FACT: &str = "src/a.rs:3 refuses an empty file before";
        let round = Round::child(3);
        assert!(round.contest(1, FACT).is_err(), "it isn't settled");
        let words = format!("B001 | {SEVERE}\nB002 | {LEAVE}\nB003 | {SEVERE}");
        let before = round.done(&|_, _| says(&words));
        round.calls();
        for (number, fact, why) in [
            (1, "I see no loss here", "names no file and line"),
            (1, "src/gone.rs:3 refuses it", "names no file and line"),
            (1, "src/a.rs:1 loses a day's work", "had this fact"),
            (2, FACT, "isn't to be repaired"),
        ] {
            let told = round.contest(number, fact).expect_err(why);
            assert!(told.contains(why), "{told}");
        }
        assert_eq!(round.done(&nobody), before, "nothing was reopened");

        round.contest(1, FACT).expect("taken");
        round.contest(1, FACT).expect("the same once more");
        let twice = round.contest(1, "src/a.rs:2 refuses it").expect_err("once");
        assert!(twice.contains("does it once"), "{twice}");
        let held = round.done(&|_, brief| {
            assert!(brief.contains(FACT), "{brief}");
            assert!(!brief.contains("## B002"), "the other item stays");
            all("## B001", GIVES_WAY)
        });
        let both = [ASTRA, PEER].map(|it| format!("{it} Discuss verdict-1-1 s1"));
        assert_eq!(round.calls(), both);
        assert_eq!(outcome(&held), &Outcome::Left);
        assert_eq!(held.settlement.items[0].said.len(), 4);
        // The log has the contest, its calls and who gave way in it.
        let line = held.line();
        assert!(
            line.contains("gave way: ") && line.contains(", 1 contested"),
            "{line}"
        );
        assert_eq!(held.settlement.calls.len(), 2);
        assert_ne!(line, before.line());
        assert_eq!(round.done(&nobody), held);
        let late = round
            .contest(1, "src/a.rs:2 refuses it")
            .expect_err("settled");
        assert!(late.contains("does it once"), "{late}");

        // Another item may be contested after that, and gets an exchange of its own.
        round.contest(3, FACT).expect("another item");
        assert!(round.contest(2, FACT).is_err(), "nobody repairs that one");
        let more = round.done(&|_, brief| {
            assert!(!brief.contains("## B001"), "{brief}");
            all(
                "## B003",
                "repair | moderate | stays | src/a.rs:3 comes too late",
            )
        });
        assert_eq!(round.calls().len(), 2);
        assert_eq!(more.settlement.calls.len(), 4);
        assert_eq!(more.settlement.items[0], held.settlement.items[0]);
        assert_eq!(more.settlement.items[1].said.len(), 4);
        assert!(more.line().contains(", 2 contested"), "{}", more.line());
        assert_eq!(round.done(&nobody), more);
        let held = more;

        // The settlement that the contest gave is the answers' too.
        let path = round.dir().join("settlement-2.json");
        let mut other: Settlement = held.settlement;
        other.items[0].outcome = before.settlement.items[0].outcome.clone();
        fs::write(path, write(&other).expect("written")).expect("altered");
        assert!(round.again().is_err());
        assert!(round.settle(&nobody).is_err());
    }

    /// Another machine has what was posted alone, and goes on with the exchange.
    #[test]
    fn a_round_goes_on_from_the_comments() {
        let round = Round::child(1);
        let words = [[REPAIR, LEAVE], [GIVES_WAY, STAYS_LEFT]];
        let stopped = round.settle(&|call, brief| match call.duty {
            Duty::Discuss => ends(Ran::Stopped),
            _ => course(&words)(call, brief),
        });
        assert_eq!(stopped, Ok(Settled::Stopped));
        let forge = FakeRunForge::new(ForgeKind::GitHub);
        forge.add_project("acme/widgets");
        forge.add_issue(TARGET, "The change", "");
        let runtime = LarchRuntime::current_thread().expect("runtime");
        let steps = round.folder.path().join("step");
        let keeper = round.keeper();
        // A review without its inputs isn't taken for one.
        fs::write(round.dir().join("inputs.json"), "{}\n").expect("inputs");
        let posted = keeper.post_all(&forge, TARGET, &steps, Shown::ToReaders, &|_| Ok(()));
        runtime.block_on(posted).expect("posted");
        let there = Round::child(1);
        let keeper = there.keeper();
        let step = there.folder.path().join("step");
        let brought = runtime.block_on(keeper.bring_back(&forge, TARGET, &step, None));
        assert_eq!(brought, Ok(Ok(true)));
        // The claims aren't posted: they follow from the searches, and have to be the same.
        let other = Round::child(2);
        let of_others = Round {
            folder: there.folder,
            ..other
        };
        let why = of_others.settle(&course(&words)).expect_err("other claims");
        assert!(why.contains("hold other claims"), "{why}");
        let there = Round {
            folder: of_others.folder,
            ..Round::child(1)
        };
        let held = there.done(&course(&words));
        let calls = there.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls.iter().all(|it| it.contains(" Discuss ")), "{calls:?}");
        assert_eq!(held.settlement.items, []);
        assert_eq!(there.again(), Ok(held));
    }

    /// Acceptance 9: both voices get the same parts of at most 20 claims.
    #[test]
    fn many_claims_are_settled_in_parts() {
        let round = Round::child(21);
        let held = round.done(&|call, brief| {
            let expected = if call.assignment.as_str() == "verdict-1-1" {
                20
            } else {
                1
            };
            assert_eq!(ids(brief).len(), expected);
            all(brief, REPAIR)
        });
        assert_eq!(held.settlement.items.len(), 21);
        let calls = [ASTRA, PEER]
            .map(|it| [1, 2].map(|part| format!("{it} Position verdict-1-{part} new")));
        assert_eq!(round.calls(), calls.concat());
    }

    /// The files of both revisions are looked in, by any end of their path.
    #[test]
    fn a_false_is_looked_up_in_both_revisions() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "-q", "-b", "main"]);
        fs::create_dir_all(dir.join("src")).expect("directory");
        let commit = |name: &str, text: &str| {
            fs::write(dir.join(name), text).expect("written");
            git(dir, &["add", "-A"]);
            git(dir, &["commit", "-q", "-m", name]);
            Commit::new(&git(dir, &["rev-parse", "HEAD"])).expect("commit")
        };
        let base = commit("src/a.rs", "1\n2\n3\n");
        let head = commit("src/a.rs", "1\n2");
        let revision = Revision {
            of: "acme/widgets#12".to_owned(),
            base,
            head,
        };
        let trees = Trees::new(&[(dir, &revision)]).expect("trees");
        let whole = format!("{}/src/a.rs", dir.display());
        for (name, lines) in [
            ("src/a.rs", 3),
            ("a.rs", 3),
            (whole.as_str(), 3),
            (".rs", 0),
            ("rc/a.rs", 0),
            ("lib/src/a.rs", 0),
            ("b.rs", 0),
        ] {
            assert_eq!(trees.lines(name), Ok(lines), "{name}");
        }
        let gone = Revision {
            head: Commit::new(&"c".repeat(40)).expect("commit"),
            ..revision
        };
        assert!(Trees::new(&[(dir, &gone)]).is_err());
    }
}
