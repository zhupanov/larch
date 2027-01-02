#[cfg(test)]
mod red_round_tests {
    use super::super::*;
    use crate::{
        ci_faults,
        implement_epic::ci::Producer,
        review_engine::{
            repairs::{Because, Fix, Shown},
            subject::Commit,
        },
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const NEXT: &str = "1111111111111111111111111111111111111111";

    fn check(id: &str, state: CheckState) -> Check {
        Check {
            job: id.to_owned(),
            workflow: String::new(),
            name: format!("job-{id}"),
            state,
            required: true,
            started: None,
            completed: None,
            url: format!("https://ci/{id}"),
            infra: None,
            cause: None,
            producer: Producer::Unknown,
            optional: Optional::No,
        }
    }

    /// A job's repair, of which `left` is left.
    fn fixed(left: Option<&str>) -> Answer {
        let none = || Shown::Not {
            why: "none".to_owned(),
        };
        Answer::Fixed(Box::new(Fix {
            commit: Commit::new(NEXT).expect("a commit"),
            change: "the cause".to_owned(),
            failed: none(),
            cases: Vec::new(),
            nearby: none(),
            recovery: none(),
            elsewhere: "nowhere".to_owned(),
            no_test: None,
            left: left.map(str::to_owned),
        }))
    }

    /// Take `answer` to the job `name` of `red`, whose repair is at `NEXT`.
    fn answer(red: &mut RedRound, name: &str, answer: &Answer) -> Result<(), String> {
        red.repair_at(NEXT);
        RedRound::answer(&mut [red], &Cause::job(name), answer)
    }

    const FAILED: CheckState = CheckState::Done(Conclusion::Failure);

    fn fault(kind: FaultKind, step: &str, name: &str, message: &str) -> ci_faults::Fault {
        ci_faults::Fault {
            kind,
            step: step.to_owned(),
            name: name.to_owned(),
            place: "src/a.rs:4:2".to_owned(),
            message: message.to_owned(),
        }
    }

    fn logs(jobs: &[(&str, &[ci_faults::Fault])]) -> BTreeMap<String, Found> {
        let read = |faults: &[ci_faults::Fault]| Found {
            log: Log::Read(JobFaults {
                faults: faults.to_vec(),
                unread: Vec::new(),
            }),
            whole: Vec::new(),
            steps: Vec::new(),
        };
        let jobs = jobs.iter();
        jobs.map(|(id, faults)| ((*id).to_owned(), read(faults)))
            .collect()
    }

    fn round(
        (round, head): (u32, &str),
        checks: &[Check],
        logs: &BTreeMap<String, Found>,
        earlier: &[RedRound],
    ) -> RedRound {
        let look = Look {
            round,
            subject: "a/b#1",
            head,
            url: "",
            checks,
            fetch_changed: false,
            waited_out: false,
            now: 0,
        };
        RedRound::read(&look, logs, None, earlier).expect("a red")
    }

    #[test]
    fn a_job_that_names_another_is_no_fault_unless_no_other_shows_one() {
        let gate = [fault(FaultKind::Gate, "", "job-1", "")];
        let own = [fault(FaultKind::Test, "", "t", "boom")];
        let needs = Check {
            infra: Some(NEEDS_FAILED.to_owned()),
            ..check("3", FAILED)
        };
        let checks = [check("1", FAILED), check("2", FAILED), needs];
        let ids: Vec<&str> = wanted(None, &checks).map(|check| &*check.job).collect();
        assert_eq!(ids, ["1", "2"]);
        let red = round((1, HEAD), &checks, &logs(&[("1", &own), ("2", &gate)]), &[]);
        assert_eq!((red.jobs.len(), red.repeats.len()), (1, 2));
        assert_eq!(red.groups().len(), 1);
        assert!(!red.is_infra());

        let red = round((1, HEAD), &checks[1..2], &logs(&[("2", &gate)]), &[]);
        let groups = red.groups();
        assert_eq!(groups.len(), 1, "a red without a group would be lost");
        assert!(groups[0].text.contains("names no fault of its own"));
    }

    /// The steps of a job, each a name and what became of it.
    fn steps(steps: &[(&str, StepEnd)]) -> Vec<JobStep> {
        let steps = steps.iter();
        steps
            .map(|(name, end)| JobStep {
                name: (*name).to_owned(),
                end: *end,
            })
            .collect()
    }

    fn all_before(red: &RedRound) -> Vec<Option<Before>> {
        let faults = red.jobs.iter().flat_map(|job| &job.faults);
        faults.map(|fault| fault.before).collect()
    }

    #[test]
    fn only_a_step_that_never_ran_gives_a_first_result() {
        use StepEnd::{Failed, NotDue, NotRun, Passed};
        let checks = [check("1", FAILED)];
        let read = |kind, name: &str, list: &[(&str, StepEnd)]| {
            let mut logs = logs(&[("1", &[fault(kind, "", name, name)])]);
            logs.get_mut("1").expect("job").steps = steps(list);
            logs
        };
        let lint = [
            ("build", Passed),
            ("windows", NotDue),
            ("lint", Failed),
            ("test", NotRun),
            ("test", NotRun),
            ("clean", Passed),
        ];
        let compile = [("build", Passed), ("test", Failed), ("clean", Passed)];
        let both = [("build", Failed), ("lint", Failed)];
        let hidden = Some(Before::FirstResult(1));
        for (kind, old, new, before) in [
            (FaultKind::Lint, &lint[..], [("test", Failed)], hidden),
            (FaultKind::Lint, &lint, [("build", Failed)], None),
            (FaultKind::Lint, &lint, [("clean", Failed)], None),
            (FaultKind::Lint, &lint, [("lint", Failed)], None),
            (FaultKind::Compile, &compile, [("test", Failed)], hidden),
            (FaultKind::Compile, &compile, [("build", Failed)], None),
            // Nobody knows which of the two the compile error stopped.
            (FaultKind::Compile, &both, [("lint", Failed)], None),
            // Without the steps only a compile error tells.
            (FaultKind::Lint, &[], [("test", Failed)], None),
            (FaultKind::Compile, &[], [("test", Failed)], hidden),
        ] {
            let old = round((1, HEAD), &checks, &read(kind, "old", old), &[]);
            let later = read(FaultKind::Test, "new", &new);
            let now = round((2, NEXT), &checks, &later, &[old]);
            assert_eq!(all_before(&now), [before], "{kind:?} {new:?}");
        }
        // One of two steps failed again, and nobody knows which.
        let old = read(FaultKind::Compile, "old", &both);
        let old = round((1, HEAD), &checks, &old, &[]);
        let later = read(FaultKind::Lint, "new", &[]);
        let now = round((2, NEXT), &checks, &later, &[old]);
        assert_eq!(all_before(&now), [None]);
        let logs = read(FaultKind::Lint, "old", &lint);
        let first = round((1, HEAD), &checks, &logs, &[]);
        let named = "- job-1: behind its failed lint: test, test (2), https://ci/1";
        for text in [first.full(), first.short("red-1.md")] {
            assert!(text.contains(named), "{text}");
            assert!(!text.contains("doesn't say which parts"), "{text}");
        }
    }

    #[test]
    fn a_cancelled_job_and_a_skipped_twin_of_a_failed_one_give_first_results() {
        let done = |conclusion| CheckState::Done(conclusion);
        let checks = [
            check("1", FAILED),
            check("2", done(Conclusion::Cancelled)),
            check("3", done(Conclusion::Skipped)),
        ];
        let same = [fault(FaultKind::Test, "", "a", "old")];
        let cancelled = [fault(FaultKind::Test, "", "b", "old")];
        let first = logs(&[("1", &same), ("2", &cancelled)]);
        let mut old = round((1, HEAD), &checks, &first, &[]);
        assert!(old.went_on(NEXT) && !old.went_on(HEAD), "it has one repair");
        let checks = [check("1", FAILED), check("2", FAILED), check("3", FAILED)];
        let later = [fault(FaultKind::Test, "", "c", "new")];
        let logs = logs(&[("1", &same), ("2", &later), ("3", &same)]);
        let new = round((2, NEXT), &checks, &logs, std::slice::from_ref(&old));
        let hidden = Some(Before::FirstResult(1));
        let failed = Some(Before::RepairFailed(1));
        assert_eq!(all_before(&new), [failed, hidden, hidden]);

        // What the last round didn't check goes before what an older one says.
        let skipped = [check("1", done(Conclusion::Skipped)), check("4", FAILED)];
        let between = round((2, NEXT), &skipped, &BTreeMap::new(), &[old.clone()]);
        let new = round((3, HEAD), &checks[..1], &logs, &[old, between]);
        assert_eq!(all_before(&new), [Some(Before::FirstResult(2))]);
    }

    #[test]
    fn the_change_that_repairs_a_default_branch_has_its_history() {
        let checks = [check("1", FAILED)];
        let own = [fault(FaultKind::Test, "", "t", "boom")];
        let of = |round, subject: &str, head: &str, repair: Option<&str>| {
            let look = Look {
                round,
                subject,
                head,
                url: "",
                checks: &checks,
                fetch_changed: false,
                waited_out: false,
                now: 0,
            };
            let mut red = RedRound::read(&look, &logs(&[("1", &own)]), None, &[]).expect("a red");
            if let Some(repair) = repair {
                red.repair_at(repair);
            }
            red
        };
        let main = of(1, "a/b@main", HEAD, Some(NEXT));
        let rounds = |all: &[RedRound], subject, head| -> Vec<u32> {
            let found = RedRound::history(all.to_vec(), subject, head);
            found.iter().map(|round| round.round).collect()
        };
        let third = "2222222222222222222222222222222222222222";
        let all = [main.clone(), of(2, "a/b#1", NEXT, Some(third))];
        assert_eq!(rounds(&all[..1], "a/b#1", NEXT), [1]);
        assert_eq!(rounds(&all, "a/b#1", third), [1, 2], "at a later head too");
        assert!(
            rounds(&all, "a/b#9", HEAD).is_empty(),
            "an unrelated change"
        );
        for (subject, why) in [("c/d#1", "another project"), ("a/b#9", "a change's own")] {
            assert!(!rounds(&all, subject, third).contains(&2), "{why}");
        }
        assert!(!rounds(&all, "c/d#1", NEXT).contains(&1), "another project");
        assert_eq!(rounds(&all, "a/b@main", third), [1]);
        let red = round((2, NEXT), &checks, &logs(&[("1", &own)]), &[main]);
        assert_eq!(all_before(&red), [Some(Before::RepairFailed(1))]);
    }

    #[test]
    fn the_infrastructure_is_no_excuse_for_a_change_of_how_sources_are_fetched() {
        let lost = Check {
            infra: Some("source-fetch".to_owned()),
            ..check("1", FAILED)
        };
        let checks = [lost];
        for fetch_changed in [false, true] {
            let look = Look {
                round: 1,
                subject: "a/b#1",
                head: HEAD,
                url: "",
                checks: &checks,
                fetch_changed,
                waited_out: false,
                now: 0,
            };
            let red = RedRound::read(&look, &BTreeMap::new(), None, &[]).expect("a red");
            assert_eq!(red.is_infra(), !fetch_changed);
            assert_eq!(red.groups().len(), usize::from(fetch_changed));
        }
    }

    #[test]
    fn a_part_is_left_by_the_numbers_of_its_faults() {
        let checks = [check("1", FAILED)];
        let faults = |names: &[&str]| -> Vec<ci_faults::Fault> {
            let of = |name: &&str| fault(FaultKind::Test, "", name, "same");
            names.iter().map(of).collect()
        };
        let names = ["many::t1", "many::t10", "many::t2"];
        let own = faults(&names);
        let logs = logs(&[("1", &own)]);
        let mut red = round((1, HEAD), &checks, &logs, &[]);
        for (left, why) in [
            ("many::t10: later", "is no `left: r<n>-g<k> f<l>"),
            ("f2: later", "is no `left: r<n>-g<k> f<l>"),
            ("r1-g1 f2", "is no `left: r<n>-g<k> f<l>"),
            ("r1-g1 f0: later", "no fault `r1-g1 f0`"),
            ("r1-g1 f4: later", "no fault `r1-g1 f4`"),
            ("r2-g1 f1: later", "no fault `r2-g1 f1`"),
        ] {
            let refused = answer(&mut red.clone(), "job-1", &fixed(Some(left)));
            let refused = refused.expect_err(left);
            assert!(refused.contains(why), "{refused}");
        }
        let left = "r1-g1 f2, r1-g1 f3: many::t1 needs #12";
        answer(&mut red, "job-1", &fixed(Some(left))).expect("answered");
        let kept = red.clone();
        answer(&mut red, "job-1", &fixed(Some(left))).expect("again");
        assert_eq!(red, kept);
        let new = round((2, NEXT), &checks, &logs, &[red]);
        let left = Some(Before::Left(1));
        assert_eq!(
            all_before(&new),
            [Some(Before::RepairFailed(1)), left, left]
        );
    }

    #[test]
    fn equal_faults_at_two_places_keep_what_was_decided_of_each() {
        let checks = [check("1", FAILED)];
        let read = |lines: &[&str]| {
            let of = |line: &str| ci_faults::Fault {
                place: format!("src/a.rs:{line}:5"),
                ..fault(FaultKind::Compile, "", "E0425", "gone")
            };
            let faults: Vec<_> = lines.iter().map(|line| of(line)).collect();
            logs(&[("1", &faults)])
        };
        let mut old = round((1, HEAD), &checks, &read(&["10", "40"]), &[]);
        answer(&mut old, "job-1", &fixed(Some("r1-g1 f2: needs #12"))).expect("answered");
        let (failed, left) = (Some(Before::RepairFailed(1)), Some(Before::Left(1)));
        for (lines, decided) in [
            (&["10", "40"][..], &[failed, left][..]),
            (&["13", "43"], &[failed, left]),
            // The first is now where the second was.
            (&["40", "70"], &[failed, left]),
            (&["10"], &[failed]),
            (&["40"], &[left]),
            (&["43"], &[left]),
            (&["10", "40", "80"], &[failed, left, None]),
        ] {
            let logs = read(lines);
            let new = round((2, NEXT), &checks, &logs, std::slice::from_ref(&old));
            assert_eq!(all_before(&new), decided, "{lines:?}");
        }
    }

    #[test]
    fn names_that_differ_in_a_space_are_two_jobs() {
        let named = |id, name: &str, state| Check {
            name: name.to_owned(),
            ..check(id, state)
        };
        let own = [fault(FaultKind::Test, "", "t", "boom")];
        let skipped = CheckState::Done(Conclusion::Skipped);
        let checks = [
            named("1", "unit linux", FAILED),
            named("2", "unit_linux", skipped),
        ];
        let old = round((1, HEAD), &checks, &logs(&[("1", &own)]), &[]);
        let checks = [named("2", "unit_linux", FAILED)];
        let new = round((2, NEXT), &checks, &logs(&[("2", &own)]), &[old]);
        assert_eq!(all_before(&new), [Some(Before::FirstResult(1))]);
    }

    #[test]
    fn a_wait_that_reached_its_limit_closes_the_round_at_once() {
        let checks = [check("1", FAILED), check("2", CheckState::Running)];
        for (waited_out, end) in [(false, End::Open), (true, End::Limit)] {
            let look = Look {
                round: 1,
                subject: "a/b#1",
                head: HEAD,
                url: "",
                checks: &checks,
                fetch_changed: false,
                waited_out,
                now: 9,
            };
            let red = RedRound::read(&look, &BTreeMap::new(), None, &[]).expect("a red");
            assert_eq!((red.end, red.running.len()), (end, 1));
        }
    }

    /// Those beyond the limit of the text count too.
    #[test]
    fn a_list_with_logs_that_are_not_read_is_not_complete() {
        let checks: Vec<Check> = (0..12).map(|id| check(&id.to_string(), FAILED)).collect();
        let many = round((1, HEAD), &checks, &BTreeMap::new(), &[]);
        assert_eq!(many.unread(), 12);
        let text = many.short("red-1.md");
        for part in [
            "job-9, 2 more in the file of the round",
            "This list is not complete: the logs of 12 failed jobs are not read in full.",
            "- job-0: its log could not be read, so its faults are unknown, https://ci/0",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!text.contains("0 faults"), "{text}");

        // Nor does the entry for the groups beyond the limit call them faultless.
        let checks: Vec<Check> = (0..22).map(|id| check(&id.to_string(), FAILED)).collect();
        let more = round((1, HEAD), &checks, &BTreeMap::new(), &[]);
        let text = more.short("red-1.md");
        let said = "r1-g21 to r1-g22: 2 groups more with 2 logs not read in full, only in";
        assert!(text.contains(said), "{text}");
        assert!(!text.contains("0 faults"), "{text}");
    }

    #[test]
    fn the_short_text_is_bounded_and_says_what_it_leaves_out() {
        let long = "\u{e9}".repeat(3_000);
        let state = |id| match id / 60 {
            0 => FAILED,
            1 => CheckState::Done(Conclusion::Skipped),
            _ => CheckState::Running,
        };
        let checks: Vec<Check> = (0..180)
            .map(|id| Check {
                name: format!("{id}-{long}"),
                url: format!("https://ci/{id}/{long}"),
                ..check(&id.to_string(), state(id))
            })
            .collect();
        let part = |id: usize| ci_faults::UnreadStep {
            step: long.clone(),
            why: format!("{id} {long}"),
            end: vec![long.clone(); 30],
            whole: String::new(),
            cut: false,
        };
        let found = |id: usize| Found {
            log: Log::Read(JobFaults {
                faults: vec![fault(
                    FaultKind::Test,
                    &long,
                    &long,
                    &format!("{id} {long}"),
                )],
                unread: vec![part(id)],
            }),
            whole: vec![Whole::File {
                name: format!("red-1-{id}-1.log"),
                kept: KeptOutput {
                    lines: 1_000_000,
                    left_out: 1_000_000,
                    cut: true,
                },
            }],
            steps: Vec::new(),
        };
        let logs = (0..60).map(|id| (id.to_string(), found(id))).collect();
        let short = round((1, HEAD), &checks, &logs, &[]).short("red-1.md");
        assert!(short.chars().count() < 60_000, "{}", short.chars().count());

        let faults = [
            fault(FaultKind::Test, "", "a", "left: 1"),
            fault(FaultKind::Test, "", "b", "left: 2"),
        ];
        let logs = self::logs(&[("1", &faults)]);
        let short = round((1, HEAD), &[check("1", FAILED)], &logs, &[]).short("red-1.md");
        let said = "| left: 1\n- f1 job-1: a at src/a.rs:4:2\n- f2 job-1: b at src/a.rs:4:2\n- 1 other message in red-1.md, under r1-g1\n";
        assert!(short.contains(said), "{short}");
        assert!(!short.contains("not complete"), "{short}");
        let headings = short.lines().filter_map(|line| line.strip_prefix("## "));
        for heading in headings {
            let (_, rest) = heading.split_once(". ").expect("numbered");
            assert!(is_heading(rest), "{rest}");
        }
        for other in [
            "blocking: the red group r0-g1: x",
            "blocking: the red group r1-g0: x",
            "blocking: the red group r01-g1: x",
            "blocking: the red group r1-g2 to r2-g3: x",
            "blocking: the red group r1-g3 to r1-g2: x",
            "blocking: the red group",
            "blocking: the red group r1: x",
            "blocking: the red group r1-g1: ",
            "blocking: the red group r1-gx: x",
            "blocking: the red group r1-g1 to nine: x",
        ] {
            assert!(!is_heading(other), "{other}");
        }
    }

    #[test]
    fn a_fault_that_is_no_test_is_known_by_its_file_and_message() {
        let checks = [check("1", FAILED)];
        let read = |place: &str, message: &str| {
            let mut one = fault(FaultKind::Compile, "", "E0425", message);
            place.clone_into(&mut one.place);
            logs(&[("1", &[one])])
        };
        let old = round((1, HEAD), &checks, &read("src/a.rs:4:2", "gone"), &[]);
        for (place, message, before) in [
            ("src/a.rs:90:1", "gone", Some(Before::Left(1))),
            ("src/b.rs:4:2", "gone", None),
            ("src/a.rs:4:2", "other", None),
        ] {
            let logs = read(place, message);
            let new = round((2, NEXT), &checks, &logs, std::slice::from_ref(&old));
            assert_eq!(new.jobs[0].faults[0].before, before, "{place} {message}");
        }
    }

    #[test]
    fn an_optional_check_holds_a_round_open_only_so_long() {
        let external = Check {
            optional: Optional::Ordinary,
            ..check("2", CheckState::Pending)
        };
        let checks = [check("1", FAILED), external];
        let logs = logs(&[("1", &[fault(FaultKind::Test, "", "t", "boom")])]);
        let first = round((1, HEAD), &checks, &logs, &[]);
        assert_eq!(first.end, End::Open);
        for (now, end) in [
            (limits::CI_OPTIONAL_SECONDS - 1, End::Open),
            (limits::CI_OPTIONAL_SECONDS, End::Limit),
        ] {
            let look = Look {
                round: 1,
                subject: "a/b#1",
                head: HEAD,
                url: "",
                checks: &checks,
                fetch_changed: false,
                waited_out: false,
                now,
            };
            let later = RedRound::read(&look, &BTreeMap::new(), Some(&first), &[]).expect("a red");
            assert_eq!((later.end, later.running.len()), (end, 1));
            assert_eq!(later.jobs, first.jobs, "what was read stays");
        }
    }

    #[test]
    fn an_equal_place_groups_faults_whose_messages_differ() {
        let faults = [
            fault(FaultKind::Test, "", "a", "left: 1"),
            fault(FaultKind::Test, "", "b", "left: 2"),
            fault(FaultKind::Lint, "", "c", "left: 1"),
        ];
        let red = round(
            (3, HEAD),
            &[check("1", FAILED)],
            &logs(&[("1", &faults)]),
            &[],
        );
        let groups: Vec<(String, String)> = red
            .groups()
            .into_iter()
            .map(|group| (group.name, group.what))
            .collect();
        let named = |name: &str, what: &str| (name.to_owned(), what.to_owned());
        assert_eq!(
            groups,
            [
                named("r3-g1", "2 test faults in 1 job"),
                named("r3-g2", "1 lint fault in 1 job")
            ]
        );
        assert!(red.full().contains("| left: 2"), "each message is there");
    }

    /// Two jobs share a fault, and each is answered by itself.
    #[test]
    fn a_job_is_left_without_the_faults_of_another() {
        let checks = [check("1", FAILED), check("2", FAILED)];
        let same = [fault(FaultKind::Test, "", "t", "same")];
        let logs = logs(&[("1", &same), ("2", &same)]);
        let mut old = round((1, HEAD), &checks, &logs, &[]);
        assert_eq!(old.groups().len(), 1, "one group has both");
        let strange = answer(&mut old.clone(), "job-1", &fixed(Some("r1-g1 f2: later")));
        assert!(strange.is_err(), "f2 is the other job's");
        let left = Answer::Left {
            because: Because::Target,
            why: "main has it".to_owned(),
        };
        answer(&mut old, "job-1", &fixed(None)).expect("answered");
        answer(&mut old, "job-2", &left).expect("answered");
        let new = round((2, NEXT), &checks, &logs, &[old]);
        let own = [Some(Before::RepairFailed(1)), Some(Before::Left(1))];
        assert_eq!(all_before(&new), own);
    }

    #[test]
    fn an_open_round_and_the_same_head_are_no_repair() {
        let logs = logs(&[("1", &[fault(FaultKind::Test, "", "t", "same")])]);
        let checks = [check("1", FAILED), check("2", CheckState::Running)];
        let mut open = round((1, HEAD), &checks, &logs, &[]);
        assert_eq!(
            (open.end, open.still_to_end()),
            (End::Open, "job-2".to_owned())
        );
        assert!(!open.went_on(NEXT));
        // A wait that reached its limit shows no end of the run.
        assert!(open.is_waited(0) && !open.is_waited(i64::MAX));
        open.early.insert("job-2".to_owned());
        open.end = End::Limit;
        let told = open.told_early().expect("a note");
        let end = "saw job-2 end: the wait for it is over, job-2 without a result";
        assert!(told.ends_with(end), "{told}");
        let mut ended = round((1, HEAD), &checks[..1], &logs, &[]);
        assert!(!ended.went_on(HEAD) && ended.repair.is_none());
    }

    #[test]
    fn a_step_that_never_ran_has_a_first_result_for_a_test_of_a_known_name() {
        use StepEnd::{Failed, NotRun, Passed};
        let checks = [check("1", FAILED)];
        let read = |step: &str, list: &[(&str, StepEnd)]| {
            let own = [fault(FaultKind::Test, step, "login", "boom")];
            let mut logs = logs(&[("1", &own)]);
            logs.get_mut("1").expect("job").steps = steps(list);
            logs
        };
        let old = read("linux", &[("linux", Failed), ("windows", NotRun)]);
        let old = round((1, HEAD), &checks, &old, &[]);
        for (step, list, before) in [
            (
                "windows",
                [("linux", Passed), ("windows", Failed)],
                Before::FirstResult(1),
            ),
            (
                "linux",
                [("linux", Failed), ("windows", NotRun)],
                Before::RepairFailed(1),
            ),
            (
                "linux",
                [("linux", Failed), ("windows", Failed)],
                Before::RepairFailed(1),
            ),
        ] {
            let mut old = old.clone();
            old.repair_at(NEXT);
            let now = round((2, NEXT), &checks, &read(step, &list), &[old]);
            assert_eq!(all_before(&now), [Some(before)], "{step} {list:?}");
        }
    }

    /// One of two steps whose logs larch can't read is repaired, and the other is left.
    #[test]
    fn a_part_that_is_not_read_is_left_by_its_number_too() {
        let part = |step: &str| ci_faults::UnreadStep {
            step: step.to_owned(),
            why: format!("larch doesn't know the form of {step}"),
            end: Vec::new(),
            whole: String::new(),
            cut: false,
        };
        let checks = [check("1", FAILED), check("2", FAILED)];
        let mut logs = logs(&[("1", &[]), ("2", &[])]);
        for (job, parts) in [("1", &["cook", "bake"][..]), ("2", &["boil"])] {
            let Log::Read(found) = &mut logs.get_mut(job).expect("job").log else {
                panic!("a log");
            };
            found.unread = parts.iter().map(|step| part(step)).collect();
        }
        let mut red = round((1, HEAD), &checks, &logs, &[]);
        for text in [red.full(), red.short("red-1.md")] {
            assert_eq!(text.matches("- f1 https://ci/1").count(), 2, "{text}");
        }
        for strange in ["r1-g2 f2: later", "r1-g3 f1: later"] {
            let refused = answer(&mut red.clone(), "job-1", &fixed(Some(strange)));
            assert!(refused.is_err(), "{strange}");
        }
        let left = fixed(Some("r1-g2 f1: it needs #12"));
        answer(&mut red, "job-1", &left).expect("answered");
        let kept = &red.repair.as_ref().expect("a repair").left;
        let only = BTreeMap::from([("r1-g2".to_owned(), BTreeSet::from([1]))]);
        assert_eq!(*kept, only);
        let next = round((2, NEXT), &checks, &logs, &[red]);
        let left: Vec<Option<u32>> = next.jobs[0].unread.iter().map(|it| it.left).collect();
        assert_eq!(left, [None, Some(1)]);
        for text in [next.full(), next.short("red-2.md")] {
            let said = text.matches("- f1 https://ci/1 (left in round 1)").count();
            assert_eq!(said, 1, "{text}");
        }
    }

    /// Nobody can tell which of two parts without a name was left.
    #[test]
    fn a_part_without_a_name_of_its_own_is_not_told_as_left() {
        let part = ci_faults::UnreadStep {
            step: String::new(),
            why: "an unknown form".to_owned(),
            end: Vec::new(),
            whole: String::new(),
            cut: false,
        };
        let checks = [check("1", FAILED)];
        let read = |parts: usize| {
            let mut logs = logs(&[("1", &[])]);
            let Log::Read(found) = &mut logs.get_mut("1").expect("job").log else {
                panic!("a log");
            };
            found.unread = vec![part.clone(); parts];
            logs
        };
        let left = |old: usize, new: usize| {
            let mut first = round((1, HEAD), &checks, &read(old), &[]);
            let answered = fixed(Some("r1-g1 f1: it needs #12"));
            answer(&mut first, "job-1", &answered).expect("answered");
            let next = round((2, NEXT), &checks, &read(new), &[first]);
            let all = next.jobs[0].unread.iter().map(|it| it.left);
            all.collect::<Vec<_>>()
        };
        assert_eq!(left(1, 1), [Some(1)]);
        assert_eq!(left(2, 2), [None, None]);
        assert_eq!(left(2, 1), [None]);
        assert_eq!(left(1, 2), [None, None]);
    }

    /// What looks like a secret in two names makes them one in no comparison.
    #[test]
    fn two_failed_jobs_stay_two_where_their_names_are_redacted() {
        let named = |name: &str| Check {
            job: format!("status-task-integration-tests-{name}"),
            ..check("1", FAILED)
        };
        let both = [named("linux"), named("windows")];
        let red = round((1, HEAD), &both[..1], &BTreeMap::new(), &[]);
        assert!(red.is_of_run(&both[..1]) && !red.is_of_run(&both));
        let kept = format!("{:?}", red.failed);
        assert!(!kept.contains("integration-tests"), "{kept}");
        // So do the jobs of another name, which an answer goes by.
        let named = |name: &str| Check {
            name: format!("task-integration-tests-{name} build"),
            ..check("1", FAILED)
        };
        for name in ["linux", "windows"] {
            // The landing knows each by its label.
            let is_own = is_label(&named("linux").label(), &name_of(&named(name)));
            assert_eq!(is_own, name == "linux");
        }
        let both = [named("linux"), named("windows")].map(|it| name_of(&it));
        assert_ne!(both[0], both[1]);
        assert!(!both.concat().contains("integration-tests"), "{both:?}");
        let causes = [&both[0], &both[1]].map(|it| Cause::job(it));
        assert_eq!(causes, both.map(Cause::Job));
    }

    /// Another run at the same head shows nothing of a repair.
    #[test]
    fn a_rerun_at_the_same_head_is_no_failed_repair() {
        let checks = [check("1", FAILED)];
        let logs = logs(&[("1", &[fault(FaultKind::Test, "", "t", "same")])]);
        let mut first = round((1, HEAD), &checks, &logs, &[]);
        first.repair_at(NEXT);
        let rerun = round((2, HEAD), &checks, &logs, &[first.clone()]);
        assert_eq!(all_before(&rerun), [None]);
        let next = round((3, NEXT), &checks, &logs, &[first, rerun]);
        assert_eq!(all_before(&next), [Some(Before::Left(2))]);
    }

    #[test]
    fn records_are_read_whole_or_refused() {
        let checks = [check("1", FAILED)];
        let red = round((1, HEAD), &checks, &BTreeMap::new(), &[]);
        let text = red.write().expect("text");
        assert_eq!(RedRound::parse("red-1.json", &text), Ok(red));
        let cut = &text[..text.len() / 2];
        let later = text.replacen("\"version\": 1", "\"version\": 2", 1);
        for bad in [cut, &later, ""] {
            let why = RedRound::parse("red-1.json", bad).expect_err("refused");
            assert!(why.starts_with("red-1.json "), "{why}");
        }
    }

    /// B228: wherever the reason of a stopped job is cut, a file name that stays whole is
    /// one that the caller can open.
    #[test]
    fn a_stopped_jobs_file_is_named_by_its_whole_path_or_not_at_all() {
        let found = Found {
            log: Log::Read(JobFaults {
                faults: Vec::new(),
                unread: vec![ci_faults::UnreadStep {
                    step: String::new(),
                    why: "odd".to_owned(),
                    end: Vec::new(),
                    whole: "odd\n".to_owned(),
                    cut: false,
                }],
            }),
            whole: vec![Whole::File {
                name: "red-1-2-1.log".to_owned(),
                kept: KeptOutput {
                    lines: 1,
                    left_out: 0,
                    cut: false,
                },
            }],
            steps: Vec::new(),
        };
        let logs = [("2".to_owned(), found)].into();
        let named: BTreeSet<bool> = (1..SHOWN_CHARS)
            .map(|long| {
                let lost = Check {
                    infra: Some("x".repeat(long)),
                    ..check("2", FAILED)
                };
                let red = round((1, HEAD), &[check("1", FAILED), lost], &logs, &[]);
                let short = red.short("/run/red-1.md");
                let names = short.matches("red-1-2-1.log").count();
                let paths = short.matches(" /run/red-1-2-1.log").count();
                assert_eq!(names, paths, "{short}");
                assert!(!red.full().contains("/run/"));
                names > 0
            })
            .collect();
        assert_eq!(named.len(), 2, "one is cut, and one is not");
    }

    #[test]
    fn an_output_that_was_not_kept_is_asked_for_again() {
        let checks = [check("1", FAILED)];
        let part = ci_faults::UnreadStep {
            step: String::new(),
            why: "odd".to_owned(),
            end: Vec::new(),
            whole: "odd\n".to_owned(),
            cut: false,
        };
        let found = |whole| Found {
            log: Log::Read(JobFaults {
                faults: Vec::new(),
                unread: vec![part.clone()],
            }),
            whole,
            steps: Vec::new(),
        };
        let read = |whole| {
            round(
                (1, HEAD),
                &checks,
                &[("1".to_owned(), found(whole))].into(),
                &[],
            )
        };
        let lost = read(vec![Whole::Lost]);
        assert_eq!(wanted(Some(&lost), &checks).count(), 1);
        for text in [lost.full(), lost.short("red-1.md")] {
            assert!(text.contains("- its whole output could not be written to a file"));
            assert!(text.contains("This list is not complete"), "{text}");
        }
        let kept = KeptOutput {
            lines: 1,
            left_out: 0,
            cut: false,
        };
        let name = "red-1-1-1.log".to_owned();
        let kept = read(vec![Whole::File { name, kept }]);
        assert_eq!(wanted(Some(&kept), &checks).count(), 0);
        let text = kept.write().expect("text");
        assert_eq!(RedRound::parse("red-1.json", &text), Ok(kept));
        // A record of before the files is still read.
        let older = read(Vec::new());
        let text = older.write().expect("text");
        let text = text.replace(",\n          \"whole\": null", "");
        assert!(!text.contains("whole"), "{text}");
        assert_eq!(RedRound::parse("red-1.json", &text), Ok(older));
    }
}
