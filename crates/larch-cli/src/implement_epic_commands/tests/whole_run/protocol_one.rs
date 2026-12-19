//! Acceptance 1 of protocol 1's removal (#9212), on both fake forges: a
//! version-58 loop and session under way when the installed larch is
//! refreshed to the release that removed protocol 1. Version 58 starts the
//! loop on the live fixture, its session starts b102's owner and asks the
//! operator a question. After the refresh the owner's next `ci-wait` is
//! refused with rule 5's message, and so is every follow-up but `record`
//! and `checkpoint`: the session records the owner's hand-back by version
//! 58's rules, checkpoints, keeps its continuation file, and ends
//! `blocked`. `loop-end` prints version 58's lines; once the operator
//! answers, the loop driver's next `loop-start` exits 1 with rule 6's
//! message and writes the loop's `ended` file, so the operator's next
//! `/implement-epic` is a new loop that makes b102's person step the refused
//! `found` left undone, once, migrates the epic and runs a protocol-2
//! session.
use super::{harness::Harness, migrated::live_loaded, play::Session};
use crate::implement_epic_commands::{
    Run,
    looping::{ENDED_FILE, loop_dir},
    migrating::set_test_histories,
    version::{Identity, Release},
    watching::project_key,
};
use larch_core::implement_epic::{
    forge::ForgeKind,
    ops,
    settings::{protocol_1_loop_removed, protocol_1_removed},
};
use serde_json::json;
use std::{fs, path::Path};

/// The owner's hand-back after its `ci-wait` was refused.
pub const B102: &str = "step: b102\nverdict: escalate\nmr: -\nhead: -\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 1\nother: 0\ncapped: 0\nescalate: disputed findings-1.md 1\nfound: none\n";

/// Session `n`'s transcript where version 58 finds it: the newest session
/// directory of the working directory's project, with the session agent
/// described `session <n>`.
fn v58_transcript(harness: &Harness, n: u32) {
    let cwd = std::env::current_dir().expect("cwd");
    let dir = harness
        .world
        .scratch()
        .join("home/.claude/projects")
        .join(project_key(&cwd))
        .join("v58-session/subagents");
    fs::create_dir_all(&dir).expect("subagents");
    let request = json!({
        "type": "assistant",
        "timestamp": "2026-01-01T00:01:00Z",
        "message": {
            "id": "m1",
            "model": "claude-haiku-5-5",
            "content": [],
            "usage": {"input_tokens": 1000, "output_tokens": 1},
        },
    });
    fs::write(dir.join(format!("s{n}.jsonl")), format!("{request}\n")).expect("jsonl");
    fs::write(
        dir.join(format!("s{n}.meta.json")),
        json!({"description": format!("session {n}")}).to_string(),
    )
    .expect("meta");
}

/// Version 58's loop driver and session `n`'s start: `loop-start`'s eight
/// lines from the version-58 loop directory `old`, the Agent call and
/// `start-run` as version 58's brief calls it. What both printed.
pub fn start_v58(harness: &Harness, old: &Path, n: u32) -> (Vec<String>, Vec<String>) {
    let printed = harness.v58_loop_start(old);
    assert_eq!(printed.len(), 8, "{printed:?}");
    assert_eq!(printed[0], format!("loop {}", old.display()));
    assert_eq!(printed[1], format!("session {n}"));
    harness.agent(&format!("session {n}"), "opus");
    v58_transcript(harness, n);
    let scratch = harness.scratch().display().to_string();
    let session = n.to_string();
    let started = harness.ok(&[
        "start-run",
        "--scratch",
        &scratch,
        "--epic",
        harness.epic,
        "--session",
        &session,
    ]);
    (printed, started)
}

