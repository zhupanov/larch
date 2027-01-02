//! Each reviewer's own conversation and evidence (#9550).
#[cfg(test)]
pub mod review_engine_keeping_tests {
    use super::super::{
        driving::{Brought, CONVERSATION, Ended, Ledger, Work},
        keeping::{CUT, Keeper, REVIEWS, Shown, restored},
    };
    use crate::implement_epic_commands::{
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        watching::calls_of,
    };
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        VendorProgram,
        implement_epic::{
            cost::{
                Amount, Pricing,
                prices::{Billing, PriceTable},
            },
            forge::{FailureKind, ForgeKind, RunForge as _},
            panel_answer::no_key_mark,
            table::{epic_digest, run_slug},
        },
        redact,
        review_engine::{
            call::{CallId, Duty},
            conversation::{ATTEMPTS, Began, Launch, Launched, Ran, Reply, RunsOn, Spent},
            evidence::{AnswerFile, Finding, Findings, Texts},
            material::earlier_file,
            panel::Setup,
            posted::{Answer as _, answer_comments, bundle_comments, public},
            record::write,
            subject::{Assignment, Commit, Digest, Party, Place, Revision, Unit},
        },
        reviewer_panel::PanelUsage,
    };
    use larch_test_support::FakeRunForge;
    use std::{
        ffi::OsStr,
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::Path,
        sync::{
            Barrier, LazyLock, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    const SUBJECT: &str = "a/app#1";
    const TARGET: &str = "a/app#7";
    const CYCLE: Unit = Unit::Epic { cycle: 1 };
    const SPECIALISTS: [&str; 5] = [
        "epic-requirements",
        "epic-data",
        "epic-state",
        "epic-security",
        "epic-tests",
    ];

    const AT: &str = "2026-01-01T00:00:00Z";

    /// The panel's prices, and those of the models of these tests.
    static PRICES: LazyLock<PriceTable> = LazyLock::new(|| {
        let shipped = include_str!("../../../../skills/implement-epic/panel-prices.tsv");
        let more = ["m", "n", "another", "astra", "opus"]
            .map(|model| format!("{model}\tmetered\t1\t1\t1\t1\t1\t-\t-\n"));
        PriceTable::parse(&format!("{shipped}{}", more.concat())).expect("prices")
    });

    /// What the calls of these tests go by.
    pub fn ledger() -> Ledger<'static> {
        ledger_of("run-1")
    }

    pub fn ledger_of(run: &str) -> Ledger<'_> {
        Ledger {
            session: "s-1",
            run,
            prices: &PRICES,
            now: &|| AT.to_owned(),
            admit: &|_, _| Ok(()),
            leave: &|_| (),
            retries: &|_, _| Ok(()),
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn call(reviewer: &str, assignment: &str, round: u8) -> CallId {
        CallId {
            place: Place {
                subject: SUBJECT.to_owned(),
                unit: CYCLE,
                round,
            },
            reviewer: party(reviewer),
            stands_for: None,
            assignment: Assignment::new(assignment).expect("assignment"),
            duty: Duty::Search,
            part: 1,
            attempt: 1,
        }
    }

    fn revisions() -> Vec<Revision> {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        vec![Revision {
            of: "a/app".to_owned(),
            base: commit("a"),
            head: commit("b"),
        }]
    }

    fn runs_on(account: &str) -> RunsOn {
        RunsOn {
            setup: Setup {
                cli: VendorProgram::Claude,
                model: "m".to_owned(),
                effort: None,
            },
            account: account.to_owned(),
            billing: Billing::Metered,
        }
    }

    const fn keeper(root: &Path) -> Keeper<'_> {
        Keeper {
            root,
            subject: SUBJECT,
            unit: &CYCLE,
        }
    }

    fn brought(ran: Ran, answer: &str, session: &str) -> Brought {
        Brought {
            ran,
            answer: answer.to_owned(),
            session: Some(session.to_owned()),
            spent: Spent {
                usage: PanelUsage {
                    input: 10,
                    ..PanelUsage::default()
                },
                whole: true,
                ..Spent::default()
            },
        }
    }

    /// Another machine's `answer`, in its comment.
    fn comments(forge: &FakeRunForge, runtime: &LarchRuntime, answer: &Findings) {
        for body in answer_comments(answer).expect("comments") {
            (runtime.block_on(forge.post_comment(TARGET, &body))).expect("posted");
        }
    }

    /// Post what `root` has of the review.
    fn post(forge: &FakeRunForge, runtime: &LarchRuntime, root: &Path) -> Result<(), String> {
        let (keeper, step) = (keeper(root), root.join("step"));
        let keep = |_: &str| Ok(());
        runtime.block_on(keeper.post_all(forge, TARGET, &step, Shown::ToReaders, &keep))
    }

    /// Post of what `root` has the conversations alone, as a call that is cut off may.
    fn conversations(forge: &FakeRunForge, runtime: &LarchRuntime, root: &Path) {
        let mut files = keeper(root).files(&root.join("step")).expect("files");
        files.retain(|it| it.name.starts_with("conversation-"));
        for body in bundle_comments(&CYCLE, &files).expect("comments") {
            (runtime.block_on(forge.post_comment(TARGET, &body))).expect("posted");
        }
    }

    /// A record counts by a name as larch writes it, and any other is told.
    #[test]
    fn a_record_has_a_name_as_larch_writes_it() {
        on_both(|forge, runtime| {
            let text = "a note\n";
            let digest = Digest::of(text).as_str()[..16].to_owned();
            let own = format!("review-note-1-{digest}.md");
            let others = ["/note", "\\note", "..note", "\u{7}note", "Note"]
                .map(|it| format!("review-{it}-{digest}.md"));
            for name in others.iter().chain([&own]) {
                let body = format!(
                    "<!-- implement-epic:@cycle-1:{name} -->\nA note\n\n```text\n{text}```\n"
                );
                (runtime.block_on(forge.post_comment(TARGET, &body))).expect("posted");
            }
            let there = tempfile::tempdir().expect("directory");
            let lines = runtime.block_on(keeper(there.path()).fetch(forge, TARGET));
            let lines = lines.expect("fetched");
            let records = fs::read_dir(there.path().join("@cycle-1/records")).expect("records");
            let only: Vec<_> = records
                .map(|it| it.expect("entry").file_name().into_string().expect("name"))
                .collect();
            assert_eq!(only, [own], "{lines:?}");
            for name in &others {
                let told = format!("skipped {name} comment ");
                let told = lines.iter().filter(|it| it.starts_with(&told));
                assert_eq!(told.count(), 1, "{name:?}: {lines:?}");
            }
        });
    }

    type Launcher<'a> = &'a mut dyn FnMut(&Launch, &Path) -> Result<Brought, String>;

    fn fits(answer: &Findings) -> Result<(), String> {
        if answer.revisions == revisions() {
            Ok(())
        } else {
            Err("it was given about other revisions".to_owned())
        }
    }

    /// Ask `call` on `account`; its answer is one finding of the text given.
    fn ask(
        root: &Path,
        call: &CallId,
        account: &str,
        lost: Option<&Launched>,
        launch: Launcher<'_>,
    ) -> Result<Ended<Findings>, String> {
        ask_by(ledger(), (root, call, account), lost, launch)
    }

    fn ask_by(
        ledger: Ledger<'_>,
        (root, call, account): (&Path, &CallId, &str),
        lost: Option<&Launched>,
        launch: Launcher<'_>,
    ) -> Result<Ended<Findings>, String> {
        let role = call.stands_for.as_ref().unwrap_or(&call.reviewer);
        let dir = keeper(root).conversation(role, &call.assignment);
        fs::create_dir_all(&dir).expect("directory");
        let runs_on = runs_on(account);
        let work = Work {
            dir: &dir,
            call,
            runs_on: Ok(&runs_on),
            bound: "the revisions",
            files: &|_, _| vec![("brief.md".to_owned(), call.to_string())],
            read: &|reply: &Reply| {
                no_key_mark(&reply.answer)?;
                public(&Findings {
                    examined: Vec::new(),
                    call: reply.of.call.clone(),
                    setup: runs_on.setup.clone(),
                    brief: "1".to_owned(),
                    revisions: revisions(),
                    read: Vec::new(),
                    findings: vec![Finding {
                        number: 1,
                        title: "A defect".to_owned(),
                        at: "src/a.rs:1".to_owned(),
                        older: None,
                        text: reply.answer.clone(),
                    }],
                })
            },
            lost,
            ledger,
            // Those of an account that was replaced are named `old-`.
            holds: &|id| Ok(!id.starts_with("old-")),
            most: ATTEMPTS,
            restored: &|of| restored(&dir, &of.call),
        };
        keeper(root).answer(&work, &fits, &mut |_, chosen, stage| launch(chosen, stage))
    }

    /// Whatever ends a call that was let in, it leaves once.
    #[test]
    fn a_call_that_panics_leaves_too() {
        let there = tempfile::tempdir().expect("root");
        let left = AtomicUsize::new(0);
        let counted = |_: &CallId| {
            left.fetch_add(1, Ordering::SeqCst);
        };
        let call = call("correctness", "whole", 1);
        let asked = catch_unwind(AssertUnwindSafe(|| {
            let ledger = Ledger {
                leave: &counted,
                ..ledger()
            };
            ask_by(ledger, (there.path(), &call, "one"), None, &mut nobody)
        }));
        assert!(asked.is_err());
        assert_eq!(left.load(Ordering::SeqCst), 1);
    }

    fn answered(ended: Result<Ended<Findings>, String>) -> Findings {
        match ended.expect("asked") {
            Ended::Answered(findings) => findings,
            other => panic!("{other:?}"),
        }
    }

    fn nobody(_: &Launch, _: &Path) -> Result<Brought, String> {
        panic!("somebody was called")
    }

    fn on_both(act: impl Fn(&FakeRunForge, &LarchRuntime)) {
        let runtime = LarchRuntime::current_thread().expect("runtime");
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let forge = FakeRunForge::new(kind);
            forge.add_project("a/app");
            forge.add_issue(TARGET, "The review", "");
            act(&forge, &runtime);
        }
    }

    type Run<'a> = &'a (dyn Fn(&str, &Launch, &Path) -> Brought + Sync);

    /// All five specialists asked at the same time.
    fn all(root: &Path, round: u8, run: Run<'_>) -> [Result<Ended<Findings>, String>; 5] {
        all_by(ledger(), root, round, run)
    }

    fn all_by(
        ledger: Ledger<'_>,
        root: &Path,
        round: u8,
        run: Run<'_>,
    ) -> [Result<Ended<Findings>, String>; 5] {
        thread::scope(|scope| {
            let calls = SPECIALISTS.map(|id| {
                scope.spawn(move || {
                    let call = call(id, "whole", round);
                    ask_by(ledger, (root, &call, "one"), None, &mut |launch, stage| {
                        let brief = fs::read_to_string(stage.join("brief.md"));
                        assert!(brief.expect("brief").contains(id));
                        Ok(run(id, launch, stage))
                    })
                })
            });
            calls.map(|call| call.join().expect("no panic"))
        })
    }

    /// Five reviewers of one program run at once, are all stopped in it, and go
    /// on each in its own session.
    #[test]
    fn reviewers_of_one_program_keep_apart() {
        let temporary = tempfile::tempdir().expect("directory");
        let root = temporary.path();
        let together = Barrier::new(SPECIALISTS.len());
        let sessions = Mutex::new(Vec::new());
        let first = all(root, 1, &|id, launch, _| {
            together.wait();
            assert_eq!((&launch.resume, launch.began), (&None, Began::First));
            brought(Ran::Answered, id, &format!("session-of-{id}"))
        });
        for (id, ended) in SPECIALISTS.iter().zip(first) {
            assert_eq!(answered(ended).findings[0].text, *id);
        }
        let stopped = all(root, 2, &|id, _, _| {
            together.wait();
            brought(Ran::Stopped, "", &format!("session-of-{id}"))
        });
        assert!(stopped.iter().all(|it| *it == Ok(Ended::Stopped)));
        let second = all(root, 2, &|id, launch, _| {
            together.wait();
            let resumed = launch.resume.clone().expect("its session");
            assert_eq!(resumed, format!("session-of-{id}"));
            sessions.lock().expect("sessions").push(resumed.clone());
            brought(Ran::Answered, &format!("{id} again"), &resumed)
        });
        assert_eq!(sessions.lock().expect("sessions").len(), SPECIALISTS.len());
        for (id, ended) in SPECIALISTS.iter().zip(second) {
            // The stop spent no attempt.
            assert_eq!(answered(ended).call.attempt, 1);
            for round in [1, 2] {
                let file = root.join(format!("@cycle-1/findings-{round}-{id}.md"));
                assert!(file.is_file(), "{}", file.display());
            }
        }
    }

    /// #9551: calls that ran at once are each a row, also those that a second run
    /// directory of the session made anew. One that it took over is the same.
    #[test]
    fn each_launch_of_a_session_is_priced_once() {
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        let place = tempfile::tempdir().expect("directory");
        let [one, two, three] = ["run-1", "run-1-2", "run-1-3"].map(|name| {
            let dir = place.path().join(name);
            fs::create_dir_all(&dir).expect("directory");
            let run = crate::implement_epic_commands::Run { dir };
            run.write("protocol", "3\n").expect("protocol");
            run.write("session", "1 s-1\n").expect("session");
            run
        });
        let together = Barrier::new(SPECIALISTS.len());
        for run in [&one, &two] {
            let name = run.dir.file_name().and_then(OsStr::to_str).expect("name");
            let ended = all_by(ledger_of(name), &run.dir.join(REVIEWS), 1, &|id, _, _| {
                together.wait();
                brought(Ran::Answered, id, &format!("session-of-{id}"))
            });
            assert!(ended.iter().all(Result::is_ok), "{ended:?}");
        }
        for id in SPECIALISTS {
            let at = |run: &crate::implement_epic_commands::Run| {
                (keeper(&run.dir.join(REVIEWS)))
                    .conversation(&party(id), &Assignment::new("whole").expect("assignment"))
            };
            fs::create_dir_all(at(&three)).expect("directory");
            let kept = |run| at(run).join(CONVERSATION);
            fs::copy(kept(&one), kept(&three)).expect("taken over");
        }
        let pricing = Pricing::Table(PRICES.clone());
        for (runs, launches) in [
            (vec![&one], 5),
            (vec![&one, &two], 10),
            (vec![&three, &two, &one], 10),
        ] {
            let found = calls_of(runs, &pricing).expect("priced");
            assert_eq!(found.gaps, Vec::<String>::new());
            assert_eq!(found.rows.len(), launches);
            // Ten tokens each, at a dollar a million.
            let total: Amount = found.rows.iter().map(|row| row.cost).sum();
            let picodollars = u128::try_from(launches).expect("few") * 10 * 1_000_000;
            assert_eq!(total, Amount::Known(picodollars));
        }
    }

    /// The evidence comes back into a clean directory: each answer and each
    /// conversation, and nobody is asked again for what is there.
    #[test]
    fn a_review_comes_back_from_its_comments() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let mut kept = Vec::new();
            for (id, area) in [
                ("epic-data", "one"),
                ("epic-data", "two"),
                ("epic-state", "one"),
            ] {
                let call = call(id, area, 1);
                let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                    let text = format!("```\n/merge {id} {area}");
                    Ok(brought(Ran::Answered, &text, &format!("{id}-{area}")))
                }));
                forge.script_refusal("post_comment", FailureKind::Rejected, "no");
                post(forge, runtime, here.path()).expect_err("refused");
                let posted = post(forge, runtime, here.path());
                assert_eq!(posted, Ok(()));
                // Neither is there twice.
                let count = || forge.state().issues[TARGET].comments.len();
                let comments = count();
                let posted = post(forge, runtime, here.path());
                assert_eq!(posted, Ok(()));
                assert_eq!(count(), comments);
                kept.push(answer);
            }
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            let lines = runtime.block_on(theirs.fetch(forge, TARGET));
            let mut lines = lines.expect("fetched");
            assert!(lines.pop().expect("a last line").contains("replies"));
            assert_eq!(lines.len(), 6, "{lines:?}");
            assert!(lines.iter().all(|line| line.starts_with("fetched ")));
            let lines = runtime.block_on(theirs.fetch(forge, TARGET));
            let mut lines = lines.expect("fetched");
            lines.pop();
            assert!(lines.iter().all(|line| line.starts_with("kept ")));

            let back: Vec<Findings> = (kept.iter())
                .map(|answer| answered(ask(there.path(), &answer.call, "one", None, &mut nobody)))
                .collect();
            assert_eq!(back, kept);
            let texts = Texts::of(&back, []).expect("texts");
            for answer in &kept {
                let name = answer.reference(1).expect("reference");
                let source = texts.resolve(&name).expect("there");
                assert_eq!(source.text, answer.findings[0].text);
            }

            // Round 2 goes on in each one's own session, on its account alone.
            // A new session is given the earlier answer, whose reply is not here.
            let next = |id: &str, area: &str, account: &str| {
                let mut chosen = None;
                let call = call(id, area, 2);
                answered(ask(
                    there.path(),
                    &call,
                    account,
                    None,
                    &mut |launch, stage| {
                        for of in &launch.unseen {
                            let earlier = fs::read_to_string(stage.join(earlier_file(of)));
                            assert!(
                                earlier
                                    .expect("given")
                                    .contains(&format!("/merge {id} {area}"))
                            );
                        }
                        chosen = Some((launch.resume.clone(), launch.unseen.len()));
                        Ok(brought(Ran::Answered, "more", "new"))
                    },
                ));
                chosen.expect("launched")
            };
            let own = Some("epic-data-two".to_owned());
            assert_eq!(next("epic-data", "two", "one"), (own, 0));
            let new = (None, 1);
            assert_eq!(next("epic-state", "one", "other"), new);
        });
    }

    /// What the comments only name comes back from what this machine kept whole, and
    /// without that nothing does.
    #[test]
    fn a_withheld_review_comes_back_on_its_own_machine_alone() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let call = call("epic-data", "one", 1);
            let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "nobody may see this", "thread"))
            }));
            let step = here.path().join("step");
            fs::create_dir_all(step.join("review-1")).expect("a round");
            let inputs = "{\"path\":\"src/one.rs\"}\n";
            fs::write(step.join("review-1/inputs.json"), inputs).expect("inputs");
            let whole = Mutex::new(None);
            let keep = |text: &str| {
                whole.lock().expect("held").replace(text.to_owned());
                Ok(())
            };
            let keeping = keeper(here.path());
            let posted = keeping.post_all(forge, TARGET, &step, Shown::NamesAlone, &keep);
            runtime.block_on(posted).expect("posted");
            let words = &answer.findings[0].text;
            let comments = forge.state().issues[TARGET].comments.clone();
            // Nor is there what was reviewed.
            let tells = |body: &str| body.contains(words) || body.contains("src/one.rs");
            assert!(comments.iter().all(|it| !tells(&it.body)));
            let whole = whole.into_inner().expect("held").expect("kept");
            assert!(whole.contains(words));

            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            let step = there.path().join("step");
            let back = |whole| runtime.block_on(theirs.bring_back(forge, TARGET, &step, whole));
            let why = back(None).expect("read").expect_err("not here");
            assert!(why.contains("only the machine that ran"), "{why}");
            assert_eq!(back(Some(&whole)), Ok(Ok(true)));
            let back = answered(ask(there.path(), &call, "one", None, &mut nobody));
            assert_eq!(back, answer);
        });
    }

    /// In another project the comments have the digest of what is reviewed, and come back
    /// with its name. So do those of an earlier larch, which have the name.
    #[test]
    fn a_review_comes_back_from_another_project() {
        on_both(|forge, runtime| {
            let target = "a/lib#7";
            forge.add_project("a/lib");
            forge.add_issue(target, "The change", "");
            let here = tempfile::tempdir().expect("directory");
            let asked = call("epic-data", "one", 1);
            // No run's name, though it begins as one does there.
            let other = format!("{}-pages", epic_digest(SUBJECT));
            let answer = answered(ask(here.path(), &asked, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, &other, "thread"))
            }));
            let (step, keep) = (here.path().join("step"), |_: &str| Ok(()));
            let keeping = keeper(here.path());
            // `start-run` begins the name of a run's directory with the epic's.
            // It is posted also where it looks like a key.
            let run = format!("{}-task-of-pages-20270102T030405Z", run_slug(SUBJECT));
            assert_ne!(redact(&run).text(), run);
            let run = format!("\"{run}\"");
            let conversation = |keeper: &Keeper<'_>| {
                keeper.conversations().expect("conversations")[0].join(CONVERSATION)
            };
            let text = fs::read_to_string(conversation(&keeping)).expect("a conversation");
            fs::write(conversation(&keeping), text.replace("\"run-1\"", &run)).expect("named");
            let posted = keeping.post_all(forge, target, &step, Shown::ToReaders, &keep);
            runtime.block_on(posted).expect("posted");
            let bodies = || {
                let comments = forge.state().issues[target].comments.clone();
                comments
                    .iter()
                    .map(|it| it.body.clone())
                    .collect::<String>()
            };
            assert!(!bodies().contains(SUBJECT), "{}", bodies());
            assert!(!bodies().contains(&run_slug(SUBJECT)), "{}", bodies());
            assert!(bodies().contains(&epic_digest(SUBJECT)));
            for is_old in [false, true] {
                if is_old {
                    forge
                        .state()
                        .issues
                        .get_mut(target)
                        .expect("issue")
                        .comments
                        .clear();
                    let files = keeping.files(&step).expect("files");
                    for body in bundle_comments(&CYCLE, &files).expect("comments") {
                        runtime
                            .block_on(forge.post_comment(target, &body))
                            .expect("posted");
                    }
                }
                assert_eq!(bodies().contains(SUBJECT), is_old);
                let there = tempfile::tempdir().expect("directory");
                let lines = runtime.block_on(keeper(there.path()).fetch(forge, target));
                assert_eq!(lines.expect("fetched").len(), 3);
                let back = answered(ask(there.path(), &asked, "one", None, &mut nobody));
                assert_eq!(back, answer);
                let text = fs::read_to_string(conversation(&keeper(there.path())));
                assert!(text.expect("a conversation").contains(&run));
            }
            let posted = keeping.post_all(forge, TARGET, &step, Shown::ToReaders, &keep);
            runtime
                .block_on(posted)
                .expect("posted in the epic's own project");
            let there = tempfile::tempdir().expect("directory");
            let lines = runtime.block_on(keeper(there.path()).fetch(forge, TARGET));
            assert_eq!(lines.expect("fetched").len(), 3);
            let text = fs::read_to_string(conversation(&keeper(there.path())));
            assert!(text.expect("a conversation").contains(&run));
        });
    }

    /// What is kept of a review after its repository was renamed counts alone: the comments
    /// have the old name. Then it goes on and is posted anew.
    #[test]
    fn a_kept_review_goes_on_after_a_move() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let asked = call("epic-data", "one", 1);
            answered(ask(here.path(), &asked, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "a page is lost", "thread"))
            }));
            let step = here.path().join("step");
            fs::create_dir_all(step.join("review-1")).expect("a round");
            // More than one comment holds.
            let inputs = format!(
                "{{\"of\":\"a/app\",\"text\":\"{}\"}}\n",
                "page ".repeat(20_000)
            );
            fs::write(step.join("review-1/inputs.json"), &inputs).expect("inputs");
            post(forge, runtime, here.path()).expect("posted");
            let files = keeper(here.path()).files(&step).expect("files");
            let now = |text: &str| text.replace("\"a/app\"", "\"new/r\"");
            let mut whole: Vec<_> = (files.into_iter())
                .map(|it| (it.name, now(&it.text)))
                .collect();
            whole.push((CUT.to_owned(), "{\"last\":null}".to_owned()));
            let whole = serde_json::to_string(&whole).expect("text");

            let there = tempfile::tempdir().expect("directory");
            let (theirs, step) = (keeper(there.path()), there.path().join("step"));
            // Another PR of the step is asked first, which has nothing.
            forge.add_issue("a/app#8", "The other change", "");
            let back = theirs.bring_back(forge, "a/app#8", &step, Some(&whole));
            assert_eq!(runtime.block_on(back), Ok(Ok(true)));
            let back = fs::read_to_string(step.join("review-1/inputs.json"));
            assert_eq!(back.expect("inputs"), now(&inputs));
            let back = theirs.files(&step).expect("files");
            assert!(back.iter().all(|it| !it.text.contains("\"a/app\"")));
            assert!(back.iter().any(|it| it.text.contains("a page is lost")));
            post(forge, runtime, there.path()).expect("posted");
        });
    }

    /// A review of which only the inputs are there is withheld too, and isn't taken for
    /// none.
    #[test]
    fn a_withheld_review_that_just_began_is_one() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let step = here.path().join("step");
            fs::create_dir_all(step.join("review-1")).expect("a round");
            fs::write(step.join("review-1/inputs.json"), "{}\n").expect("inputs");
            let keeping = keeper(here.path());
            let keep = |_: &str| Ok(());
            fs::create_dir_all(here.path().join("epic-1")).expect("the answers");
            let posted = keeping.post_all(forge, TARGET, &step, Shown::NamesAlone, &keep);
            runtime.block_on(posted).expect("posted");
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            let step = there.path().join("step");
            let back = runtime.block_on(theirs.bring_back(forge, TARGET, &step, None));
            let why = back.expect("read").expect_err("not here");
            assert!(why.contains("only the machine that ran"), "{why}");
        });
    }

    /// Attempt 1 is counted as lost, attempt 2 answers, and then the answer of
    /// the first one comes.
    #[test]
    fn a_late_answer_is_never_the_one() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let call = call("epic-data", "whole", 1);
            let mine = keeper(here.path());
            // Killed while it ran: the launch is on record, and no reply.
            let killed = std::panic::catch_unwind(|| {
                ask(here.path(), &call, "one", None, &mut |_, _| {
                    std::panic::resume_unwind(Box::new("killed"))
                })
            });
            killed.expect_err("killed");
            let Ok(Ended::Uncertain(open)) = ask(here.path(), &call, "one", None, &mut nobody)
            else {
                panic!("its end is known")
            };
            let answer = answered(ask(here.path(), &call, "one", Some(&open), &mut |_, _| {
                Ok(brought(Ran::Answered, "in time", "s2"))
            }));
            assert_eq!(answer.call.attempt, 2);

            let reply = Reply {
                of: (*open).clone(),
                ran: Ran::Answered,
                answer: "too late".to_owned(),
                session: None,
                spent: brought(Ran::Answered, "", "s1").spent,
                ended: AT.to_owned(),
            };
            let dir = mine.conversation(&call.reviewer, &call.assignment);
            let first = dir.join("search-1-1/epic-data-1");
            assert!(first.is_dir());
            fs::write(first.join("reply-1.json"), write(&reply).expect("written")).expect("late");
            let still = answered(ask(here.path(), &call, "one", None, &mut nobody));
            assert_eq!(still, answer);

            // Its comment was there first, and doesn't count either.
            let mut late = answer.clone();
            late.call = call.clone();
            late.findings[0].text = "too late".to_owned();
            comments(forge, runtime, &late);
            let posted = post(forge, runtime, here.path());
            assert_eq!(posted, Ok(()));
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            let lines = (runtime.block_on(theirs.fetch(forge, TARGET))).expect("read");
            assert!(lines[0].contains("was replaced"), "{lines:?}");
            let file = AnswerFile::of(&answer.call);
            assert_eq!(theirs.kept(&file), Ok(Some(answer)));
        });
    }

    /// The answer of a substitute names both, and what never reached a comment
    /// is a failed attempt elsewhere.
    #[test]
    fn a_substitute_answers_in_its_own_name() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let role = call("epic-generic", "whole", 1);
            let ended = ask(here.path(), &role, "one", None, &mut |_, _| {
                let why = "see /home/me/its.log".to_owned();
                Ok(brought(Ran::Failed { why }, "", "s1"))
            });
            assert!(matches!(ended, Ok(Ended::Failed(_))), "{ended:?}");
            let substitute = CallId {
                reviewer: party("epic-generic-substitute"),
                stands_for: Some(role.reviewer.clone()),
                ..role.clone()
            };
            let answer = answered(ask(
                here.path(),
                &substitute,
                "one",
                None,
                &mut |launch, _| {
                    assert_eq!(launch.began, Began::StandIn);
                    Ok(brought(Ran::Answered, "found", "s2"))
                },
            ));
            let name = "findings-1-epic-generic-substitute.for.epic-generic.md";
            assert!(here.path().join("@cycle-1").join(name).is_file());
            let same = answered(ask(here.path(), &role, "one", None, &mut nobody));
            assert_eq!(same, answer);

            // Only the conversation was posted before the machine was lost.
            conversations(forge, runtime, here.path());
            let body = forge.state().issues[TARGET].comments[0].body.clone();
            assert!(body.contains("epic-generic") && !body.contains("its.log"));
            let there = tempfile::tempdir().expect("directory");
            (runtime.block_on(keeper(there.path()).fetch(forge, TARGET))).expect("fetched");
            let again = ask(there.path(), &substitute, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "found again", "s2"))
            });
            assert_eq!(answered(again).call.attempt, 2);
        });
    }

    /// A machine that stayed behind takes nothing back, and one that went
    /// another way posts nothing.
    #[test]
    fn a_conversation_never_goes_back() {
        on_both(|forge, runtime| {
            let (one, two) = (
                tempfile::tempdir().expect("directory"),
                tempfile::tempdir().expect("directory"),
            );
            let answers = |root: &Path, round: u8, account: &str| {
                let call = call("epic-data", "whole", round);
                answered(ask(root, &call, account, None, &mut |_, _| {
                    Ok(brought(Ran::Answered, account, account))
                }))
            };
            answers(one.path(), 1, "one");
            assert_eq!(post(forge, runtime, one.path()), Ok(()));
            let fetched = keeper(two.path());
            (runtime.block_on(fetched.fetch(forge, TARGET))).expect("fetched");
            let behind = tempfile::tempdir().expect("directory");
            let late = keeper(behind.path());
            (runtime.block_on(late.fetch(forge, TARGET))).expect("fetched");
            let second = answers(two.path(), 2, "one");
            assert_eq!(post(forge, runtime, two.path()), Ok(()));
            assert_eq!(post(forge, runtime, one.path()), Ok(()));

            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            (runtime.block_on(theirs.fetch(forge, TARGET))).expect("fetched");
            let call = call("epic-data", "whole", 2);
            assert_eq!(
                answered(ask(there.path(), &call, "one", None, &mut nobody)),
                second
            );

            // One that has the first round already is brought the second.
            (runtime.block_on(late.fetch(forge, TARGET))).expect("fetched");
            assert_eq!(
                answered(ask(behind.path(), &call, "one", None, &mut nobody)),
                second
            );

            answers(one.path(), 2, "other");
            let why = post(forge, runtime, one.path()).expect_err("a fork");
            assert!(why.contains("doesn't go on from it"), "{why}");
        });
    }

    /// An answer is there only once its conversation is.
    #[test]
    fn an_unknown_outcome_is_read_back() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let call = call("epic-data", "whole", 1);
            let long = "a long line of it\n".repeat(5_000);
            let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, &long, "s1"))
            }));
            let count = || forge.state().issues[TARGET].comments.len();
            for kind in [FailureKind::Timeout, FailureKind::Other] {
                forge.script_refusal("post_comment", kind, "nobody knows");
                let posted = post(forge, runtime, here.path());
                assert!(
                    posted
                        .expect_err("unconfirmed")
                        .contains("conversation-epic-data.md")
                );
            }
            // This one landed, and its outcome was lost.
            forge.state().landed_refusals = 1;
            let posted = post(forge, runtime, here.path());
            assert_eq!(posted, Ok(()));
            assert!(count() > 1, "in parts");
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            (runtime.block_on(theirs.fetch(forge, TARGET))).expect("fetched");
            assert_eq!(theirs.kept(&answer.file()), Ok(Some(answer)));
        });
    }

    /// An answer is of one review, one set of commits and one question.
    #[test]
    fn an_answer_to_something_else_is_refused() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let mine = keeper(here.path());
            let call = call("epic-data", "whole", 1);
            let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "found", "s1"))
            }));
            let mut foreign = answer.clone();
            foreign.call.place.unit = Unit::Epic { cycle: 2 };
            let file = here.path().join("@cycle-1").join(answer.file().to_string());
            fs::write(&file, write(&foreign).expect("written")).expect("changed");
            let why = post(forge, runtime, here.path()).expect_err("refused");
            assert!(why.contains("another record"), "{why}");
            assert_eq!(forge.state().issues[TARGET].comments.len(), 0);
            // Its reply is read again.
            fs::remove_file(&file).expect("removed");
            answered(ask(here.path(), &call, "one", None, &mut nobody));

            // Another machine's, about an older head, is there first.
            conversations(forge, runtime, here.path());
            let mut older = answer.clone();
            older.revisions[0].head = Commit::new(&"c".repeat(40)).expect("commit");
            comments(forge, runtime, &older);
            let why = post(forge, runtime, here.path()).expect_err("older");
            assert!(why.contains("doesn't go on from it"), "{why}");
            assert_eq!(mine.kept(&answer.file()), Ok(Some(answer)));

            let dir = mine.conversation(&call.reviewer, &call.assignment);
            fs::write(dir.join("search-1-1/asked.json"), "another question").expect("asked");
            let asked = ask(here.path(), &call, "one", None, &mut nobody);
            assert!(asked.expect_err("another").contains("something else"));
        });
    }

    /// Lost before it was posted, an answer never comes back in the place of
    /// the retry's, and a session is resumed only by the account that holds it.
    #[test]
    fn a_lost_answer_stays_lost() {
        on_both(|forge, runtime| {
            let (here, there) = (
                tempfile::tempdir().expect("directory"),
                tempfile::tempdir().expect("directory"),
            );
            let (mine, theirs) = (keeper(here.path()), keeper(there.path()));
            let call = call("epic-data", "whole", 1);
            let lost = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "lost", "s1"))
            }));
            conversations(forge, runtime, here.path());
            (runtime.block_on(theirs.fetch(forge, TARGET))).expect("fetched");
            // Its file comes too late as well.
            let file = there.path().join("@cycle-1").join(lost.file().to_string());
            fs::write(file, write(&lost).expect("written")).expect("late");
            // #10705: the retry has its reason, which a stop or a failed write doesn't lose.
            let told = Mutex::new(Vec::new());
            let asks = |launch: Launcher<'_>, is_kept: bool| {
                let retries = |call: &CallId, why: &str| {
                    told.lock()
                        .expect("told")
                        .push((call.attempt, why.to_owned()));
                    is_kept
                        .then_some(())
                        .ok_or_else(|| "a full disk".to_owned())
                };
                let ledger = Ledger {
                    retries: &retries,
                    ..ledger()
                };
                ask_by(ledger, (there.path(), &call, "one"), None, launch)
            };
            assert_eq!(asks(&mut nobody, false), Err("a full disk".to_owned()));
            let answer = answered(asks(
                &mut |launch, _| {
                    assert_eq!(launch.unseen, []);
                    Ok(brought(Ran::Answered, "again", "s2"))
                },
                true,
            ));
            assert_eq!(answer.call.attempt, 2);
            let why = "nobody knows how it ended, or its answer is gone".to_owned();
            assert_eq!(*told.lock().expect("told"), [(1, why.clone()), (1, why)]);
            assert_eq!(post(forge, runtime, there.path()), Ok(()));
            // The lost one comes as a comment after all, and the conversation refuses it.
            comments(forge, runtime, &lost);
            let lines = runtime.block_on(theirs.fetch(forge, TARGET));
            let lines = lines.expect("fetched");
            assert!(
                lines.iter().any(|line| line.contains("was replaced")),
                "{lines:?}"
            );
            assert_eq!(theirs.kept(&answer.file()), Ok(Some(answer.clone())));

            // B004 of #10523: so does the machine that has the lost one.
            let why = post(forge, runtime, here.path()).expect_err("behind");
            assert!(why.contains("doesn't go on from it"), "{why}");
            (runtime.block_on(mine.fetch(forge, TARGET))).expect("fetched");
            let now = answered(ask(here.path(), &call, "one", None, &mut nobody));
            assert_eq!(now, answer);
        });
    }

    /// B001 of #10523: no comment is needed to see that the account was replaced.
    #[test]
    fn a_session_goes_on_only_while_its_account_holds_it() {
        let here = tempfile::tempdir().expect("directory");
        for (round, session, resumed) in [(1, "s1", None), (2, "old-s1", Some("s1"))] {
            answered(ask(
                here.path(),
                &call("epic-data", "whole", round),
                "one",
                None,
                &mut |launch, _| {
                    assert_eq!(launch.resume.as_deref(), resumed);
                    Ok(brought(Ran::Answered, "found", session))
                },
            ));
        }
        let old = tempfile::tempdir().expect("directory");
        for (round, session) in [(1, "old-s1"), (2, "s2")] {
            answered(ask(
                old.path(),
                &call("epic-data", "whole", round),
                "one",
                None,
                &mut |launch, _| {
                    let began = [Began::First, Began::Lost][usize::from(round) - 1];
                    assert_eq!((&launch.resume, launch.began), (&None, began));
                    Ok(brought(Ran::Answered, "found", session))
                },
            ));
        }
    }
}
