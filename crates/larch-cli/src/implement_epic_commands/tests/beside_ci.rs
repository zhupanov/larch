//! `advance` beside CI under protocol 3 (#9738): the review starts at the push, the
//! owner is asked while CI runs, and one push repairs what both found.
#[cfg(test)]
mod beside_ci_tests {
    use super::super::{
        check,
        child_panel::child_panel_tests::{Child, TEXT, has},
        child_review::child_review_tests::{
            ITEM, Told, agreed, moves_away, repaired, repairs, request, second,
        },
        names,
    };
    use crate::implement_epic_commands::{
        AdvanceArgs, LoopRelocateArgs, Outcome, ReviewedArgs,
        advancing::{Ports, advance_at, asked, beside},
        binding::{Pace, epic_host},
        bindings::env,
        evidence_gate::TEST_DEMANDS,
        lasting, looping,
        posting::Unposted,
        recovering::RECOVERED,
        red_round,
        relocating::{relocate, set_test_break},
        review_first::dispatch::{Effects, LiveJob, NO_JOB, STARTED},
        reviewing::reviewed,
    };
    use crate::review_engine_commands::confirming;
    use larch_core::{
        implement_epic::{
            advance::Ending,
            ci::{Check, CheckState, Conclusion},
            ci_absence::{Evidence, Expected, Unshown},
            forge::{Branch, ChangeState, ForgeKind, Mergeability, Moved},
            handback::recording::{RecordLine, digest},
            ledger::loop_key,
            red_round::End,
        },
        review_engine::{
            call::{CallId, Duty},
            confirmed::{Confirmed, Demands, LeftToCi, Opinion},
            subject::{Assignment, Party, Place, Unit},
        },
    };
    use larch_test_support::{CallHook, FakePipeline, git};
    use std::{collections::BTreeSet, fs, path::Path, rc::Rc, sync::Arc};

    const ACCOUNT: &str = "## intended\nx\n## decisions\nx\n## rejected\nnone\n## weak spots\nnone\n## unchecked\nnone\n## evidence\nx\n## left\nthe docs\n";

    fn running(name: &str) -> Check {
        Check {
            state: CheckState::Running,
            ..check(name, Conclusion::Success)
        }
    }

    /// What CI shows at `head`, poll by poll. The last goes on.
    fn ci(child: &Child, head: &str, polls: Vec<Vec<Check>>) {
        let app = names(ForgeKind::GitHub).app;
        child.looped.world.forge.script_checks(app, head, polls);
    }

    /// The heads of the step's PRs, in order.
    fn heads(child: &Child) -> String {
        let more = child
            .others
            .iter()
            .map(|own| git(own, &["rev-parse", "HEAD"]));
        let all: Vec<String> = std::iter::once(child.head()).chain(more).collect();
        all.join(", ")
    }

    /// The owner hands `pr` back with `next`, and the session records it.
    fn handed(child: &Child, pr: &str, next: &str) {
        let dir = child.step_dir();
        if !dir.join("brief-own.md").exists() {
            fs::write(dir.join("brief-own.md"), "the brief").expect("brief");
        }
        let text = hand_back(child, pr, next);
        fs::write(dir.join("handback.md"), &text).expect("hand-back");
        beside::hand_over(&child.run, "s1", &dir, ACCOUNT).expect("handed over");
        let mut table = child.run.table().expect("table");
        table.steps[0].mr = pr.split(", ").map(str::to_owned).collect();
        table.steps[0].head = heads(child).split(", ").map(str::to_owned).collect();
        child.run.save_table(&table).expect("saved");
        recorded(&dir, &text, next);
    }

    fn hand_back(child: &Child, pr: &str, next: &str) -> String {
        format!(
            "step: s1\nverdict: more\nmr: {pr}\nhead: {}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: {next}\nleft: none\n",
            heads(child)
        )
    }

    fn recorded(dir: &Path, text: &str, next: &str) {
        let path = fs::canonicalize(dir.join("handback.md")).expect("path");
        let line = RecordLine {
            digest: digest(text.as_bytes()),
            path: path.display().to_string(),
            verdict: "more".to_owned(),
            when: jiff::Timestamp::now(),
            written: None,
        };
        fs::write(dir.join("recorded.tsv"), line.render()).expect("receipt");
        fs::write(dir.join("next-phase"), format!("{next}\n")).expect("phase");
    }

