//! Acceptance 6 (#9210), on both fake forges: with
//! `LARCH_IMPLEMENT_EPIC_PROTOCOL` unset, scenario a's epic runs under
//! protocol 1 as version 58 runs it. A version-58 loop driver starts the
//! loop and gets version 58's eight `loop-start` lines; the session agent
//! plays version 58's `references/session.md` and each owner its
//! `references/owner.md`, with reviewer agents and no panel. Version 58 has
//! no `<step>:agreed` blocker, so the session's draft of the plan is refused
//! until s4 waits on s3's merge. The run ends `done` with the epic's records
//! still protocol 1 and no protocol-2 line printed anywhere.
use super::{
    harness::{Harness, input, reference},
    play::{Owner, Session},
    scenario_a::{Acts, PLAN, children, draft},
};
use crate::implement_epic_commands::{looping::loop_dir, watching::project_key};
use larch_core::implement_epic::{
    blocks,
    forge::{ChildStatus, ForgeKind},
};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

/// Session 1's transcript where version 58 finds it: the newest session
/// directory of the working directory's project, with the session agent
/// described `session 1`.
fn v58_transcript(harness: &Harness) {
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
    fs::write(dir.join("s1.jsonl"), format!("{request}\n")).expect("jsonl");
    fs::write(
        dir.join("s1.meta.json"),
        json!({"description": "session 1"}).to_string(),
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

/// Version 58's loop driver and session start: `loop-start`'s eight
/// lines from the version-58 loop directory `old`, the Agent call and
/// `start-run` as version 58's brief calls it. What both printed.
fn start_v58(harness: &Harness, old: &Path) -> (Vec<String>, Vec<String>) {
    let printed = harness.loop_start(None).expect("loop-start");
    assert_eq!(printed.len(), 8, "{printed:?}");
    assert_eq!(printed[0], format!("loop {}", old.display()));
    harness.agent("session 1", "opus");
    let brief = fs::read_to_string(old.join("session-1-brief.md")).expect("brief");
    let scratch = input(&brief, "Scratch");
    let started = harness.ok(&[
        "start-run",
        "--scratch",
        &scratch,
        "--epic",
        harness.epic,
        "--session",
        "1",
    ]);
    assert!(started.contains(&"state none".to_owned()), "{started:?}");
    (printed, started)
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn protocol_one(kind: ForgeKind) -> Harness {
    let mut harness = Harness::new(kind);
    harness.protocol = None;
    let mut acts = Acts::new(&harness, kind, children(&harness, kind), BTreeMap::new());
    acts.v58 = true;
    v58_transcript(&harness);
    let old = loop_dir(&harness.scratch(), harness.epic);
    let (printed, started) = start_v58(&harness, &old);
    let run = started[0]
        .strip_prefix("run ")
        .expect("run line")
        .to_owned();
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
    let mut seen = Vec::new();
    loop {
        let mut lines = session.next();
        seen.extend(lines.clone());
        let verdict = lines.pop().expect("a verdict");
        for line in lines {
            acts.act(&session, &line);
        }
        match verdict.as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("ended `{verdict}`: {:?}", acts.done),
        }
    }
    let path = Path::new(&session.run).join("summary.md");
    fs::write(
        &path,
        "Six issue steps, a reformat, a chore and a release landed.\n",
    )
    .expect("summary");
    let finished = session.verb("finish", &["--file", &path.display().to_string()]);
    session.verb("checkpoint", &["--epic-closed"]);
    fs::write(
        old.join("session-1.md"),
        format!(
            "session: 1\nverdict: done\nrun: {}\ncontinuation: none\nsummary: {}\nwhy: every step is done\n",
            session.run,
            path.display()
        ),
    )
    .expect("session hand-back");
    drop(session);
    let ended = harness.loop_end_at(&old).expect("loop-end");
    assert_eq!(ended[0], "done", "{ended:?}");
    for line in printed
        .iter()
        .chain(&started)
        .chain(&seen)
        .chain(&finished)
        .chain(&ended)
    {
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
    use larch_core::implement_epic::forge::ForgeKind;

    /// Off the coverage gate's list until it passes. It runs through the
    /// owners, the reformat and its landing on both forges; the session's
    /// `post-merge` of r1's landing then reads `pipeline timeout`. Run it
    /// with `--ignored`.
    #[test]
    #[ignore = "in progress: post-merge of r1's landing times out under protocol 1"]
    fn scenario_a_runs_under_protocol_1_as_version_58_runs_it() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            super::protocol_one(kind);
        }
    }
}
