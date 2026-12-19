//! Acceptance 6 (#9210), on both fake forges: with
//! `LARCH_IMPLEMENT_EPIC_PROTOCOL=1` (unset until the switch, #9211),
//! scenario a's epic runs under protocol 1 as version 58 runs it. A
//! version-58 loop driver starts the loop and gets version 58's eight
//! `loop-start` lines and, on stderr, the warning that protocol 1 is
//! removed in the next release, once, for the new loop; the session agent
//! plays version 58's `references/session.md` and each owner its
//! `references/owner.md`, with reviewer agents and no panel. Version 58 has
//! no `<step>:agreed` blocker, so the session's draft of the plan is refused
//! until s4 waits on s3's merge. Version 58 counts no `close` line as an
//! act, so the pass that closes s4, the last step, says `blocked` and
//! session 1 ends there; the operator's next `/implement-epic` runs session
//! 2, which finds every step done. The run ends `done` with the epic's
//! records still protocol 1 and no protocol-2 line printed anywhere.
use super::{
    harness::{Harness, input, reference},
    play::{Owner, Session},
    scenario_a::{Acts, PLAN, children, draft},
};
use crate::implement_epic_commands::{
    looping::{PROTOCOL_1_WARNING, loop_dir},
    watching::project_key,
};
use larch_core::implement_epic::{
    blocks,
    forge::{ChildStatus, ForgeKind},
};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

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

/// Version 58's owner of `step` (`start <step> issue`): its brief, an
/// implementer's PR from a fixture and its green pipeline, one reviewer's
/// round with no finding, then the landing (or `agreed`, when the driver
/// lands it) and version 58's hand-back.
pub fn own(session: &Session, kind: ForgeKind, step: &str, issue: &str) {
    let brief = session.start_owner(step);
    let (project, number) = issue.rsplit_once(['#', '!']).expect("issue");
    let number: u32 = number.parse().expect("number");
    let pr = format!(
        "{project}{}{}",
        super::super::names(kind).change,
        number + 20
    );
    let owner = Owner {
        session,
        step,
        pr: &pr,
    };
    owner.log("start", "the implementer opens the PR");
    worker(&owner, "implementer", &[]);
    let head = owner.implement(issue);
    let dir = session.step_dir(step);
    let round = session
        .harness
        .ok(&["round", "--dir", &dir.display().to_string()]);
    let round = round[0]
        .strip_prefix("round ")
        .unwrap_or(&round[0])
        .to_owned();
    let sets = [format!("prs={pr}"), format!("heads={head}")];
    worker(&owner, "reviewer", &sets);
    let findings = format!("findings-{round}.md");
    fs::write(
        dir.join(&findings),
        format!("heads: {head}\nread: {step}.txt\n"),
    )
    .expect("findings");
    session.harness.ok(&[
        "check-worker",
        "--kind",
        "findings",
        "--counts",
        "0,0",
        "--file",
        &dir.join(&findings).display().to_string(),
    ]);
    owner.verb(
        "round-post",
        &["--file", &findings, "--what", "findings", "--pr", &pr],
    );
    owner.log(
        "agreed",
        &format!("{head} rounds 1 blocking 0 other 0 capped 0"),
    );
    let (verdict, merged, landing) = if brief.contains("lands this step") {
        ("agreed", "-".to_owned(), "-".to_owned())
    } else {
        let landed = owner.verb("land", &["--prs", &pr, "--heads", &head]);
        let landing = landed.last().expect("landing").clone();
        assert!(landing.starts_with("merged"), "{landed:?}");
        owner.verb("clean", &["--prs", &pr]);
        let merged = session.harness.world.forge.state().changes[&pr]
            .merge_commit
            .clone()
            .expect("merged");
        owner.log("merged", &merged);
        ("merged", merged, landing)
    };
    owner.log("end", verdict);
    fs::write(
        dir.join("handback.md"),
        format!(
            "step: {step}\nverdict: {verdict}\nmr: {pr}\nhead: {head}\nmerged: {merged}\nlanding: {landing}\ndone_by: -\nred_after: 0\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\nescalate: none\nfound: none\n"
        ),
    )
    .expect("hand-back");
    session.record_handback(step);
}

