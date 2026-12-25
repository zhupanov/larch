//! Scenario b's step of every review round (#9210 rule 5b): a hard step
//! reviewed by Codex, Cursor and Opus. A contested finding stays open after
//! the first discussion round and is dropped in the second; a fix is checked
//! and settled; a finding still open after its 2 check rounds, with the
//! step at its 3 review rounds, goes once to the panel, which keeps it. Its
//! last fix, made by a fixer past the owner's fixer limit, has no check left,
//! and the owner decides it alone. The target merged in after it is resolved
//! by hand, and Codex reads that resolution past the caps (#9910).
use super::{
    panel::Call,
    play::{Counts, Owner},
    served::{advance, commit, git, open_pr, project_of, push},
};
use serde_json::json;
use std::{fmt::Write as _, fs, path::Path};

/// The review's reviewers, in the panel's order.
const PANEL: [&str; 3] = ["codex", "cursor", "opus"];

/// Codex's review: two blocking findings.
const CODEX_REVIEW: &str = "## 1. blocking: the parser drops a line\nb4.txt:1\nit drops the last line\nFix: keep the last line\n## 2. blocking: the count is off by one\nb4.txt:1\nit counts from 0\nFix: count from 1\nblocking: 2   not blocking: 0";
/// Cursor's review: one finding that does not block.
const CURSOR_REVIEW: &str = "## 1. not blocking: name it Y\nb4.txt:1\nY is clearer\nFix: rename X to Y\nblocking: 0   not blocking: 1";
/// The open finding a check holds short after round `round`.
fn still_short(round: u32) -> String {
    format!(
        "## 2. blocking: the count still skips the header (open after round {round})\nb4.txt:1\nit counts the header as 0\nFix: count from 1\n"
    )
}

/// One ballot on item `m`, `not blocking` unless `blocking`, its counts line.
fn ballot(m: u32, choice: &str, blocking: bool) -> String {
    let severity = if blocking { "blocking" } else { "not blocking" };
    let (keep, drop) = if choice == "keep" { (1, 0) } else { (0, 1) };
    format!(
        "## {m}. {choice}: as the thread says\nseverity: {severity}\nkeep: {keep}   drop: {drop}   amend: 0"
    )
}

/// The step directory's file `name`, as an argument.
fn at(owner: &Owner, name: &str) -> String {
    owner
        .session
        .step_dir(owner.step)
        .join(name)
        .display()
        .to_string()
}

/// The step directory, as an argument.
fn dir(owner: &Owner) -> String {
    owner.session.step_dir(owner.step).display().to_string()
}

fn write(owner: &Owner, name: &str, text: &str) {
    fs::write(owner.session.step_dir(owner.step).join(name), text).expect(name);
}

/// `round-review` or `round`: the round reserved.
fn reserve(owner: &Owner, verb: &str) -> String {
    let reserved = owner.verb(verb, &["--prs", owner.pr]);
    reserved
        .last()
        .and_then(|line| line.strip_prefix("round "))
        .unwrap_or_else(|| panic!("{reserved:?}"))
        .to_owned()
}

/// `settle` of `round`: its lines.
fn settle(owner: &Owner, round: &str) -> Vec<String> {
    owner
        .session
        .harness
        .ok(&["settle", "--dir", &dir(owner), "--round", round])
}

/// Discussion `k` of `round` on its one contested item `m`: the thread,
/// the owner's vote first, then each reviewer's. What `settle` printed.
fn discuss(
    owner: &Owner,
    (round, k): (&str, u32),
    m: u32,
    thread: &str,
    vote: &str,
) -> Vec<String> {
    let name = format!("discuss-{round}-{k}.md");
    write(owner, &name, thread);
    owner.post(&name);
    let mine = format!("vote-{round}-{k}-owner.md");
    write(owner, &mine, vote);
    owner.post(&mine);
    let (thread, number, call) = (at(owner, &name), round, format!("{round}-{k}"));
    for cli in PANEL {
        let wrote = owner.call_as(cli, "discuss", (number, &call), &["--thread", &thread]);
        assert_eq!(
            wrote,
            Some(format!("vote-{call}-{cli}.md")),
            "{cli} item {m}"
        );
    }
    owner.log(
        "discuss",
        &format!("{call} parties owner,codex,cursor,opus"),
    );
    settle(owner, round)
}