/// One version-58 session `n`, started as version 58's loop driver and
/// session brief start it, then its first `next`. The session and every
/// line printed.
pub fn v58_session(harness: &Harness, n: u32) -> (Session<'_>, Vec<String>) {
    let old = loop_dir(&harness.scratch(), harness.epic);
    let (mut printed, started) = start_v58(harness, &old, n);
    let run = started[0]
        .strip_prefix("run ")
        .expect("run line")
        .to_owned();
    printed.extend(started);
    let session = Session { harness, run };
    printed.extend(session.next());
    (session, printed)
}

/// Version 58's `start <step> issue`: the owner's brief as version 58's
/// `brief` left it (#9212 removed that filling, so the test writes what it
/// wrote: the brief file, the `own 1: new` line, the step's slot), then
/// `step start`, its deadline and the pass's checkpoint, and the Agent call.
pub fn start_owner_v58(session: &Session, step: &str) {
    let run = Run::open(Path::new(&session.run)).expect("run");
    let dir = run.step_dir(step).expect("step dir");
    fs::write(dir.join("brief-own.md"), format!("Own {step}.\n")).expect("owner brief");
    let mut log = fs::read_to_string(dir.join("log.md")).unwrap_or_default();
    log.push_str("- 2026-01-02T00:00:00Z own 1: new\n");
    fs::write(dir.join("log.md"), log).expect("log");
    let mut lists = run.lists();
    ops::add(&mut lists.running, step);
    run.save_lists(&lists).expect("lists");
    session.verb("step", &["start", step]);
    session.verb("deadline", &["--step", step, "--ci"]);
    session.checkpoint();
    session.harness.agent(&format!("{step} own"), "opus");
}

/// Session `n`'s hand-back in the version-58 loop directory `old`, then
/// `loop-end`'s lines.
pub fn end_v58(harness: &Harness, old: &Path, n: u32, fields: &str) -> Vec<String> {
    fs::write(
        old.join(format!("session-{n}.md")),
        format!("session: {n}\n{fields}"),
    )
    .expect("session hand-back");
    harness.loop_end_at(old).expect("loop-end")
}

/// The verb `argv` of the run, refused with rule 5's message.
fn refused(session: &Session, verb: &str, rest: &[&str]) {
    let mut argv = vec![verb, "--run", &session.run];
    argv.extend_from_slice(rest);
    assert_eq!(
        session.harness.run(&argv),
        Err(protocol_1_removed(&Identity::running().version)),
        "{argv:?}"
    );
}