/// One version-58 worker of `owner`'s step: its brief and a new agent.
fn worker(owner: &Owner, role: &str, sets: &[String]) {
    let template = reference(&format!("{role}.md"));
    let mut argv = vec!["--role", role, "--template", &template];
    for set in sets {
        argv.extend(["--set", set]);
    }
    let printed = owner.verb("brief", &argv);
    let description = printed[1]
        .strip_prefix("description ")
        .expect("description");
    owner.session.harness.agent(description, "opus");
}

/// Version 58's loop driver and session `n`'s start: `loop-start`'s eight
/// lines from the version-58 loop directory `old`, the Agent call and
/// `start-run` as version 58's brief calls it. What both printed.
pub fn start_v58(harness: &Harness, old: &Path, n: u32) -> (Vec<String>, Vec<String>) {
    let printed = harness.loop_start(None).expect("loop-start");
    assert_eq!(printed.len(), 8, "{printed:?}");
    assert_eq!(printed[0], format!("loop {}", old.display()));
    assert_eq!(printed[1], format!("session {n}"));
    harness.agent(&format!("session {n}"), "opus");
    v58_transcript(harness, n);
    let brief = fs::read_to_string(old.join(format!("session-{n}-brief.md"))).expect("brief");
    let scratch = input(&brief, "Scratch");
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

/// Version 58's section 3: act on every `next` line in order, pass after
/// pass, until a verdict other than `go`. That verdict.
fn passes(acts: &mut Acts, session: &Session, seen: &mut Vec<String>) -> String {
    loop {
        let mut lines = session.next();
        seen.extend(lines.clone());
        let verdict = lines.pop().expect("a verdict");
        for line in lines {
            acts.act(session, &line);
        }
        if verdict != "go" {
            return verdict;
        }
    }
}

/// Session `n`'s hand-back in the version-58 loop directory, then
/// `loop-end`'s lines.
fn end_v58(harness: &Harness, old: &Path, n: u32, fields: &str) -> Vec<String> {
    fs::write(
        old.join(format!("session-{n}.md")),
        format!("session: {n}\n{fields}"),
    )
    .expect("session hand-back");
    harness.loop_end_at(old).expect("loop-end")
}

/// Session 1's end at `blocked`: its continuation, the last checkpoint,
/// its hand-back, and `loop-end`'s `stop blocked`. What it all printed.
fn end_blocked(harness: &Harness, session: &Session, old: &Path) -> Vec<String> {
    let mut seen = Vec::new();
    let continuation = Path::new(&session.run).join("continue.md");
    fs::write(
        &continuation,
        "#### Where the run stands\n\nEvery step is closed; `next` said blocked.\n\n#### First\n\nRun `next`.\n\n#### Instructions\n\nnone.\n",
    )
    .expect("continuation");
    let kept = continuation.display().to_string();
    seen.extend(session.verb("continuation", &["--file", &kept]));
    session.checkpoint();
    let ended = end_v58(
        harness,
        old,
        1,
        &format!(
            "verdict: blocked\nrun: {}\ncontinuation: {kept}\nsummary: none\nwhy: next said blocked with nothing under way\n",
            session.run
        ),
    );
    assert_eq!(
        ended[0], "stop blocked next said blocked with nothing under way",
        "{ended:?}"
    );
    seen.extend(ended);
    seen
}

/// The operator's next `/implement-epic`: session 2 finds every step done
/// and finishes. `loop-end`'s lines.
fn last_session(
    harness: &Harness,
    acts: &mut Acts,
    old: &Path,
    (printed, seen): (&mut Vec<String>, &mut Vec<String>),
) -> Vec<String> {
    let (again, started) = start_v58(harness, old, 2);
    printed.extend(again);
    assert!(started.contains(&"state loaded".to_owned()), "{started:?}");
    let run = started[0]
        .strip_prefix("run ")
        .expect("run line")
        .to_owned();
    seen.extend(started);
    let session = Session { harness, run };
    seen.extend(session.verb("waiting-check", &[]));
    assert_eq!(passes(acts, &session, seen), "done");
    let path = Path::new(&session.run).join("summary.md");
    fs::write(
        &path,
        "Six issue steps, a reformat, a chore and a release landed.\n",
    )
    .expect("summary");
    seen.extend(session.verb("finish", &["--file", &path.display().to_string()]));
    session.verb("checkpoint", &["--epic-closed"]);
    let ended = end_v58(
        harness,
        old,
        2,
        &format!(
            "verdict: done\nrun: {}\ncontinuation: none\nsummary: {}\nwhy: every step is done\n",
            session.run,
            path.display()
        ),
    );
    drop(session);
    assert_eq!(ended[0], "done", "{ended:?}");
    ended
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn protocol_one(kind: ForgeKind) -> Harness {
    let mut harness = Harness::new(kind);
    harness.protocol = Some("1");
    let mut acts = Acts::new(&harness, kind, children(&harness, kind), BTreeMap::new());
    acts.v58 = true;
    let old = loop_dir(&harness.scratch(), harness.epic);
    let (mut printed, started) = start_v58(&harness, &old, 1);
    assert!(started.contains(&"state none".to_owned()), "{started:?}");
    let mut seen = started;
    let run = seen[0].strip_prefix("run ").expect("run line").to_owned();
    let session = Session {
        harness: &harness,
        run,
    };
    // Version 58 has no `<step>:agreed` blocker: s4 waits on s3's merge.
    let file = Path::new(&session.run).join("draft.tsv");
    let planned = draft(&acts.issues);
    fs::write(&file, &planned).expect("draft");
    let refused = harness.run(&[
        "draft",
        "--run",
        &session.run,
        "--file",
        &file.display().to_string(),
    ]);
    assert!(
        refused.as_ref().map_or(true, |outcome| outcome.code != 0),
        "{refused:?}"
    );
    fs::write(&file, planned.replace("s3:agreed", "s3")).expect("draft");
    session.verb("draft", &["--file", &file.display().to_string()]);
    // Version 58 counts no `close` line as an act: the pass that closes s4,
    // the last step, says `blocked` with nothing under way, and version
    // 58's session ends there.
    let verdict = passes(&mut acts, &session, &mut seen);
    assert_eq!(verdict, "blocked", "{:?}", acts.done);
    assert_eq!(seen[seen.len() - 2..], ["close s4", "blocked"], "{seen:?}");
    seen.extend(end_blocked(&harness, &session, &old));
    drop(session);
    let ended = last_session(&harness, &mut acts, &old, (&mut printed, &mut seen));
    // The new loop's start warned once; its second session's start did not.
    assert_eq!(*harness.warnings.borrow(), [PROTOCOL_1_WARNING]);
    assert_eq!(
        fs::read_to_string(old.join("protocol")).expect("pin"),
        "1\n",
        "the new loop is pinned to protocol 1"
    );
    for line in printed.iter().chain(&seen).chain(&ended) {
        assert!(!line.starts_with("protocol"), "{line}");
    }
    let state = harness.world.forge.state();
    let epic = &state.issues[harness.epic];
    assert!(!epic.open, "the epic is closed");
    let read = blocks::read_state(&epic.body, 1)
        .expect("protocol-1 records")
        .expect("state");
    assert_eq!(read.protocol, 1);
    for (step, ..) in PLAN {
        let issue = acts.issues.get(step);
        if let Some(issue) = issue {
            let child = &state.issues[issue];
            assert_eq!(
                (child.open, child.status),
                (false, Some(ChildStatus::Done)),
                "{issue}"
            );
        }
    }
    drop(state);
    drop(acts);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    #[test]
    fn scenario_a_runs_under_protocol_1_as_version_58_runs_it() {
        super::super::coverage::passes("a. under protocol 1");
    }
}