/// The compiled list of `round` written, checked and posted.
fn compile(owner: &Owner, round: &str, text: &str, counts: &str) {
    let name = format!("findings-{round}.md");
    write(owner, &name, text);
    let checked = owner.session.harness.ok(&[
        "check-worker",
        "--kind",
        "compiled",
        "--dir",
        &dir(owner),
        "--round",
        round,
    ]);
    assert_eq!(checked, [format!("{name}: {counts}")]);
    owner.post(&name);
}

/// Round `round`'s answers, each finding `fixed` at `head`, checked and
/// posted.
fn answer(owner: &Owner, round: &str, numbers: &[u32], head: &str) {
    let name = format!("answers-{round}.md");
    let text = numbers.iter().fold(String::new(), |mut text, m| {
        let _ = writeln!(text, "## {m}. fixed in {}", &head[..12]);
        text
    });
    write(owner, &name, &text);
    let fixed = numbers.len().to_string();
    owner.verb(
        "check-worker",
        &[
            "--kind",
            "answers",
            "--file",
            &at(owner, &name),
            "--fixed",
            &fixed,
            "--disputed",
            "0",
            "--later",
            "0",
            "--findings",
            &at(owner, &format!("findings-{round}.md")),
        ],
    );
    owner.post(&name);
}

/// A fix of round `round` in `clone`, pushed, answered and green: its head.
fn fix(owner: &Owner, clone: &Path, round: &str, numbers: &[u32], text: &str) -> String {
    commit(clone, &format!("{}.txt", owner.step), text);
    let head = push(owner.session.harness, clone, owner.pr);
    owner.log("note", &format!("pushed {head}: round {round}'s fixes"));
    answer(owner, round, numbers, &head);
    owner.green(&head);
    head
}

/// Codex's check of round `round`'s findings `only` in check round
/// `round-review` reserves, from `before`: the round, merged and posted.
fn check(owner: &Owner, round: &str, only: &str, before: &str, says: &str) -> String {
    let reserved = owner.verb("round-review", &["--prs", owner.pr]);
    let next = reserved
        .last()
        .and_then(|line| line.strip_prefix("round "))
        .unwrap_or_else(|| panic!("{reserved:?}"))
        .to_owned();
    let dir = dir(owner);
    let dir = dir.as_str();
    let harness = owner.session.harness;
    let planned = harness.ok(&[
        "checks", "plan", "--dir", dir, "--round", round, "codex", "cursor", "opus",
    ]);
    assert_eq!(planned, [format!("codex {only}")]);
    harness.panel.script("codex", &[Call::Says(says)]);
    let (findings, answers) = (
        at(owner, &format!("findings-{round}.md")),
        at(owner, &format!("answers-{round}.md")),
    );
    let wrote = owner.call_as(
        "codex",
        "check",
        (round, &next),
        &[
            "--findings",
            &findings,
            "--answers",
            &answers,
            "--before",
            before,
            "--only",
            only,
        ],
    );
    assert_eq!(wrote, Some(format!("findings-{next}-codex.md")));
    let merged = harness.ok(&[
        "checks", "merge", "--dir", dir, "--round", round, "--into", &next, "codex",
    ]);
    assert_eq!(merged[0], format!("wrote findings-{next}.md"), "{merged:?}");
    owner.post(&format!("findings-{next}.md"));
    owner.log("review", &format!("{next} ran codex failed -"));
    next
}

/// The owner's context at `tokens`, where `context` reads it: a sub-agent
/// of the run's transcript described as the step's owner.
fn context_at(owner: &Owner, tokens: u64) {
    let dir = owner
        .session
        .harness
        .transcript
        .with_extension("")
        .join("subagents");
    fs::create_dir_all(&dir).expect("subagents");
    let request = json!({
        "type": "assistant",
        "timestamp": "2026-01-01T00:02:00Z",
        "message": {
            "id": format!("{}-{tokens}", owner.step),
            "model": "claude-opus-5-5",
            "content": [],
            "usage": {"input_tokens": tokens, "output_tokens": 1},
        },
    });
    let name = format!("agent-{}", owner.step);
    fs::write(dir.join(format!("{name}.jsonl")), format!("{request}\n")).expect("jsonl");
    // The run's session agent `s<n>` (as `at_context` names it) started the
    // owner (#9444).
    let session = fs::read_to_string(Path::new(&owner.session.run).join("session"))
        .ok()
        .and_then(|text| text.split_whitespace().next().map(str::to_owned))
        .unwrap_or_else(|| "1".to_owned());
    fs::write(
        dir.join(format!("{name}.meta.json")),
        json!({"description": format!("{} own", owner.step), "parentAgentId": format!("s{session}")})
            .to_string(),
    )
    .expect("meta");
    let starter = dir.join(format!("s{session}.meta.json"));
    if !starter.exists() {
        fs::write(
            starter,
            json!({"description": format!("session {session}")}).to_string(),
        )
        .expect("session meta");
    }
}

