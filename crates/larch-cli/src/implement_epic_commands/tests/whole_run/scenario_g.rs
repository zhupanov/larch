//! Scenario g, owners in trouble (#9210 rule 5g), on both fake forges. g1's
//! owner goes quiet past its deadline: `watch`, on a clock past it, prints
//! `late`, the session asks it to stop by message and gives it ten minutes,
//! and it hands back `more` with `next: first review`; a successor started
//! `--why stale` goes on from that phase and lands the step. g2's owner's
//! Agent call returns with no hand-back file but a reply in the hand-back's
//! form, which `record --reply` records. g3's owner is late twice: its
//! step's jobs are stopped and a question asks the operator to stop it, but
//! it starts another job and gets no record. Session 1 ends `blocked` and
//! gives g3 up, and its end-of-session sweep stops that job. The operator's
//! answer through `loop-answer` frees g3 in session 2, where a successor
//! lands it and the loop ends `done`.
//! The loop starts on the epic's bare number, resolved through the
//! checkout's `[larch-epics]` table (rule 9).
use super::{
    super::{
        super::{bindings::bgjob_registry_root, watching::EXIT_LATE},
        left_jobs::left_jobs_tests::{Left, leave},
        names,
    },
    harness::{Harness, input},
    play::{Counts, Owner, Session},
    served::serve,
};
use larch_core::implement_epic::{
    forge::{ChildStatus, ForgeKind},
    table::{Step, StepKind},
};
use std::{collections::BTreeMap, fs, path::Path};

/// `watch` on a clock an hour further on each time until an owner is late:
/// the step and its log's last line. An owner that showed progress since
/// its deadline was set is renewed first, so it is late on a later look.
fn late(session: &Session) -> (String, String) {
    for hours in 1..=3 {
        let watched = session
            .harness
            .watch_ahead(Path::new(&session.run), hours * 3600);
        if watched.code == EXIT_LATE {
            let line = watched.lines[0].strip_prefix("late ").expect("late");
            let (step, log) = line.split_once(' ').expect("late line");
            return (step.to_owned(), log.to_owned());
        }
        assert_eq!(watched.lines, ["watch: waiting"], "{}", watched.code);
    }
    panic!("no owner was late");
}

/// g1: its owner opens its PR, waits on its pipeline as the job `green-1`
/// and goes quiet; asked to stop, it hands back `more` for the first
/// review, and `record` stops the job it left. A successor lands the step.
fn late_owner(session: &Session, issue: &str, pr: &str) {
    session.start_owner("g1");
    let owner = Owner {
        session,
        step: "g1",
        pr,
    };
    let head = owner.implement(issue);
    // `bgjob start --step green-1 --tmpdir <step dir>`, then `wait`: the
    // owner's context line at the job's first wait, and the job runs on.
    let _left = leave(&session.step_dir("g1"), &bgjob_registry_root(), "green-1");
    let waited = owner.verb("wait", &["--job", "green-1"]);
    assert!(waited[0].starts_with("context "), "{waited:?}");
    assert!(
        waited.iter().any(|line| line == "BGJOB_STATUS=WAIT"),
        "{waited:?}"
    );
    let (step, log) = late(session);
    assert_eq!(step, "g1");
    assert!(log.contains(" pipeline: green "), "{log}");
    // `SendMessage` to `g1 own`: stop, past your deadline. Ten minutes more.
    session.verb("deadline", &["--step", "g1", "--minutes", "10"]);
    owner.log("note", "stopped: past my deadline, asked to stop");
    fs::write(
        session.step_dir("g1").join("handback.md"),
        format!(
            "step: g1\nverdict: more\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: the first review and the landing\n"
        ),
    )
    .expect("hand-back");
    let recorded = session.record_handback("g1");
    assert!(recorded.contains(&"next more".to_owned()), "{recorded:?}");
    assert_eq!(
        recorded.last().map(String::as_str),
        Some("stopped g1 green-1"),
        "the job left running is stopped at the hand-back"
    );
    let log = fs::read_to_string(session.step_dir("g1").join("log.md")).expect("log");
    assert!(
        log.contains(" note: stopped green-1: left running at the hand-back"),
        "{log}"
    );
    assert_eq!(session.start_successor("g1", "stale"), "g1 own 2");
    let brief = fs::read_to_string(session.step_dir("g1").join("brief-own-2.md")).expect("brief");
    assert!(
        brief.contains(&format!(
            "handed back more with the implementation done, before the first review: PR {pr} at {head} is ready"
        )),
        "{brief}"
    );
    let reviewers = owner.first_review_clean(&head);
    owner.land(&head, &Counts::clean(reviewers));
    let recorded = session.record_handback("g1");
    assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
}

