//! The two ways a message reaches a session (#9734).
//!
//! `loop-answer`, `loop-grant`, `loop-hold` and `loop-word` record the
//! operator's input, each only when the invoking host's transcript holds it
//! as the operator's own turn. `loop-report` records an agent's report with
//! the origin the host gives for the agent. The session reads both by
//! `inbox`, which keeps them apart: a report is evidence, whatever it says.

use super::{
    InboxArgs, LoopReportArgs, LoopWordArgs, Outcome, Run, Verb,
    binding::Pace,
    fixing::{attempt_brief, outstanding},
    granting::{protocol_two, read_ledger},
    ledger::{RUN_TSV, ledger, questions, read_pairs, session_run},
    operator_answers::hold_ledger,
    watching::{agent_brief, agent_origin, driver_transcript, session_dir_of},
    write_atomic,
};
use larch_core::implement_epic::{
    brief::{Role, description},
    cost::owner_step,
    evidence::Evidence,
    operator_answers::Answered,
    origins::{
        INPUTS, Input, REPORTS, Reported, Row, WORDS, answering, failed_clone, operator_inputs,
        parse_inputs, parse_reported, parse_words, put_word, render_inputs, render_reported,
        render_words, said,
    },
    utc_now,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The operator's inputs in this host's own transcript.
///
/// # Errors
/// Names a transcript that can't be found or read.
pub(super) fn host_inputs() -> Result<Vec<Input>, String> {
    let path = driver_transcript(None)?;
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(operator_inputs(&String::from_utf8_lossy(&bytes)))
}

/// The rows of the loop directory `dir`'s `inputs.tsv`.
///
/// # Errors
/// Names an `inputs.tsv` that can't be read or is malformed.
pub(super) fn read_inputs(dir: &Path) -> Result<Vec<Row>, String> {
    parse_inputs(&read_ledger(&dir.join(INPUTS))?)
}

/// Write `rows` as `dir`'s `inputs.tsv`, under the ledger lock the caller
/// holds.
///
/// # Errors
/// Fails on a write that fails.
pub(super) fn write_inputs(dir: &Path, rows: &[Row]) -> Result<(), String> {
    write_atomic(&dir.join(INPUTS), &render_inputs(rows))
}

/// Take the operator input that gives `answer` to `reference` as `run` asks
/// it, under the ledger lock the caller holds, before the answer is
/// recorded. An input answers a ref once: one taken for an earlier asking is
/// stale. `recorded` says whether the run has an answer to the ref already;
/// without one, an input taken for this run is a recording cut short.
///
/// # Errors
/// Says that no input answers it, or names an `inputs.tsv` fault.
pub(super) fn take_input(
    dir: &Path,
    inputs: &[Input],
    (run, reference, answer): (&str, &str, &str),
    bound: Option<&str>,
    recorded: bool,
) -> Result<(), String> {
    let mut rows = read_inputs(dir)?;
    let taken = |input: &Input| {
        rows.iter()
            .find(|row| row[0] == input.id && row[1] == reference)
    };
    let input = answering(inputs, reference, answer, bound, |input| {
        taken(input).is_none_or(|row| row[2] == run && !recorded)
    })?;
    if taken(input).is_some() {
        return Ok(());
    }
    rows.push(vec![input.id.clone(), reference.to_owned(), run.to_owned()]);
    write_inputs(dir, &rows)
}

/// Add the operator's `words` to `words.tsv` as `kind`, under the ledger
/// lock the caller holds: the row's `w<n>`.
///
/// # Errors
/// Names a `words.tsv` fault.
pub(super) fn add_word(dir: &Path, kind: &str, input: &str, words: &str) -> Result<String, String> {
    let path = dir.join(WORDS);
    let mut rows = parse_words(&read_ledger(&path)?)?;
    let (word, new) = put_word(&mut rows, kind, input, words);
    if new {
        write_atomic(&path, &render_words(&rows))?;
    }
    Ok(word)
}

fn need_two(verb: &str, dir: &Path) -> Result<(), String> {
    if protocol_two(dir) {
        Ok(())
    } else {
        Err(format!(
            "{verb} refused: {} is no protocol-2 loop directory",
            dir.display()
        ))
    }
}

pub fn word(args: &LoopWordArgs) -> Verb {
    Ok(Outcome::ok(record_word(
        &args.dir,
        &args.words,
        &host_inputs()?,
        &Pace::real(),
    )?))
}

/// `loop-word`: record the operator's `words` for the session.
///
/// # Errors
/// Refuses words `inputs` does not hold as the operator's, no protocol-2
/// loop, and a ledger fault; each writes nothing.
pub fn record_word(
    dir: &Path,
    words: &str,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    need_two("loop-word", dir)?;
    let refused = |why: String| format!("loop-word refused: {why}; nothing recorded");
    let _lock = hold_ledger(pace, dir).map_err(refused)?;
    let input = said(inputs, words).map_err(refused)?;
    let word = add_word(dir, "word", &input.id, words).map_err(refused)?;
    Ok(vec![format!("word {word}")])
}

/// The run of the session under way in the loop directory `dir`.
fn running(dir: &Path) -> Result<Option<PathBuf>, String> {
    let rows = ledger(dir)?;
    let epic = fs::read_to_string(dir.join("epic")).unwrap_or_default();
    Ok(rows
        .last()
        .filter(|last| last.verdict == "-")
        .and_then(|last| session_run(dir, None, epic.trim(), last.session, &last.id)))
}

pub fn report(args: &LoopReportArgs) -> Verb {
    let host = session_dir_of(&driver_transcript(None)?);
    Ok(Outcome::ok(record_report(
        &args.dir,
        &args.agent,
        &args.report,
        &host,
        &Pace::real(),
    )?))
}

/// `loop-report`: record the report of the agent `agent`, with its
/// description and its starters', and the brief it was started with, as the
/// host's session directory `host` gives them; one the host does not give is
/// recorded as `unknown`.
///
/// # Errors
/// Refuses a blank or malformed agent id, a blank report, no protocol-2
/// loop, and a ledger fault; each records nothing.
pub fn record_report(
    dir: &Path,
    agent: &str,
    text: &str,
    host: &Path,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    need_two("loop-report", dir)?;
    let refused = |why: String| format!("loop-report refused: {why}; nothing recorded");
    if !larch_core::implement_epic::is_token(agent) {
        return Err(refused(format!("`{agent}` is no agent id")));
    }
    if text.trim().is_empty() {
        return Err(refused("the report is blank".to_owned()));
    }
    let _lock = hold_ledger(pace, dir).map_err(refused)?;
    let path = dir.join(REPORTS);
    let mut rows = read_ledger(&path)
        .and_then(|text| parse_reported(&text))
        .map_err(refused)?;
    let report = format!("r{}", rows.len() + 1);
    let run = running(dir).map_err(refused)?;
    let file = dir.join("reports").join(format!("{report}.md"));
    fs::create_dir_all(dir.join("reports")).map_err(|error| refused(error.to_string()))?;
    // The text first: a row always has its file.
    write_atomic(&file, text).map_err(refused)?;
    let from =
        agent_origin(host, agent).map_or_else(|_| "unknown".to_owned(), |chain| chain.join(" < "));
    let line = format!("report {report} {from}");
    rows.push(Reported {
        report,
        agent: agent.to_owned(),
        from,
        brief: agent_brief(host, agent).unwrap_or_else(|| "-".to_owned()),
        run: run.map_or_else(|| "-".to_owned(), |run| run.display().to_string()),
        done: "-".to_owned(),
    });
    write_atomic(&path, &render_reported(&rows)).map_err(refused)?;
    Ok(vec![line])
}

/// What a report is to `run`: `None` for plain evidence; for a fixer's
/// failed clone, its step and the message to the step's owner, or why it is
/// late or no failure of this run's.
fn failure(run: &Run, row: &Reported, text: &str) -> Option<Result<(String, String), String>> {
    let (round, attempt) = failed_clone(text)?;
    let chain: Vec<&str> = row.from.split(" < ").collect();
    let (fixer, step) = match chain[..] {
        [fixer, owner, ..] => (fixer, owner_step(owner)?),
        _ => return None,
    };
    if fixer != description(step, Role::Fixer, round) {
        return None;
    }
    let ours = chain.get(2) == Some(&format!("session {}", run.session().0).as_str())
        && fs::canonicalize(&row.run).ok() == fs::canonicalize(&run.dir).ok();
    Some(if ours {
        run.step_dir(step)
            .and_then(|dir| {
                // The brief the host started it with says which attempt it
                // is, not the report.
                let own = fs::canonicalize(&row.brief).is_ok_and(|brief| {
                    fs::canonicalize(attempt_brief(&dir, round, attempt))
                        .is_ok_and(|its| its == brief)
                });
                if own {
                    outstanding(&dir, round, attempt)
                } else {
                    Err(format!(
                        "its agent was not started as fix {round} attempt {attempt}"
                    ))
                }
            })
            .map(|()| {
                let message = format!(
                    "{fixer}: clone failed: fixer-{round}.md attempt {attempt}: see its report"
                );
                (step.to_owned(), message)
            })
    } else {
        Err("another session's fixer".to_owned())
    })
}

/// Why an answer with a listed question's ref and words is not its own.
pub(super) const UNMATCHED: &str = "an answer to a question of the same ref and words is recorded, and nothing shows that it was given to this one: ask the operator again";

pub fn inbox(args: &InboxArgs) -> Verb {
    let run = Run::open(&args.run)?;
    Ok(Outcome::ok(read_inbox(&run, &args.done, &Pace::real())?))
}

/// `inbox`: mark the rows `done` names as acted on, then print what waits
/// for the session of `run`, tab-separated and apart by origin: `answer <q>
/// <words>` for each listed question with an open recorded answer,
/// `unmatched <q> <why>` for one that only words tie to an answer, `word
/// <w> <kind> <words>`, then `failure <r> <step> <message to its owner>`,
/// `late <r> <why>` and `report <r> <from> <file>`; `empty` when nothing
/// waits. A row stays until it is marked, over a change of session.
///
/// # Errors
/// Refuses a run of no loop, a `done` id not recorded, and a ledger fault.
pub fn read_inbox(run: &Run, done: &[String], pace: &Pace) -> Result<Vec<String>, String> {
    let pairs = read_pairs(&run.dir.join(RUN_TSV));
    let dir = pairs
        .get("loop")
        .map(PathBuf::from)
        .ok_or_else(|| "inbox: the run names no loop".to_owned())?;
    let _lock = hold_ledger(pace, &dir)?;
    let mut words = parse_words(&read_ledger(&dir.join(WORDS))?)?;
    let mut reports = parse_reported(&read_ledger(&dir.join(REPORTS))?)?;
    let now = utc_now();
    for id in done {
        let cell = words
            .iter_mut()
            .find(|row| row.word == *id)
            .map(|row| &mut row.done)
            .or_else(|| {
                reports
                    .iter_mut()
                    .find(|row| row.report == *id)
                    .map(|row| &mut row.done)
            })
            .ok_or_else(|| format!("inbox: no {id} is recorded; nothing marked"))?;
        if cell == "-" {
            cell.clone_from(&now);
        }
    }
    if !done.is_empty() {
        write_atomic(&dir.join(WORDS), &render_words(&words))?;
        write_atomic(&dir.join(REPORTS), &render_reported(&reports))?;
    }
    let answered = Evidence::<Answered>::read(&dir)?;
    let mut lines = Vec::new();
    for row in questions(Some(&run.dir)) {
        let asked = super::issuing::occurrence(&dir, Some(&run.dir), &row)?;
        if let Some(answer) = answered.to(&asked) {
            lines.push(format!("answer\t{}\t{}", row.reference, answer.answer));
        } else if answered.unmatched(&asked) {
            lines.push(format!("unmatched\t{}\t{UNMATCHED}", row.reference));
        }
    }
    lines.extend(
        words
            .iter()
            .filter(|row| row.done == "-")
            .map(|row| format!("word\t{}\t{}\t{}", row.word, row.kind, row.words)),
    );
    // A failure relayed twice is one failure: its first report's.
    let mut failures = Vec::new();
    for row in &reports {
        let file = dir.join("reports").join(format!("{}.md", row.report));
        let text = fs::read_to_string(&file);
        let found = text.as_ref().ok().and_then(|text| failure(run, row, text));
        let found = found.map(|found| {
            found.and_then(|(step, message)| {
                if failures.contains(&message) {
                    return Err("relayed already".to_owned());
                }
                failures.push(message.clone());
                Ok((step, message))
            })
        });
        if row.done != "-" {
            continue;
        }
        let id = &row.report;
        lines.push(match found {
            Some(Ok((step, message))) => format!("failure\t{id}\t{step}\t{message}"),
            Some(Err(why)) => format!("late\t{id}\t{why}"),
            None => format!("report\t{id}\t{}\t{}", row.from, file.display()),
        });
    }
    if lines.is_empty() {
        lines.push("empty".to_owned());
    }
    Ok(lines)
}

/// Inputs that prove `answer` to `reference` for a test of what follows the
/// proof: one `AskUserQuestion` answer of its own id, its question naming
/// the ref and holding each of its bindings.
#[cfg(test)]
pub fn answered_here(dir: &Path, reference: &str, answer: &str) -> Vec<Input> {
    use larch_core::implement_epic::operator_answers::{BOUND, lift_suffix, parse_bound};
    let bound = parse_bound(&fs::read_to_string(dir.join(BOUND)).unwrap_or_default());
    let binds: String = bound
        .unwrap_or_default()
        .iter()
        .map(|row| lift_suffix(&row.pr, &row.head))
        .collect();
    let taken = fs::read_to_string(dir.join(INPUTS)).unwrap_or_default();
    vec![Input {
        id: format!("test-{}", taken.lines().count()),
        asked: Some(format!("{reference}: {binds}")),
        text: answer.to_owned(),
    }]
}

/// The operator's typed message `words`, for a test.
#[cfg(test)]
pub fn typed_here(words: &str) -> Vec<Input> {
    vec![Input {
        id: format!("typed {words}"),
        asked: None,
        text: words.to_owned(),
    }]
}