/// The panel's last fix of `round`, past the owner's fixer limit: the
/// decisions posted, the fixer's brief and Agent call, a wait on its file,
/// its work (played here: its owner's clone, the fix pushed, its answers), and
/// `fixer-check`. The fixer's head.
fn fixer(owner: &Owner, round: &str, own: &Path) -> String {
    let harness = owner.session.harness;
    context_at(owner, 150_000);
    let read = owner.verb("context", &[]);
    assert!(read[0].starts_with("fixer "), "{read:?}");
    write(owner, &format!("decisions-{round}.md"), "");
    owner.post(&format!("decisions-{round}.md"));
    let prs = format!("prs={}", owner.pr);
    let handed = format!("clone={}", own.display());
    let printed = owner.verb(
        "brief",
        &[
            "--role",
            "fixer",
            "--number",
            round,
            "--template",
            &super::harness::reference("v2/fix.md"),
            "--set",
            &prs,
            "--set",
            &handed,
        ],
    );
    let description = printed[1]
        .strip_prefix("description ")
        .expect("description");
    assert_eq!(description, format!("{} fix {round}", owner.step));
    assert_eq!(printed.len(), 4, "no `clone fresh:` line: {printed:?}");
    owner.log("start", description);
    harness.agent(description, "opus");
    let file = at(owner, &format!("fixer-{round}.md"));
    let waited = owner.verb("await-file", &["--file", &file]);
    assert_eq!(
        waited.last().map(String::as_str),
        Some("await: running"),
        "{waited:?}"
    );

    // The fixer: in its owner's clone at the PR's branch, the fix, its
    // answers.
    commit(
        own,
        &format!("{}.txt", owner.step),
        "counted from 1, header first\n",
    );
    let head = push(harness, own, owner.pr);
    let candidate = at(owner, &format!("candidate-answers-{round}.md"));
    write(
        owner,
        &format!("candidate-answers-{round}.md"),
        &format!("## 2. fixed in {}\n", &head[..12]),
    );
    write(
        owner,
        &format!("fixer-{round}.md"),
        &format!(
            "round: {round}\nhead: {head}\nanswers: {candidate} fixed 1 disputed 0 later 0\nchanged: counted from 1\nchecks: none\n"
        ),
    );

    let waited = owner.verb("await-file", &["--file", &file, "--ended"]);
    assert_eq!(
        waited.last().map(String::as_str),
        Some("await: exit 0"),
        "{waited:?}"
    );
    let checked = owner.verb("fixer-check", &["--round", round, "--prs", owner.pr]);
    assert_eq!(checked[1], format!("heads {head}"), "{checked:?}");
    owner.post(&format!("answers-{round}.md"));
    owner.green(&head);
    head
}

/// The step's whole review, from its PR to agreement: its head and counts.
pub fn every_round(owner: &Owner, issue: &str) -> (String, Counts) {
    let (harness, step) = (owner.session.harness, owner.step);
    let number = issue.rsplit_once(['#', '!']).expect("issue").1;
    let (clone, first) = open_pr(
        harness,
        &owner.session.run,
        step,
        owner.pr,
        &format!("{step}.txt"),
        "X\n",
        &format!("Closes #{number}.\n\n## What is left\n\nnone\n"),
    );
    owner.green(&first);
    owner.log("risk", "hard the parser's count");
    assert_eq!(owner.verb("panel", &[]), ["panel codex cursor opus"]);
    first_round(owner, &first);
    let third = checks_to_the_cap(owner, &clone, &first);
    the_panel(owner, &third);

    // Its last fix, by a fixer; no check is left, and the owner finds it
    // still short and decides it alone.
    let last = fixer(owner, "4", &clone);
    let why = "the header counts on purpose and no check is left";
    let decided = harness.ok(&[
        "decide",
        "--dir",
        &dir(owner),
        "--round",
        "4",
        "--finding",
        "2",
        "--why",
        why,
        "--pr",
        owner.pr,
    ]);
    assert_eq!(
        decided.last().map(String::as_str),
        Some("decided 4 2"),
        "{decided:?}"
    );
    let last = resolved_by_hand(owner, &clone, &last);
    (
        last,
        Counts {
            risk: "hard the parser's count".to_owned(),
            reviewers: "review 1 codex cursor opus; check 2 codex; check 3 codex; panel 4 codex cursor opus; check 6 codex".to_owned(),
            contested: 2,
            settled: "accepted 2 agreed 2 majority 0 tie 0 dropped 1".to_owned(),
            rounds: 3,
            blocking: 2,
            other: 0,
            capped: 1,
            decided_alone: 1,
        },
    )
}

