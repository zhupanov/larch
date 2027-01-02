#[cfg(test)]
mod review_engine_launching_tests {
    use super::super::{
        driving::Ledger,
        keeping::Keeper,
        keeping_tests::review_engine_keeping_tests::ledger,
        searching::{Asked, Searched, lines, search, together},
    };
    use crate::implement_epic_commands::{
        Run,
        admission::Places,
        bindings::{set_test_env, state_dir},
        programs::{handed_on, set_test_programs},
        review_cli::{call_environment, launching::Launching},
    };
    use larch_core::{
        ExternalProcessRunner, ProcessCancellation, ProcessFuture, ProcessRequest, VendorProgram,
        implement_epic::{
            cost::prices::Billing,
            settings::{cli_limits, search_limits},
        },
        review_engine::{
            call::{CallId, Duty},
            conversation::{ATTEMPTS, RunsOn},
            panel::{Level, Panel},
            searching::{A_CLONE, Material},
            subject::{Assignment, Commit, Party, Place, Revision, Unit},
        },
    };
    use larch_test_support::{ProcessOutputBuilder, RunFolder};
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };
    use tokio::sync::watch;

    const EPIC: &str = "a/app#1";
    /// The run's file with the path that ends the session once it is there.
    const OVER_AT: &str = "over-at";

    /// The child whose searches have the limit of an epic's review.
    const WHOLE: &str = "whole";

    /// A Codex that answers each call after a moment, without a finding.
    #[derive(Default)]
    struct Codex {
        /// The clones of the calls that run, and of all in the order they began.
        runs: Mutex<(usize, usize, Vec<PathBuf>)>,
        /// How long each call may take.
        limits: Mutex<Vec<Duration>>,
        /// The answers that still come out empty.
        silent: AtomicUsize,
    }

    impl ExternalProcessRunner for Codex {
        fn run<'a>(
            &'a self,
            request: ProcessRequest,
            _: &'a dyn ProcessCancellation,
        ) -> ProcessFuture<'a> {
            Box::pin(async move {
                assert_eq!(request.program().executable(), "codex");
                let limit = request.timeout();
                self.limits.lock().expect("limits").push(limit);
                {
                    let mut runs = self.runs.lock().expect("runs");
                    runs.0 += 1;
                    runs.1 = runs.1.max(runs.0);
                    runs.2.push(request.working_directory().to_path_buf());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                let arguments = request.arguments();
                let out = (arguments.iter())
                    .find(|it| Path::new(it).ends_with("last-message.txt"))
                    .expect("the answer's file");
                let one_less = |left: usize| left.checked_sub(1);
                let silent = (self.silent)
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, one_less)
                    .is_ok();
                let mut answer = format!(
                    "<<<IMPLEMENT-EPIC-ANSWER\nheads: {}\nresult: none\nread: src/a.rs\nfindings: 0\nIMPLEMENT-EPIC-ANSWER>>>",
                    "b".repeat(40)
                );
                if silent {
                    answer.clear();
                }
                fs::write(out, answer).expect("the answer");
                self.runs.lock().expect("runs").0 -= 1;
                Ok(ProcessOutputBuilder::success()
                    .stdout("{\"type\":\"thread.started\",\"thread_id\":\"123e4567-e89b-12d3-a456-426614174000\"}\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1,\"cached_input_tokens\":0,\"output_tokens\":1}}\n")
                    .build())
            })
        }
    }

    /// A run on a machine of its own, with two places for Codex.
    fn run(root: &Path) -> (Run, Arc<Codex>) {
        let home = root.join("home").display().to_string();
        set_test_env(Some(BTreeMap::from([
            ("HOME".to_owned(), home.clone()),
            ("XDG_STATE_HOME".to_owned(), home),
            ("PATH".to_owned(), "/bin".to_owned()),
            (
                "LARCH_IMPLEMENT_EPIC_CODEX_PLACES".to_owned(),
                "2".to_owned(),
            ),
        ])));
        let codex = Arc::new(Codex::default());
        set_test_programs(codex.clone());
        let dir = root.join("run");
        fs::create_dir_all(&dir).expect("run");
        fs::write(dir.join("epic"), format!("{EPIC}\n")).expect("epic");
        (Run::open(&dir).expect("run"), codex)
    }

    type Clones<'a> = &'a (dyn Fn(&CallId) -> Result<PathBuf, String> + Sync);

    /// The first review of the step `child`, both of its reviewers on Codex.
    fn review(
        run: &Run,
        child: &str,
        clone: Clones<'_>,
        stop: watch::Receiver<bool>,
    ) -> (Vec<String>, Result<Searched, String>) {
        let shipped = include_str!("../../../../skills/implement-epic/panel.tsv");
        let panel = Panel::parse(&shipped.replace(
            "child-proposer\tgeneric\tpropose\t-\tclaude\tclaude-sonnet-5-6",
            "child-proposer\tgeneric\tpropose\t-\tcodex\tgpt-6.3-astra",
        ))
        .expect("panel");
        let whole = Assignment::new("whole").expect("assignment");
        let finders: Vec<(Party, Assignment)> = (panel.finders(Level::Child))
            .map(|one| (Party::new(one.role.id).expect("party"), whole.clone()))
            .collect();
        let unit = Unit::Child {
            step: child.to_owned(),
        };
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        let revisions = [Revision {
            of: "a/app#2".to_owned(),
            base: commit("a"),
            head: commit("b"),
        }];
        let limits = cli_limits(|_| None).expect("limits");
        let given = call_environment();
        let over = || {
            let at = fs::read_to_string(run.dir.join(OVER_AT)).ok()?;
            (Path::new(&at).exists()).then(|| "the session winds down".to_owned())
        };
        let mut launching = Launching::new((run, child), clone, (&limits, &given), stop);
        launching.over = Some(&over);
        let searches = search_limits(|_| None).expect("limits");
        if child == WHOLE {
            launching.searches = Some(&searches);
            let checks = launching.limits_of(Duty::Check).probe.duration;
            assert_eq!(checks, Duration::from_mins(15));
        }
        let asked = Asked {
            demands: None,
            attempts: [ATTEMPTS; 2],
            begin: None,
            keeper: &Keeper {
                root: &run.dir.join("reviews"),
                subject: EPIC,
                unit: &unit,
            },
            place: &Place {
                subject: EPIC.to_owned(),
                unit: unit.clone(),
                round: 1,
            },
            finders: &finders,
            part: 1,
            division: None,
            material: &Material {
                scope: "`issue.md` is the issue.",
                files: &[("issue.md".to_owned(), "It must keep it.".to_owned())],
                rules: &[("src/AGENTS.md".to_owned(), "Lose nothing.".to_owned())],
                rule_lists: "",
                revisions: &revisions,
                holds: A_CLONE,
                owes: &[],
            },
            panel: &panel,
            runs_on: &|one| {
                Ok(RunsOn {
                    setup: one.setup.clone(),
                    account: "own".to_owned(),
                    billing: Billing::Subscription,
                })
            },
            takes_part: &[],
            holds: &|_| Ok(true),
            ledger: Ledger {
                admit: &|call, launch| launching.admit(call, launch),
                leave: &|call| launching.leave(call),
                ..ledger()
            },
            lost: &[],
        };
        let ends = search(&asked, &|call, launch, stage| {
            launching.launch(call, launch, stage)
        });
        (lines(&finders, &ends), together(ends))
    }

    /// The conversations that have any record below `dir`.
    fn recorded(dir: &Path) -> usize {
        let Ok(entries) = fs::read_dir(dir) else {
            return 0;
        };
        let paths = entries.map(|entry| entry.expect("entry").path());
        paths
            .map(|path| {
                if path.is_dir() {
                    recorded(&path)
                } else {
                    usize::from(path.ends_with("conversation.json"))
                }
            })
            .sum()
    }

    /// The calls at the places and before them.
    fn calls() -> usize {
        let queue = |epic: PathBuf| fs::read_to_string(epic.join("codex/calls.json"));
        let epics = fs::read_dir(state_dir().expect("state").join("places")).expect("places");
        let texts = epics.map(|epic| queue(epic.expect("epic").path()).unwrap_or_default());
        texts.map(|text| text.matches("\"call\"").count()).sum()
    }

    fn until(what: &str, holds: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !holds() {
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Acceptance 2 and 5: two places and three children with two reviewers each
    /// on one CLI. A call that waits has nothing on record yet. The second place
    /// is free only after three calls, so that the order is the queue's alone.
    #[test]
    fn each_child_gets_its_first_call_before_any_its_second() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        let places = Places::of(EPIC, VendorProgram::Codex).expect("places");
        let [one, other] = ["x", "y"].map(|call| {
            let place = places.wait(("other", call), false, &|| true);
            place.expect("wait").expect("place")
        });
        let (_stop, stopped) = watch::channel(false);
        let clone = |call: &CallId| {
            let Unit::Child { step } = &call.place.unit else {
                return Err("no child".to_owned());
            };
            let dir = root
                .path()
                .join("clones")
                .join(step)
                .join(call.reviewer.as_str());
            fs::create_dir_all(dir.join(".git")).map_err(|error| error.to_string())?;
            Ok(dir)
        };
        let lines: Vec<String> = thread::scope(|scope| {
            let review = |child| {
                let (run, clone, stopped) = (&run, &clone, stopped.clone());
                scope.spawn(handed_on(move || review(run, child, clone, stopped)))
            };
            let reviews = ["a", "b", "c"].map(review);
            until("six calls wait", || calls() == 8);
            assert_eq!(recorded(&run.dir), 0, "a waiting call is on record");
            assert_eq!(codex.runs.lock().expect("runs").2.len(), 0);
            drop(one);
            until("three calls ran", || {
                codex.runs.lock().expect("runs").2.len() >= 3
            });
            drop(other);
            let ends = reviews.map(|it| it.join().expect("review"));
            ends.into_iter().flat_map(|(lines, _)| lines).collect()
        });
        let of_one = [
            "reviewer child-generic empty",
            "reviewer child-proposer empty",
        ];
        assert_eq!(lines, of_one.repeat(3));
        let runs = codex.runs.lock().expect("runs");
        assert!(runs.1 <= 2, "{} at once", runs.1);
        assert_eq!(runs.2.len(), 6);
        let child = |clone: &PathBuf| clone.parent().map(Path::to_path_buf);
        let first: BTreeSet<_> = runs.2[..3].iter().map(child).collect();
        assert_eq!(first.len(), 3, "{:?}", runs.2);
        drop(runs);
        assert_eq!(calls(), 0);
    }

    /// Acceptance 4: a call whose clone can't be made isn't launched, gives its
    /// place back and names the reason. The next command makes it.
    #[test]
    fn a_call_without_a_clone_never_starts() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        let (_stop, stopped) = watch::channel(false);
        let good = root.path().join("clone");
        fs::create_dir_all(good.join(".git")).expect("clone");
        let clone = |call: &CallId| match call.reviewer.as_str() {
            "child-generic" => Err("the disk is full".to_owned()),
            _ => Ok(good.clone()),
        };
        let (lines, searched) = review(&run, "a", &clone, stopped.clone());
        let failed = "reviewer child-generic failed its clone: the disk is full";
        assert_eq!(lines, [failed, "reviewer child-proposer empty"]);
        assert!(
            matches!(searched, Ok(Searched::NotLaunched(_))),
            "{searched:?}"
        );
        assert_eq!((calls(), recorded(&run.dir)), (0, 1));
        let (_, searched) = review(&run, "a", &|_| Ok(good.clone()), stopped);
        assert!(
            matches!(searched, Ok(Searched::Done { .. })),
            "{searched:?}"
        );
        assert_eq!(codex.runs.lock().expect("runs").2.len(), 2);
    }

    /// The session ends while the files of the first call are written.
    #[test]
    fn a_session_that_ends_in_the_preparation_starts_no_reviewer() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        let (_stop, stopped) = watch::channel(false);
        let clone = root.path().join("clone");
        fs::create_dir_all(clone.join(".git")).expect("clone");
        let written = clone.join(".git/scratch").display().to_string();
        fs::write(run.dir.join(OVER_AT), &written).expect("the end");
        let (lines, _) = review(&run, "a", &|_| Ok(clone.clone()), stopped);
        let ended = |line: &String| line.contains("the session winds down");
        assert!(lines.len() == 2 && lines.iter().all(ended), "{lines:?}");
        assert!(Path::new(&written).exists(), "nothing was prepared");
        assert_eq!((codex.runs.lock().expect("runs").2.len(), calls()), (0, 0));
    }

    /// A second attempt gets a place of its own and gives it back.
    #[test]
    fn a_call_that_failed_is_made_again() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        codex.silent.store(1, Ordering::SeqCst);
        let (_stop, stopped) = watch::channel(false);
        let clone = root.path().join("clone");
        fs::create_dir_all(clone.join(".git")).expect("clone");
        let (lines, _) = review(&run, "a", &|_| Ok(clone.clone()), stopped);
        let empty = ["child-generic", "child-proposer"].map(|it| format!("reviewer {it} empty"));
        assert_eq!(lines, empty);
        assert_eq!((codex.runs.lock().expect("runs").2.len(), calls()), (3, 0));
    }

    /// #10748: the searches of an epic's review have an hour, and no other call has.
    #[test]
    fn a_search_of_an_epic_may_take_longer() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        let (_stop, stopped) = watch::channel(false);
        let clone = root.path().join("clone");
        fs::create_dir_all(clone.join(".git")).expect("clone");
        for (child, seconds) in [("a", 900), (WHOLE, 3_600)] {
            let (_, searched) = review(&run, child, &|_| Ok(clone.clone()), stopped.clone());
            assert!(searched.is_ok(), "{searched:?}");
            let limits = std::mem::take(&mut *codex.limits.lock().expect("limits"));
            assert_eq!(limits, [Duration::from_secs(seconds); 2], "{child}");
        }
    }

    /// A call that can't be put on record after it got its place frees it for
    /// the next one of the same command, which would wait for good.
    #[test]
    fn a_call_that_is_never_launched_frees_its_place() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        let places = Places::of(EPIC, VendorProgram::Codex).expect("places");
        let held = places.wait(("other", "x"), false, &|| true);
        let held = held.expect("wait").expect("place");
        let reviews = run.dir.join("reviews");
        let clone = |call: &CallId| {
            let keeper = Keeper {
                root: &reviews,
                subject: EPIC,
                unit: &call.place.unit,
            };
            let dir = keeper.conversation(&call.reviewer, &call.assignment);
            fs::create_dir_all(dir.join("conversation.json")).expect("in the way");
            Ok(root.path().to_path_buf())
        };
        let (stop, stopped) = watch::channel(false);
        let (done, ended) = mpsc::channel::<()>();
        thread::scope(|scope| {
            scope.spawn(move || {
                // Without the repair nothing else ends the wait.
                let _ = ended.recv_timeout(Duration::from_secs(20));
                let _ = stop.send(true);
            });
            let (lines, _) = review(&run, "a", &clone, stopped);
            drop(done);
            let never = |line: &String| line.contains("failed") && !line.contains("stopped");
            assert!(lines.len() == 2 && lines.iter().all(never), "{lines:?}");
        });
        assert_eq!((codex.runs.lock().expect("runs").2.len(), calls()), (0, 1));
        drop(held);
    }

    /// A command that is stopped starts none of the calls that still wait.
    #[test]
    fn a_stop_ends_the_wait_for_a_place() {
        let root = RunFolder::new();
        let (run, codex) = run(root.path());
        let places = Places::of(EPIC, VendorProgram::Codex).expect("places");
        let held = ["x", "y"].map(|call| {
            let place = places.wait(("other", call), false, &|| true);
            place.expect("wait").expect("place")
        });
        let (stop, stopped) = watch::channel(false);
        thread::scope(|scope| {
            let run = &run;
            let review = scope.spawn(handed_on(move || {
                review(run, "a", &|_| Err("no clone is due".to_owned()), stopped)
            }));
            until("both calls wait", || calls() == 4);
            stop.send(true).expect("stop");
            let (lines, _) = review.join().expect("review");
            assert!(
                lines.iter().all(|it| it.contains("was stopped before")),
                "{lines:?}"
            );
        });
        assert_eq!(calls(), 2);
        assert_eq!(
            (recorded(&run.dir), codex.runs.lock().expect("runs").2.len()),
            (0, 0)
        );
        drop(held);
    }
}