    /// An owner hands over no PR that only its hand-back names.
    #[test]
    fn a_hand_over_takes_no_pr_that_nothing_shows_to_be_the_steps() {
        for is_made in [false, true] {
            let child = Child::new();
            let pr = child.open(TEXT);
            child.served();
            if is_made {
                child.made(&child.own);
            }
            let dir = child.step_dir();
            fs::write(dir.join("brief-own.md"), "the brief").expect("brief");
            let text = hand_back(&child, &pr, "first review");
            fs::write(dir.join("handback.md"), text).expect("hand-back");
            let took = beside::hand_over(&child.run, "s1", &dir, ACCOUNT);
            assert_eq!(took.is_ok(), is_made, "{took:?}");
            let why = took.err().unwrap_or_default();
            assert_eq!(why.contains("is not shown to be step s1's"), !is_made);
        }
    }

    /// `advance`, each job of the review done when it is started.
    fn advance(child: &Child) -> Outcome {
        let start = |_: &Path, job: &str, _: &[String], _: u32| {
            let done = child.job();
            assert_eq!(done.code, 0, "{:?}", done.lines);
            Ok(format!("STARTED {job}"))
        };
        let effects = Effects {
            start: &start,
            ..NO_JOB
        };
        let args = AdvanceArgs {
            run: child.run.dir.clone(),
            step: "s1".to_owned(),
            job: "advance-1".to_owned(),
            drop: None,
        };
        let ports = Ports {
            root: Some("/larch"),
            effects: &effects,
            acting: &|_, _| Ok(Vec::new()),
        };
        advance_at(&args, &ports).expect("advance")
    }

    /// The value of `key` in the hand-back that `advance` wrote.
    fn came_to(child: &Child, key: &str) -> String {
        let done = advance(child);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        let text = fs::read_to_string(child.step_dir().join("handback.md")).expect("hand-back");
        let mark = format!("{key}: ");
        let value = text.lines().find_map(|line| line.strip_prefix(&mark));
        value
            .unwrap_or_else(|| panic!("no {key}: {text}"))
            .to_owned()
    }

    fn agrees(child: &Child) -> String {
        let verdict = came_to(child, "verdict");
        let text = fs::read_to_string(child.step_dir().join("handback.md")).expect("hand-back");
        assert_eq!(verdict, "agreed", "{text}");
        assert!(text.contains("verdict: agreed\n"), "{text}");
        text
    }

    fn finds_nothing(child: &Child) {
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
    }

    /// Acceptance 1 and 2: a clean review ends in the agreement once CI is green, by
    /// one call that wakes nobody.
    #[test]
    fn a_clean_review_is_agreed_once_ci_is_green() {
        let (child, pr) = Child::begun();
        finds_nothing(&child);
        let green = vec![check("test", Conclusion::Success)];
        let polls = vec![vec![running("test")], vec![running("test")], green];
        ci(&child, &child.head(), polls);
        handed(&child, &pr, "first review");
        agrees(&child);
        assert_eq!(child.machine.panel.reads().len(), 2);
    }