/// The target merged in after the last fix `fix`, resolved by hand: a round of
/// its own by `resolution`, and its one check. The merge.
fn resolved_by_hand(owner: &Owner, clone: &Path, fix: &str) -> String {
    let (harness, file) = (owner.session.harness, format!("{}.txt", owner.step));
    advance(harness, project_of(owner.pr), &file, "theirs\n");
    git(clone, &["fetch", "--quiet", "origin", "main"]);
    // Git leaves this a conflict; the owner's commit keeps both sides.
    let ours = [
        "merge",
        "--quiet",
        "-s",
        "ours",
        "--no-commit",
        "origin/main",
    ];
    git(clone, &ours);
    commit(clone, &file, "counted from 1, header first\ntheirs\n");
    let head = push(harness, clone, owner.pr);
    let round = reserve(owner, "round");
    let found = owner.verb("resolution", &["--round", &round, "--prs", owner.pr]);
    assert_eq!(found[1], format!("read {} {fix} {head} {file}", owner.pr));
    owner.post(&format!("findings-{round}.md"));
    let answers = format!("answers-{round}.md");
    let text = format!("## 1. fixed in {head}: resolved by owner; both sides kept\n");
    write(owner, &answers, &text);
    owner.post(&answers);
    owner.check_after(&round, fix);
    owner.green(&head);
    head
}

/// Round 1 at `first`, to its compiled list: Codex finds two blocking
/// things, accepted; Cursor one that does not block, contested, open after
/// the first discussion round and dropped in the second; Opus none.
fn first_round(owner: &Owner, first: &str) {
    // Round 1: Codex finds two blocking things, Cursor one that does not
    // block, Opus none.
    let panel = &owner.session.harness.panel;
    panel.script("codex", &[Call::Says(CODEX_REVIEW)]);
    panel.script("cursor", &[Call::Says(CURSOR_REVIEW)]);
    panel.script(
        "claude",
        &[Call::Says("result: none\nblocking: 0   not blocking: 0")],
    );
    assert_eq!(reserve(owner, "round-review"), "1");
    for cli in PANEL {
        assert_eq!(
            owner.call_as(cli, "review", ("1", "1"), &[]),
            Some(format!("findings-1-{cli}.md"))
        );
    }
    owner.log("review", "1 ran codex,cursor,opus failed -");

    // Triage: Codex's two accepted, Cursor's contested.
    write(
        owner,
        "triage-1.md",
        &format!(
            "heads: {first}\nreviewers: codex cursor opus\n## 1. accepted: the parser drops a line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n## 2. accepted: the count is off by one\nraised: codex-2\nseverity: blocking\nfix 2a (codex-2): count from 1\nwhy: it counts from 0\n## 3. contested: name it Y\nraised: cursor-1\nseverity: not blocking\nfix 3a (cursor-1): rename X to Y\nwhy: X is the issue's word\n"
        ),
    );
    owner.post("triage-1.md");
    owner.log("triage", "1 accepted 2 contested 1");
    assert_eq!(
        settle(owner, "1").last().map(String::as_str),
        Some("due discuss 1")
    );

    // Discussion 1 splits two to two; discussion 2 drops item 3.
    let thread = "## 3. name it Y\nfix 3a (cursor-1): rename X to Y\n> owner, triage: X is the issue's word\n";
    let mine =
        format!("heads: {first}\n## 3. drop: X is the issue's word\nseverity: not blocking\n");
    panel.script("codex", &[Call::Says(&ballot(3, "keep", false))]);
    panel.script("cursor", &[Call::Says(&ballot(3, "keep", false))]);
    panel.script("claude", &[Call::Says(&ballot(3, "drop", false))]);
    let settled = discuss(owner, ("1", 1), 3, thread, &mine);
    assert_eq!(
        settled.last().map(String::as_str),
        Some("due discuss 2"),
        "{settled:?}"
    );
    let thread =
        format!("{thread}> codex, round 1: keep\n> cursor, round 1: keep\n> opus, round 1: drop\n");
    panel.script("codex", &[Call::Says(&ballot(3, "drop", false))]);
    panel.script("cursor", &[Call::Says(&ballot(3, "keep", false))]);
    panel.script("claude", &[Call::Says(&ballot(3, "drop", false))]);
    let settled = discuss(owner, ("1", 2), 3, &thread, &mine);
    assert_eq!(
        settled.last().map(String::as_str),
        Some("due compile"),
        "{settled:?}"
    );
    assert!(
        settled.contains(&"item\t3\tdrop\t-\t-\tagreed 2".to_owned()),
        "{settled:?}"
    );
    owner.log("settled", &settled[settled.len() - 2]);
    compile(
        owner,
        "1",
        &format!(
            "heads: {first}\n## 1. blocking: the parser drops a line\nb4.txt:1\nit drops the last line\nFix 1a: keep the last line\nsettled: accepted\n## 2. blocking: the count is off by one\nb4.txt:1\nit counts from 0\nFix 2a: count from 1\nsettled: accepted\n"
        ),
        "2 blocking, 0 not blocking",
    );
}

