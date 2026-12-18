//! Scenario g, owners in trouble (#9210 rule 5g), on both fake forges. g1's
//! owner goes quiet past its deadline: `watch`, on a clock past it, prints
//! `late`, the session asks it to stop by message and gives it ten minutes,
//! and it hands back `more` with `next: first review`; a successor started
//! `--why stale` goes on from that phase and lands the step. g2's owner's
//! Agent call returns with no hand-back file but a reply in the hand-back's
//! form, which `record --reply` records. The end-of-session sweep runs last
//! and finds nothing left.
//! The loop starts on the epic's bare number, resolved through the
//! checkout's `[larch-epics]` table (rule 9).
use super::{
    super::{
        super::{bindings::bgjob_registry_root, watching::EXIT_LATE},
        left_jobs::left_jobs_tests::leave,
        names,
    },
    harness::Harness,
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

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_g(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number) in [("g1", 5), ("g2", 6)] {
        let issue = harness.child(n.app, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        if step == "g2" {
            row.blocked_by = vec!["g1".to_owned()];
        }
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
    assert_eq!(session.next(), ["close g2", "go"]);
    close("g2");
    assert_eq!(session.next(), ["done"]);
    session.end_done(
        1,
        "One owner stopped late and one that replied, both landed.\n",
    );
    drop(session);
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