/// g2: its owner lands it, and its Agent call returns with the hand-back as
/// its reply and no file.
fn replied(session: &Session, issue: &str, pr: &str) {
    session.start_owner("g2");
    let owner = Owner {
        session,
        step: "g2",
        pr,
    };
    let head = owner.implement(issue);
    let reviewers = owner.first_review_clean(&head);
    owner.land(&head, &Counts::clean(reviewers));
    let file = session.step_dir("g2").join("handback.md");
    let reply = fs::read_to_string(&file).expect("hand-back");
    fs::remove_file(&file).expect("no file");
    let recorded = session.record_reply("g2", &reply);
    assert_eq!(recorded[0], "form g2 merged", "{recorded:?}");
    assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
}

/// The question that holds g3 once its owner is late again.
const STOP_G3: &str = "g3 own is late again: stop g3 own and say when it has stopped";

/// g3, late twice: past its first deadline it is asked to stop, and past
/// the second its step's jobs are stopped and a question asks the operator
/// to stop its owner. The owner, not yet stopped, starts another job,
/// `green-4`, which only the end-of-session sweep can stop. Its head, the
/// question's ref and that job.
fn late_twice(session: &Session, issue: &str, pr: &str) -> (String, String, Left) {
    session.start_owner("g3");
    let owner = Owner {
        session,
        step: "g3",
        pr,
    };
    let head = owner.implement(issue);
    let (registry, dir) = (bgjob_registry_root(), session.step_dir("g3"));
    let _first = leave(&dir, &registry, "green-3");
    assert_eq!(late(session).0, "g3");
    session.verb("deadline", &["--step", "g3", "--minutes", "10"]);
    assert_eq!(late(session).0, "g3", "late again with no hand-back");
    session.verb(
        "anomaly",
        &[
            "--what",
            "g3 own was late again with no hand-back",
            "--where",
            "watch",
            "--instead",
            "stopped its jobs and asked the operator to stop it",
        ],
    );
    assert_eq!(
        session.verb("stop-jobs", &["--step", "g3"]),
        ["stopped g3 green-3"]
    );
    let added = session.verb(
        "waiting-add",
        &["--kind", "question", "--holds", "g3", "--why", STOP_G3],
    );
    let question = added[0]
        .strip_prefix("waiting ")
        .and_then(|rest| rest.strip_suffix(" added"))
        .unwrap_or_else(|| panic!("{added:?}"))
        .to_owned();
    session.checkpoint();
    let left = leave(&dir, &registry, "green-4");
    (head, question, left)
}

/// Session 2: the operator's answer that g3's owner has stopped, written
/// into g3's note and its question settled; a successor started `--why
/// stale` lands g3 at `head`, and the session ends `done`.
fn session_two(harness: &Harness, question: &str, answer: &str, head: &str, pr: &str) {
    let started = harness.loop_start(None).expect("second loop-start");
    assert!(started.contains(&"session\t2".to_owned()), "{started:?}");
    let (run, brief) = harness.start_session(2);
    let answers = fs::read_to_string(input(&brief, "Operator answers")).expect("answers");
    assert!(answers.contains(answer), "{answers}");
    let session = Session { harness, run };
    // The driver records an agent's report and the operator's words apart.
    let loop_dir = harness.loop_dir().display().to_string();
    harness.operator_types("keep g3 small");
    let word = ["loop-word", "--loop", &loop_dir, "--words", "keep g3 small"];
    assert_eq!(harness.ok(&word), ["word w1"]);
    let report = [
        "loop-report",
        "--loop",
        &loop_dir,
        "--agent",
        "zz",
        "--report",
        answer,
    ];
    assert_eq!(harness.ok(&report), ["report r1 unknown"]);
    assert_eq!(
        session.verb("inbox", &[]),
        [
            format!("answer\t{question}\t{answer}"),
            "word\tw1\tword\tkeep g3 small".to_owned(),
            format!("report\tr1\tunknown\t{loop_dir}/reports/r1.md"),
        ]
    );
    assert_eq!(
        session.verb("inbox", &["--done", "w1,r1"]),
        [format!("answer\t{question}\t{answer}")]
    );
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    session.verb(
        "set",
        &[
            "g3",
            &format!("note=\"{answer}\" (2026-12-18, step g3, answering {question})"),
        ],
    );
    assert_eq!(
        session.verb("waiting-settle", &["--reference", question]),
        [format!("settled\t{question}")]
    );
    session.checkpoint();
    assert_eq!(session.next(), ["start g3 issue", "go"]);
    assert_eq!(session.start_successor("g3", "stale"), "g3 own 2");
    let owner = Owner {
        session: &session,
        step: "g3",
        pr,
    };
    let reviewers = owner.first_review_clean(head);
    owner.land(head, &Counts::clean(reviewers));
    let recorded = session.record_handback("g3");
    assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
    assert_eq!(session.next(), ["close g3", "go"]);
    session.verb("step", &["close", "g3"]);
    session.checkpoint();
    assert_eq!(session.next(), ["done"]);
    session.end_done(2, "g3's successor landed it once its owner had stopped.\n");
}