/// Round 1's fixes and two checks by Codex, to the step's 3 review rounds:
/// finding 1 settled, finding 2 still short after both. The last head.
fn checks_to_the_cap(owner: &Owner, clone: &Path, first: &str) -> String {
    // Round 1's fixes; Codex's check settles finding 1 and holds 2 short.
    let second = fix(owner, clone, "1", &[1, 2], "X\nlast\n");
    let says = format!(
        "settled: 1\nlater: none\n{}blocking: 1   not blocking: 0",
        still_short(1)
    );
    assert_eq!(check(owner, "1", "1,2", first, &says), "2");

    // Round 2's fix; the check holds finding 2 short again, its second
    // check round and the step's third review round.
    let third = fix(owner, clone, "2", &[2], "X\nlast\ncount 1\n");
    let says = format!(
        "settled: none\nlater: none\n{}blocking: 1   not blocking: 0",
        still_short(2)
    );
    assert_eq!(check(owner, "2", "2", &second, &says), "3");
    third
}

/// The panel round at `third`: finding 2 once to the panel, which keeps it.
fn the_panel(owner: &Owner, third: &str) {
    // The panel round: finding 2 once to the panel, which keeps it.
    let panel_round = reserve(owner, "round");
    assert_eq!(panel_round, "4");
    write(
        owner,
        "triage-4.md",
        &format!(
            "heads: {third}\nreviewers: codex cursor opus\n## 2. contested: the count still skips the header\nraised: check-2\nseverity: blocking\nfix 2a (check-2): count from 1\nwhy: the owner counts the header on purpose; Codex holds it short twice\n"
        ),
    );
    owner.post("triage-4.md");
    owner.log("triage", "4 accepted 0 contested 1");
    assert_eq!(
        settle(owner, "4").last().map(String::as_str),
        Some("due discuss 1")
    );
    let thread = "## 2. the count still skips the header\nfix 2a (check-2): count from 1\n> owner, triage: the header counts on purpose\n";
    let mine =
        format!("heads: {third}\n## 2. drop: the header counts on purpose\nseverity: blocking\n");
    for program in ["codex", "cursor", "claude"] {
        owner
            .session
            .harness
            .panel
            .script(program, &[Call::Says(&ballot(2, "keep", true))]);
    }
    let settled = discuss(owner, ("4", 1), 2, thread, &mine);
    assert_eq!(
        settled.last().map(String::as_str),
        Some("due compile"),
        "{settled:?}"
    );
    owner.log("settled", &settled[settled.len() - 2]);
    compile(
        owner,
        "4",
        &format!(
            "heads: {third}\n## 2. blocking: the count still skips the header\nb4.txt:1\nit counts the header as 0\nFix 2a: count from 1\nsettled: agreed in round 1\n"
        ),
        "1 blocking, 0 not blocking",
    );
}