    /// CI that never starts is asked of the owner as a failed job, and its correction is
    /// checked as the repair of one.
    fn unstarted(is_late: bool) {
        let (child, pr) = Child::begun();
        finds_nothing(&child);
        let (app, head) = (names(ForgeKind::GitHub).app, child.head());
        let applies = Evidence {
            head: String::new(),
            target: String::new(),
            unshown: Unshown::default(),
            present: BTreeSet::new(),
            expected: Expected::Checks("the workflow ci.yml applies".to_owned()),
        };
        let mut state = child.looped.world.forge.state();
        state.checks.clear();
        state.requires_checks.insert(app.to_owned(), false);
        let settings = state.settings.get_mut(app).expect("settings");
        settings.merge_without_checks = true;
        state.ci_evidence.insert(pr.clone(), applies);
        drop(state);
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        assert_eq!(next, format!("first review: CI never started {pr}"));

        while has(&child.first(), "STARTED ") {
            assert_eq!(child.job().code, 0);
        }
        let repair = request(&child.first());
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains("## job CI never started"), "{text}");
        assert!(text.contains(&format!("it failed at {head}")), "{text}");
        // Late and green there, it is no fault any more.
        let green = vec![vec![check("test", Conclusion::Success)]];
        if is_late {
            ci(&child, &head, green);
            handed(&child, &pr, "first review");
            agrees(&child);
            return;
        }
        let now = child.pushes(&pr, "fn login() { keep_both() }\n");
        let answer = repaired("job CI never started", &now);
        child.answers(&repair.id, &answer).expect("taken");
        child.says(
            "codex",
            &format!("heads: {now}\n## job CI never started. done: it is\nnew: 0"),
        );
        ci(&child, &now, green);
        handed(&child, &pr, "round 1 check");
        agrees(&child);
    }

    #[test]
    fn ci_that_never_starts_is_repaired_as_a_job() {
        unstarted(false);
    }

    #[test]
    fn ci_that_starts_late_and_green_needs_no_repair() {
        unstarted(true);
    }

    /// Behavior 7: the owner is asked while CI still runs. A red that came before is
    /// repaired by the same push, and the step then goes on to its agreement.
    #[test]
    fn a_red_and_a_finding_take_one_push() {
        let (child, pr) = Child::begun();
        let head = child.head();
        child.found();
        ci(&child, &head, vec![vec![running("test")]]);
        let slow = "slow 7 ci/test 400 100 u/test";
        fs::write(child.step_dir().join("advance-slow.md"), slow).expect("slow");
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");

        let app = names(ForgeKind::GitHub).app;
        let forge = &child.looped.world.forge;
        forge.script_checks(app, &head, vec![vec![check("test", Conclusion::Failure)]]);
        let seen = || {
            let prs = [(pr.clone(), child.head())];
            beside::asks(&child.run, "s1", &prs, &NO_JOB).expect("asks")
        };
        let lines = seen();
        assert!(
            lines[0].starts_with("ci ") && lines[0].contains("failed"),
            "{lines:?}"
        );
        // The red joins what the review asks.
        let repair = request(&child.first());
        assert_ne!(repair.id, id);
        let asks = format!("review request {}", repair.id);
        assert!(lines.contains(&asks), "{lines:?}");
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains(ITEM) && text.contains("job "), "{text}");
        let job = text.lines().find_map(|it| it.strip_prefix("## job "));
        let job = job.and_then(|it| it.split(". ").next()).expect("the job");
        let job = format!("job {job}");

        let now = child.pushes(&pr, "fn login() { keep_both() }\n");
        let both = repaired(ITEM, &now) + &repaired(&job, &now);
        child.answers(&repair.id, &both).expect("taken");
        child.says(
            "codex",
            &format!("heads: {now}\n## {ITEM}. done: it is\n## {job}. done: it is\nnew: 0"),
        );
        ci(&child, &now, vec![vec![check("test", Conclusion::Success)]]);
        handed(&child, &pr, "round 1 check");
        let text = agrees(&child);
        let kept = fs::read_to_string(child.step_dir().join("note-2.md")).expect("slow");
        assert!(kept.contains(slow), "{kept}");
        let filled = "rounds: 2\nblocking: 1\nother: 0\n";
        assert!(text.contains(filled), "{text}");
        assert!(text.contains("reviewers: 1 child-"), "{text}");
        assert_eq!(child.machine.panel.reads().len(), 5);
    }

    /// Two failed jobs whose names look like a key are two to repair.
    #[test]
    fn two_jobs_named_like_a_key_are_asked_for_each() {
        let (child, pr) = Child::begun();
        finds_nothing(&child);
        let red = ["linux", "windows"]
            .map(|it| check(&format!("task-integration-tests-{it}"), Conclusion::Failure));
        ci(&child, &child.head(), vec![red.to_vec()]);
        handed(&child, &pr, "first review");
        came_to(&child, "next");
        let asked = fs::read_to_string(request(&child.first()).evidence).expect("the request");
        let jobs = asked.lines().filter_map(|it| it.strip_prefix("## job "));
        let jobs: BTreeSet<&str> = jobs.filter_map(|it| it.split(". ").next()).collect();
        assert_eq!(jobs.len(), 2, "{asked}");
        assert!(!asked.contains("integration-tests"), "{asked}");
    }

    /// The red CI of a private finding's repair goes on to its owner by the file here. It is
    /// posted nowhere, and nobody is asked to post it.
    #[test]
    fn a_red_of_a_private_repair_stays_here() {
        for told in [Told::File, Told::Public] {
            let (child, pr) = Child::begun();
            repairs(&child, told);
            let head = child.head();
            finds_nothing(&child);
            let red = vec![check("test", Conclusion::Failure)];
            ci(&child, &head, vec![red]);
            handed(&child, &pr, "first review");
            let next = came_to(&child, "next");
            assert!(next.starts_with("round 1 fix: repair-1-"), "{next}");
            let state = child.looped.world.forge.state();
            let posted = state.changes[&pr].comments.iter();
            let posted = posted.filter(|it| it.body.contains("ci/test")).count();
            drop(state);
            assert_eq!(posted > 0, told == Told::Public, "{told:?}: {posted}");
        }
    }

    /// Acceptance 1: an owner that is lost after its push, and one after its repair,
    /// leave their successor the very request, and no call is made again.
    #[test]
    fn a_successor_goes_on_with_the_same_request() {
        let (child, pr) = Child::begun();
        let head = child.head();
        child.found();
        ci(&child, &head, vec![vec![running("test")]]);
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");
        let succeeds = |n: u32| {
            let brief = child.step_dir().join(format!("brief-own-{n}.md"));
            fs::write(brief, "the brief").expect("brief");
            let asks = request(&child.first());
            let looks = beside::asks(&child.run, "s1", &[(pr.clone(), child.head())], &NO_JOB);
            let own = format!("review request {}", asks.id);
            assert!(looks.expect("asks").contains(&own));
            asks
        };
        let repair = succeeds(2);
        assert_eq!(repair.id, id);

        // It has pushed, and said nothing yet.
        let now = child.pushes(&pr, "fn login() { keep_both() }\n");
        ci(&child, &now, vec![vec![check("test", Conclusion::Success)]]);
        assert_eq!(succeeds(3).id, repair.id);
        let answer = repaired(ITEM, &now);
        child.answers(&repair.id, &answer).expect("taken");
        child.says(
            "codex",
            &format!("heads: {now}\n## {ITEM}. done: it is\nnew: 0"),
        );
        handed(&child, &pr, "round 1 check");
        agrees(&child);
        assert_eq!(child.machine.panel.reads().len(), 5);
    }

    /// A conflict with the target is asked for as any repair, though the review found
    /// nothing.
    #[test]
    fn a_conflict_is_a_repair_of_the_review() {
        let (child, pr) = Child::begun();
        finds_nothing(&child);
        let mut state = child.looped.world.forge.state();
        state.changes.get_mut(&pr).expect("pr").mergeable = Mergeability::Conflict;
        let main = Branch {
            head: "e".repeat(40),
            protected: false,
            default: true,
        };
        let app = names(ForgeKind::GitHub).app;
        state.branches.insert(format!("{app}:main"), main);
        drop(state);
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        assert!(next.starts_with("round 1 fix: repair-1-"), "{next}");
        let owed = fs::read_to_string(child.step_dir().join("owed-1.json")).expect("owed");
        let due: serde_json::Value = serde_json::from_str(&owed).expect("due");
        assert_eq!(due["cause"], "repair");
        let evidence = due["evidence"][0].as_str().expect("evidence");
        let text = fs::read_to_string(evidence).expect("the request");
        assert!(
            text.contains("## conflict ") && text.contains("merge-target"),
            "{text}"
        );
    }

    /// The operator cancels while CI is read: its red is posted nowhere.
    #[test]
    fn a_red_after_a_cancellation_is_not_posted() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (child, pr) = Child::begun_on(kind);
            finds_nothing(&child);
            let red = vec![check("test", Conclusion::Failure)];
            let (app, head) = (names(kind).app, child.head());
            let forge = &child.looped.world.forge;
            forge.script_checks(app, &head, vec![vec![running("test")], red]);
            if kind == ForgeKind::GitLab {
                let pipeline = FakePipeline {
                    change: pr.clone(),
                    project: app.to_owned(),
                    sha: Some(head),
                    ..FakePipeline::default()
                };
                forge.set_head_pipeline(&pr, "95", pipeline);
            }
            handed(&child, &pr, "first review");
            let (run, seen) = (child.run.clone(), forge.clone());
            let (tells, before) = std::sync::mpsc::channel();
            let cancels = move || {
                for mark in ["cancelled", "draining"] {
                    run.write(mark, "\n").expect(mark);
                }
                tells.send(seen.state().calls.clone()).expect("told");
            };
            let hook = CallHook(Box::new(cancels));
            forge.state().before.insert("gating_ci".to_owned(), hook);
            let lines = advance(&child).lines;
            assert!(lines.iter().any(|it| it.contains("drains")), "{lines:?}");
            let calls = forge.state().calls.clone();
            assert_eq!(calls, before.try_recv().expect("CI was read"));
            let round = child.step_dir().join("findings-1.md");
            assert!(!round.exists());
        }
    }

    /// While a job of the review works, `advance` leaves it alone, and an owner's look
    /// starts none.
    #[test]
    fn a_job_at_work_is_waited_for() {
        let (child, pr) = Child::begun();
        assert!(beside::is_review("first-1-2") && !beside::is_review("ci-first-1"));
        let job = LiveJob {
            name: "first-1-1".to_owned(),
            verb: None,
        };
        let started = child.jobs.borrow().len();
        let lines = beside::asks(
            &child.run,
            "s1",
            &[(pr, child.head())],
            &Effects {
                live: &|_| Ok(vec![job.clone()]),
                ..NO_JOB
            },
        );
        let last = lines.expect("asks").pop().expect("a line");
        assert!(last.starts_with("review asks nothing: "), "{last}");
        assert_eq!(child.jobs.borrow().len(), started);
        assert!(!has(&child.first(), "request "));
    }

    /// An owner's look at a review that is due starts no job and puts none on record
    /// (#10654).
    #[test]
    fn a_look_records_no_start() {
        let child = Child::new();
        child.first();
        let record = child.step_dir().join(STARTED);
        let look = || beside::asks(&child.run, "s1", &[], &NO_JOB).expect("asks");
        let kept = "first-1-8\n";
        fs::write(&record, kept).expect("record");
        look();
        assert_eq!(fs::read_to_string(&record).expect("record"), kept);
        fs::remove_file(&record).expect("remove");
        look();
        assert!(!record.exists());
    }

    /// A rerun begins between two looks: CI is asked again, and its end counts.
    #[test]
    fn a_red_that_is_gone_at_the_next_look_has_ci_asked_again() {
        let (child, pr) = Child::begun();
        let head = child.head();
        finds_nothing(&child);
        let failing = check("test", Conclusion::Failure);
        ci(&child, &head, vec![vec![failing.clone()]]);
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");
        let left = "## job ci/test. left: target: main has the same failure\n";
        child.answers(id, left).expect("taken");
        let green = check("test", Conclusion::Success);
        ci(&child, &head, vec![vec![failing], vec![green]]);
        handed(&child, &pr, "round 1 check");
        let own = child.step_dir().join("red-2.json");
        agrees(&child);
        assert!(!own.exists());
    }

    /// A red that the owner left holds the agreement up, a rerun with another failure is
    /// asked for by itself, and one that is green ends the step without a new review.
    #[test]
    fn a_red_that_was_left_is_no_agreement() {
        let (child, pr) = Child::begun();
        let head = child.head();
        finds_nothing(&child);
        // A GitHub status has its context in its id.
        let failing = Check {
            job: "status-integration tests".to_owned(),
            ..check("test", Conclusion::Failure)
        };
        ci(&child, &head, vec![vec![failing.clone()]]);
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");
        let left = "## job ci/test. left: target: main has the same failure\n";
        child.answers(id, left).expect("taken");
        handed(&child, &pr, "round 1 check");
        let why = came_to(&child, "escalate");
        assert!(
            why.starts_with(&format!("infra red-ci {pr} at {head}")),
            "{why}"
        );
        assert!(
            why.contains("merge the target into the PR's branch"),
            "{why}"
        );

        // Green in between, and red again under the same id and page.
        let prs = [(pr.clone(), head.clone())];
        let green = Check {
            state: CheckState::Done(Conclusion::Success),
            ..failing.clone()
        };
        ci(&child, &head, vec![vec![green]]);
        let lines = beside::asks(&child.run, "s1", &prs, &NO_JOB).expect("the owner's look");
        assert_eq!(lines, ["review asks nothing: agreed round 1"]);
        ci(&child, &head, vec![vec![failing]]);
        handed(&child, &pr, "round 1 check");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a new repair");
        child.answers(id, left).expect("taken");

        let rerun = Check {
            job: "docs-2".to_owned(),
            ..check("docs", Conclusion::Failure)
        };
        ci(&child, &head, vec![vec![rerun]]);
        handed(&child, &pr, "round 1 check");
        let next = came_to(&child, "next");
        assert!(next.starts_with("round 1 fix: "), "{next}");
        let asked = request(&child.first());
        let text = fs::read_to_string(asked.evidence).expect("the request");
        assert!(
            text.contains("job ci/docs") && !text.contains("job ci/test"),
            "{text}"
        );

        ci(
            &child,
            &head,
            vec![vec![check("docs", Conclusion::Success)]],
        );
        handed(&child, &pr, "round 1 check");
        agrees(&child);
        assert_eq!(child.machine.panel.reads().len(), 2);
    }

    /// A post of the review that got no answer is settled by larch, in whatever words the
    /// command tells of it.
    #[test]
    fn a_post_without_an_answer_is_asked_about() {
        let question = "Whether x/app!9 holds step a's remainder-1.md is unknown: posting it ended with no answer, sha256 0, send 1, account 1";
        let pending = Unposted::Pending(question.to_owned());
        let told = Ending::Escalate(format!("question {question}"));
        for why in [
            question.to_owned(),
            pending.to_string(),
            format!("blocked {pending}"),
            format!("pending x/app!9 remainder-1.md {question}"),
        ] {
            assert_eq!(asked(&why).as_ref(), Some(&told), "{why}");
        }
        assert_eq!(asked("blocked its review can't be read"), None);
    }

    /// What CI shows an owner before a push: only a job that runs holds the push, and a
    /// slow one is for the next check.
    #[test]
    fn an_owner_sees_what_ended_in_its_turn() {
        let (child, pr) = Child::begun();
        let head = child.head();
        let seen = |checks: Vec<Check>| {
            ci(&child, &head, vec![checks]);
            let prs = [(pr.clone(), head.clone())];
            let lines = beside::asks(&child.run, "s1", &prs, &NO_JOB).expect("asks");
            lines[0].clone()
        };
        let of = |name: &str, state| Check {
            state,
            ..check(name, Conclusion::Success)
        };
        let failed = || check("test", Conclusion::Failure);
        let line = seen(vec![failed(), running("docs")]);
        assert!(line.contains("push nothing before"), "{line}");
        let first = red_round::read(&child.step_dir(), 1).expect("read");
        let mut first = first.expect("a round");
        assert_eq!(first.still_to_end(), "ci/docs");
        // An optional job that still runs holds no push once the round waits for none.
        first.end = End::Limit;
        let file = child.step_dir().join("red-1.json");
        fs::write(&file, first.write().expect("text")).expect("ended");
        let line = seen(vec![failed(), running("docs")]);
        assert!(line.contains("ci/test failed: "), "{line}");
        assert!(!line.contains("push nothing"), "{line}");
        let line = seen(vec![of("docs", CheckState::Missing)]);
        assert!(line.contains("ci/docs waits for an approval"), "{line}");
        let infra = Check {
            infra: Some("runner lost".to_owned()),
            ..failed()
        };
        let line = seen(vec![infra]);
        assert!(line.contains("for the infrastructure"), "{line}");
        let line = seen(vec![failed(), of("docs", CheckState::Missing)]);
        assert!(line.contains("ci/test failed: "), "{line}");
        // The answer came before the push.
        let file = child.step_dir().join("red-1.json");
        let mut red = red_round::read(&child.step_dir(), 1).expect("read");
        let red = red.as_mut().expect("a round");
        red.repair_at("later");
        fs::write(file, red.write().expect("text")).expect("answered");
        let line = seen(vec![failed()]);
        assert!(
            line.ends_with("round 1 is answered: push its repair, later"),
            "{line}"
        );

        let slow = Check {
            completed: Some(4000),
            ..check("slow", Conclusion::Success)
        };
        let app = names(ForgeKind::GitHub).app.to_owned();
        let base = std::collections::BTreeMap::from([("ci/slow".to_owned(), 10)]);
        (child.looped.world.forge.state().durations).insert(app, base);
        seen(vec![slow]);
        let kept = fs::read_to_string(child.step_dir().join("advance-slow.md")).expect("slow");
        assert!(kept.starts_with("slow slow-1 ci/slow 4000 10 "), "{kept}");
    }

    /// The owner reads why a job of the review failed.
    #[test]
    fn a_failed_job_says_why() {
        let (child, pr) = Child::begun();
        let jobs = child.step_dir().join("bgjob");
        fs::create_dir_all(&jobs).expect("folder");
        for (end, text) in [
            ("result.env", "BGJOB_RC=1\n"),
            ("stderr.log", "the disk is full\n"),
        ] {
            fs::write(jobs.join(format!("first-1-1.{end}")), text).expect("job");
        }
        ci(&child, &child.head(), vec![vec![running("test")]]);
        handed(&child, &pr, "first review");
        advance(&child);
        let told: String = fs::read_dir(child.step_dir())
            .expect("the step")
            .filter_map(|one| fs::read_to_string(one.expect("a file").path()).ok())
            .collect();
        assert!(told.contains("the disk is full"), "nothing says why");
    }

    /// One PR of the step is merged, and the other's repair goes on to the agreement.
    #[test]
    fn a_merged_pr_holds_up_no_other() {
        let (child, prs, there) = second();
        let green = || vec![vec![check("test", Conclusion::Success)]];
        ci(&child, &there, green());
        ci(
            &child,
            &child.head(),
            vec![vec![check("test", Conclusion::Failure)]],
        );
        let both = prs.join(", ");
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &format!("{},{there}", child.head()));
        }
        handed(&child, &both, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");
        let mut state = child.looped.world.forge.state();
        state.changes.get_mut(&prs[1]).expect("pr").state = ChangeState::Merged;
        drop(state);

        let now = child.pushes(&prs[0], "fn login() { keep_both() }\n");
        ci(&child, &now, green());
        child
            .answers(id, &repaired("job ci/test", &now))
            .expect("taken");
        child.says(
            "codex",
            &format!("heads: {now},{there}\n## job ci/test. done: it is\nnew: 0"),
        );
        handed(&child, &both, "round 1 check");
        agrees(&child);
    }

    /// The repository of `child`'s step becomes `new/r`, and its stopped loop goes along.
    fn relocated(child: &mut Child) {
        let project = child
            .looped
            .epic
            .split_once('#')
            .map(|(project, _)| project);
        // A GitLab epic is a group's, and keeps its name.
        let given = project.is_none().then(|| names(ForgeKind::GitLab).app);
        let from = project.or(given).expect("a repository").to_owned();
        let run = child.run.dir.clone();
        // The loop itself is of protocol 2.
        fs::write(run.join("protocol"), "2\n").expect("protocol");
        let looped = Rc::get_mut(&mut child.looped).expect("its only owner");
        let settled = format!("{}\t-\tnothing runs\n", child.run.session().1);
        fs::write(looped.dir().join(RECOVERED), settled).expect("settled");
        {
            let now = |name: &String| name.replacen(&from, "new/r", 1);
            let mut state = looped.world.forge.state();
            let moved = Moved {
                from: from.clone(),
                id: Some(7),
                to: Some("new/r".to_owned()),
            };
            state.moved_projects.insert(from.clone(), moved);
            macro_rules! renamed {
                ($($field:ident),*) => {$(
                    let all = std::mem::take(&mut state.$field);
                    state.$field = all.into_iter().map(|(name, it)| (now(&name), it)).collect();
                )*};
            }
            renamed!(
                issues,
                changes,
                checks,
                settings,
                branches,
                requires_checks,
                sources
            );
            renamed!(merge_bases, contents, parents);
            for change in state.changes.values_mut() {
                change.project = now(&change.project);
                change.source_project = change.source_project.as_ref().map(now);
            }
        }
        // Its driver is gone. The relocation ends the session.
        let locks = looping::epic_locks(looped.epic, &env).expect("locks");
        fs::remove_file(locks.looping).expect("the driver's lock");
        let args = LoopRelocateArgs {
            dir: looped.dir(),
            from: given.map(str::to_owned),
            to: "new/r".to_owned(),
            dry_run: false,
        };
        if given.is_some() {
            // Any larch can read this epic, so its session is ended before.
            let file = args.dir.join("sessions.tsv");
            let text = fs::read_to_string(&file).expect("ledger");
            let (rest, row) = text.trim_end().rsplit_once('\n').expect("a row");
            let mut cells: Vec<&str> = row.split('\t').collect();
            assert_eq!(cells[5], "-");
            cells[5] = "broken";
            fs::write(&file, format!("{rest}\n{}\n", cells.join("\t"))).expect("ended");
        }
        // Broken off after any of its writes, it goes on from there.
        for writes in 1.. {
            set_test_break(Some(writes));
            let done = relocate(&args, &Pace::fake(0));
            set_test_break(None);
            let Err(why) = done else { break };
            assert_eq!(why, "broken off", "after {writes}");
        }
        looped.epic = Box::leak(child.run.epic().into_boxed_str());
        assert_eq!(looped.epic.starts_with("new/r#"), given.is_none());
        fs::write(run.join("protocol"), "3\n").expect("protocol");
    }

    /// Whether the review lets `pr` land at the child's head.
    fn gate(child: &Child, pr: &str) -> Outcome {
        reviewed(&ReviewedArgs {
            run: child.run.dir.clone(),
            step: "s1".to_owned(),
            prs: vec![pr.to_owned()],
            heads: vec![child.head()],
            merged: Vec::new(),
            fetch: true,
        })
        .expect("judged")
    }

    /// B710 of #10465: the records of a review name its epic and its PR, and each other
    /// by their digests. A step that is agreed lands after `loop-relocate` too.
    #[test]
    fn an_agreed_step_lands_under_the_new_name() {
        let (mut child, pr) = Child::begun();
        let head = child.head();
        finds_nothing(&child);
        ci(
            &child,
            &head,
            vec![vec![check("test", Conclusion::Failure)]],
        );
        handed(&child, &pr, "first review");
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");
        let left = "## job ci/test. left: target: main has the same failure\n";
        child.answers(id, left).expect("taken");
        ci(
            &child,
            &head,
            vec![vec![check("test", Conclusion::Success)]],
        );
        handed(&child, &pr, "round 1 check");
        agrees(&child);
        // The reviewer confirmed what the repository demands.
        let demands = |child: &Child, pr: &str| Demands {
            lists: vec![("demanded.json".to_owned(), Some("one".to_owned()))],
            words: Vec::new(),
            left: vec![LeftToCi {
                of: pr.to_owned(),
                check: "`make test`".to_owned(),
                by: "test".to_owned(),
                why: "the machine is busy".to_owned(),
            }],
            repaired: Vec::new(),
            revisions: child.fixed().revisions(),
        };
        let demanded = demands(&child, &pr);
        let place = Place {
            subject: child.run.epic(),
            unit: Unit::Child {
                step: "s1".to_owned(),
            },
            round: 1,
        };
        let word = Confirmed {
            demands: demanded.digest().expect("digest"),
            revisions: demanded.revisions.clone(),
            lists: Opinion {
                holds: true,
                why: "AGENTS.md:1".to_owned(),
            },
            words: Vec::new(),
            call: CallId {
                place: place.clone(),
                reviewer: Party::new("child-generic").expect("party"),
                stands_for: None,
                assignment: Assignment::whole(),
                duty: Duty::Confirm,
                part: 1,
                attempt: 1,
            },
        };
        let dir = child.step_dir();
        confirming::keep_demands(&dir, &place, &demanded).expect("kept");
        confirming::keep_confirmed(&dir, &word).expect("kept");
        TEST_DEMANDS.set(Some(Arc::new(move |_| Ok(demanded.clone()))));
        let before = gate(&child, &pr);
        assert_eq!(before.code, 0, "{:?}", before.lines);
        relocated(&mut child);
        let pr = pr.replace("a/app", "new/r");
        let demanded = demands(&child, &pr);
        TEST_DEMANDS.set(Some(Arc::new(move |_| Ok(demanded.clone()))));
        let after = gate(&child, &pr);
        TEST_DEMANDS.set(None);
        assert_eq!(after.code, 0, "{:?}", after.lines);
    }

    /// As above, where the voices had answered, and the round wasn't told yet: their
    /// answers count, and nobody is asked anew.
    #[test]
    fn the_voices_answers_count_under_the_new_name() {
        let (mut child, _) = Child::begun();
        child.found();
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let sorted = child.step_dir().join("review-1/sorted.json");
        fs::remove_file(&sorted).expect("what became of the claims");
        fs::remove_file(sorted.with_file_name("settlement.json")).expect("their settlement");
        let asked = child.machine.panel.reads().len();
        relocated(&mut child);
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        assert!(sorted.exists(), "{:?}", job.lines);
        assert_eq!(child.machine.panel.reads().len(), asked);
    }

    /// As above, of a settled review that came back from its PR: the plan names claims that
    /// aren't posted.
    #[test]
    fn a_review_that_came_back_goes_on_under_the_new_name() {
        let (mut child, _) = Child::begun();
        child.found();
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        moves_away(&child);
        request(&child.first());
        let pending = child.step_dir().join("review-1/claims.json");
        assert!(!pending.exists(), "it came back too");
        relocated(&mut child);
        request(&child.first());
    }

    /// As above, of an agreed review that only this machine has whole, and whose folder is
    /// lost after the move.
    #[test]
    fn a_kept_review_comes_back_under_the_new_name() {
        for (kind, is_late) in [
            (ForgeKind::GitHub, false),
            (ForgeKind::GitHub, true),
            (ForgeKind::GitLab, false),
        ] {
            let (mut child, pr) = Child::begun_on(kind);
            let epic = child.looped.epic;
            let key = loop_key(&epic_host(epic).expect("its host"), epic);
            lasting::begin(&child.looped.dir(), &key).expect("a lasting place");
            assert!(lasting::of(&child.run).is_some_and(|it| it.is_dir()));
            if !is_late {
                repairs(&child, Told::File);
            }
            child.found();
            assert_eq!(child.job().code, 0);
            let repair = request(&child.first());
            if is_late {
                // Its PR has the whole of what came before, by the old name.
                repairs(&child, Told::File);
            }
            let now = child.pushes(&pr, "fn login() { keep_both() }\n");
            (child.answers(&repair.id, &repaired(ITEM, &now))).expect("taken");
            child.checked(&now, ITEM);
            agreed(&child.first(), 2);
            relocated(&mut child);
            moves_away(&child);
            let asked = child.machine.panel.reads().len();
            agreed(&child.first(), 2);
            assert_eq!(child.machine.panel.reads().len(), asked);
        }
    }

    /// As above, of a review that isn't at its end: the repair is checked under the new
    /// name, by what the records say was raised and answered under the old one.
    #[test]
    fn a_review_goes_on_under_the_new_name() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            goes_on(kind);
        }
    }

    fn goes_on(kind: ForgeKind) {
        let app = names(kind).app;
        let (mut child, pr) = Child::begun_on(kind);
        child.found();
        handed(&child, &pr, "first review");
        let green = vec![vec![check("test", Conclusion::Success)]];
        let forge = &child.looped.world.forge;
        forge.script_checks(app, &child.head(), green.clone());
        let next = came_to(&child, "next");
        let id = next.strip_prefix("round 1 fix: ").expect("a repair");
        let now = child.pushes(&pr, "fn login() { keep_both() }\n");
        child.answers(id, &repaired(ITEM, &now)).expect("taken");

        relocated(&mut child);
        let pr = pr.replace(app, "new/r");
        child.says(
            "codex",
            &format!("heads: {now}\n## {ITEM}. done: it is\nnew: 0"),
        );
        let forge = &child.looped.world.forge;
        forge.script_checks("new/r", &now, green);
        handed(&child, &pr, "round 1 check");
        let text = agrees(&child);
        assert!(text.contains("rounds: 2\nblocking: 1\n"), "{text}");
        let landed = gate(&child, &pr);
        assert_eq!(landed.code, 0, "{:?}", landed.lines);
    }
}