/// Session 1's end once only the operator's word frees g3: `blocked`,
/// ending early, so g3 is given up, and the end-of-session sweep stops the
/// job its owner started after its step's jobs were stopped.
fn ended_blocked(session: &Session, question: &str) {
    let next = session.next();
    assert!(
        next[0].starts_with(&format!("waiting question {question} g3 "))
            && next[0].ends_with(STOP_G3),
        "{next:?}"
    );
    assert_eq!(next[1..], ["blocked"], "only the operator's word frees g3");
    session.verb("step", &["give-up", "g3"]);
    let dir = session.step_dir("g3");
    assert_eq!(
        session.end_swept(
            1,
            "blocked",
            "g3 waits on the operator to stop its owner",
            &["g3"]
        ),
        ["stopped g3 green-4"],
        "the end-of-session sweep stops the job no record stopped"
    );
    let kills = fs::read_to_string(dir.join("bgjob/green-4.kill.log.jsonl")).expect("kill log");
    assert!(kills.contains("SIGKILL"), "{kills}");
    let log = fs::read_to_string(dir.join("log.md")).expect("log");
    assert!(
        log.contains(" note: stopped green-4: left running when the session ended"),
        "the sweep notes its own reason: {log}"
    );
}

/// `loop-end` asks the operator the stop question, and the loop driver
/// records `answer` with `loop-answer`.
fn answered(harness: &Harness, question: &str, answer: &str) {
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(
        ended[..2],
        [
            "ask\tblocked\tg3 waits on the operator to stop its owner".to_owned(),
            format!("question\t{question}\tg3\t{STOP_G3}")
        ],
        "{ended:?}"
    );
    harness.operator_answers(&format!("{question}: {STOP_G3}"), answer);
    let loop_dir = harness.loop_dir().display().to_string();
    assert_eq!(
        harness.ok(&[
            "loop-answer",
            "--loop",
            &loop_dir,
            "--reference",
            question,
            "--answer",
            answer
        ])[0],
        format!("answered\t{question}")
    );
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_g(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number, after) in [
        ("g1", 5, None),
        ("g2", 6, Some("g1")),
        ("g3", 7, Some("g2")),
    ] {
        let issue = harness.child(n.app, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        row.blocked_by = after.into_iter().map(str::to_owned).collect();
        steps.push(row);
        issues.insert(step, issue);
    }
    harness.plan(steps);
    // Rule 9: the operator names the epic by its bare number.
    let started = harness.loop_start_bare(kind).expect("loop-start");
    assert_eq!(
        started[1],
        format!("loop\t{}", harness.loop_dir().display()),
        "the bare number is {}'s loop",
        harness.epic
    );
    let (run, _) = harness.start_session(1);
    harness.reviewers(Path::new(&run));
    let session = Session {
        harness: &harness,
        run,
    };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    let pr = |number: u32| format!("{}{}{}", n.app, n.change, number);
    assert_eq!(session.next(), ["start g1 issue", "go"]);
    late_owner(&session, &issues["g1"], &pr(25));
    let close = |step: &str| {
        session.verb("step", &["close", step]);
        session.checkpoint();
    };
    assert_eq!(session.next(), ["close g1", "start g2 issue", "go"]);
    close("g1");
    replied(&session, &issues["g2"], &pr(26));
    assert_eq!(session.next(), ["close g2", "start g3 issue", "go"]);
    close("g2");
    let (head, question, _left) = late_twice(&session, &issues["g3"], &pr(27));
    ended_blocked(&session, &question);
    drop(session);
    let answer = "g3 own has stopped";
    answered(&harness, &question, answer);
    session_two(&harness, &question, answer, &head, &pr(27));
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    let state = harness.world.forge.state();
    for issue in issues.values() {
        let child = &state.issues[issue];
        assert_eq!(
            (child.open, child.status),
            (false, Some(ChildStatus::Done)),
            "{issue}"
        );
    }
    drop(state);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_g_stops_a_late_owner_and_records_a_reply() {
        super::super::coverage::passes("g. owners in trouble");
    }
}