/// Version 58's session 1 under way at the refresh: b102's owner started
/// and a question asked. The session.
fn under_way(harness: &Harness) -> Session<'_> {
    let (session, printed) = v58_session(harness, 1);
    assert!(
        printed.contains(&"start b102 issue".to_owned()),
        "{printed:?}"
    );
    start_owner_v58(&session, "b102");
    session.verb(
        "waiting-add",
        &[
            "--kind",
            "question",
            "--holds",
            "b102",
            "--why",
            "which reading of finding 1?",
        ],
    );
    session.checkpoint();
    session
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn drains(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    harness.v58.set(true);
    live_loaded(&harness, kind);
    let old = loop_dir(&harness.scratch(), harness.epic);
    let session = under_way(&harness);
    // The installed larch is refreshed here: the owner's next command is
    // refused, and it hands back.
    harness.v58.set(false);
    refused(
        &session,
        "ci-wait",
        &["--pr", "acme/b102#7", "--head", &"a".repeat(40)],
    );
    fs::write(session.step_dir("b102").join("handback.md"), B102).expect("hand-back");
    // The session records it by version 58's rules; its follow-ups and
    // every other verb are refused.
    let recorded = session.verb("record", &["--step", "b102"]);
    assert!(
        recorded
            .iter()
            .any(|line| line.starts_with("escalate disputed")),
        "{recorded:?}"
    );
    let body = Path::new(&session.run).join("person.md");
    fs::write(&body, "Which reading of finding 1 holds?\n").expect("body");
    let body = body.display().to_string();
    refused(
        &session,
        "found",
        &[
            "--kind",
            "person",
            "--step",
            "b102",
            "--project",
            "acme/app",
            "--title",
            "Finding 1 of b102",
            "--body-file",
            &body,
            "--holds",
            "b102",
        ],
    );
    refused(&session, "next", &[]);
    refused(&session, "watch", &[]);
    session.checkpoint();
    let continuation = Path::new(&session.run).join("continue.md");
    fs::write(
        &continuation,
        "#### Where the run stands\n\nprotocol 1 was removed.\n\n#### First\n\nnone.\n\n#### Instructions\n\nnone.\n",
    )
    .expect("continuation");
    let kept = continuation.display().to_string();
    refused(&session, "continuation", &["--file", &kept]);
    session.checkpoint();
    let ended = end_v58(
        &harness,
        &old,
        1,
        &format!(
            "verdict: blocked\nrun: {}\ncontinuation: {kept}\nsummary: none\nwhy: a command was refused: protocol 1 was removed\n",
            session.run
        ),
    );
    drop(session);
    assert_eq!(
        ended[0], "ask blocked a command was refused: protocol 1 was removed",
        "{ended:?}"
    );
    let question = ended
        .iter()
        .find_map(|line| line.strip_prefix("question "))
        .and_then(|line| line.split(' ').next())
        .expect("question")
        .to_owned();
    harness
        .loop_answer_at(&old, &question, "the first reading")
        .expect("loop-answer");
    // The loop driver's next `loop-start`: refused, the loop marked ended.
    let version = Identity::read(Some(&super::harness::plugin_root()), &Release::default()).version;
    assert_eq!(
        harness.loop_start(None),
        Err(protocol_1_loop_removed(&version, harness.epic))
    );
    let marked = fs::read_to_string(old.join(ENDED_FILE)).expect("ended");
    let words: Vec<&str> = marked.trim_end().split(' ').collect();
    assert_eq!(words[..2], ["refused", version.as_str()], "{marked}");
    assert_eq!(words.len(), 3, "{marked}");
    assert!(
        marked.ends_with("Z\n") && marked.lines().count() == 1,
        "{marked}"
    );
    new_loop(&harness, &old);
    harness
}

/// The operator's next `/implement-epic` after the version-58 loop `old`
/// was refused and ended: a new loop that migrates the epic and runs a
/// protocol-2 session.
fn new_loop(harness: &Harness, old: &Path) {
    let printed = harness.loop_start(None).expect("protocol-2 loop-start");
    set_test_histories(None);
    assert_eq!(printed[0], "protocol\t2", "{printed:?}");
    let file = harness.loop_dir().join("migration.md");
    assert_eq!(
        printed[1],
        format!("migration\t{}\t1\t5\t0", file.display()),
        "{printed:?}"
    );
    // Rule 7: the recorded hand-back's follow-up the refused `found` left
    // undone, b102's person step, is made at the new loop's start, once.
    let migrated = fs::read_to_string(&file).expect("migration.md");
    assert!(migrated.contains("recorded b102 escalate"), "{migrated}");
    assert_eq!(
        migrated
            .lines()
            .filter(|line| line.starts_with("filed b102 "))
            .count(),
        1,
        "{migrated}"
    );
    assert!(old.exists(), "the old loop directory is left on disk");
    // The new loop runs a protocol-2 session, a person step holding b102.
    let n: u32 = printed
        .iter()
        .find_map(|line| line.strip_prefix("session\t"))
        .and_then(|n| n.parse().ok())
        .expect("session line");
    let (run, _) = harness.start_session(n);
    assert_eq!(Run::open(Path::new(&run)).expect("run").protocol(), Ok(2));
    harness.reviewers(Path::new(&run));
    let session = Session { harness, run };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    let shown = session.verb("waiting-show", &[]);
    assert!(
        shown
            .iter()
            .any(|row| row.starts_with("waiting person ") && row.contains(" b102 ")),
        "{shown:?}"
    );
    session.next();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_version_58_session_drains_and_its_loop_is_refused_and_ended() {
        super::super::coverage::passes("9. a version-58 session drains");
    }
}
