//! The transcripts of a session's step owners and skill-step agents (#9220):
//! what filled an owner's context and where it waited, and how a skill step's
//! agent handed off and whom it was told waits.
//!
//! A transcript is read as the drivers' are. Beside counts, times and ids the
//! tables hold only the names of what a call ran, the agent a wait notice
//! names, and the values of a hand-off's `finished:`, `waiting:` and
//! `waiting for:` lines.

use super::{
    Found, dash, dashes,
    lines::{Call, Driver, Line, Source, Transcript},
    plain_id, utc,
};
use crate::{
    audit_epic_run::read::{
        Session,
        costs::{Row, cell},
        shell::ran,
    },
    implement_epic::cost::waiting_notices,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const CONTEXT_COLUMNS: [&str; 10] = [
    "session",
    "agent",
    "item",
    "description",
    "transcript",
    "kind",
    "name",
    "times",
    "characters",
    "reread",
];
pub const GAP_COLUMNS: [&str; 9] = [
    "session",
    "agent",
    "item",
    "description",
    "time",
    "gap",
    "written",
    "kind",
    "name",
];
pub const HANDOFF_COLUMNS: [&str; 7] = [
    "session",
    "agent",
    "item",
    "description",
    "transcript",
    "finished",
    "outstanding",
];
pub const NOTICE_COLUMNS: [&str; 7] = [
    "session",
    "agent",
    "item",
    "time",
    "child",
    "child_description",
    "operation",
];

const OWNER: &str = "own";
const SKILL: &str = "skill";

/// The kinds of `owner-contexts.tsv`, in the order of its rows.
const KINDS: [&str; 11] = [
    "operator",
    "agents",
    "handbacks",
    "text",
    "calls",
    "harness",
    "larch",
    "script",
    "command",
    "file",
    "tool",
];

const NANOS: i128 = 1_000_000_000;
/// A request this long after the one before it is no gap; one past it is.
const GAP: i128 = 300 * NANOS;

/// How many agents of one role a session has, and how many were read.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counted {
    pub read: usize,
    pub all: usize,
}

/// One session's rows of its agents' tables, without its key.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentTables {
    pub contexts: Vec<Vec<String>>,
    pub gaps: Vec<Vec<String>>,
    pub handoffs: Vec<Vec<String>>,
    pub notices: Vec<Vec<String>>,
    pub owners: Counted,
    pub skill_agents: Counted,
}

fn rows_of<'a>(session: &'a Session, role: &'a str) -> impl Iterator<Item = &'a Row> {
    session
        .costs
        .iter()
        .flat_map(|costs| &costs.agents)
        .filter(move |row| cell(row, "role") == role)
}

/// The ids of the session's owners and skill-step agents that are plain names.
#[must_use]
pub fn agent_ids(session: &Session) -> BTreeSet<&str> {
    rows_of(session, OWNER)
        .chain(rows_of(session, SKILL))
        .filter_map(|row| plain_id(cell(row, "agent")))
        .collect()
}

/// The ids of the agents that the skill-step agents among `agents`, the
/// session's transcripts by id, were told wait.
#[must_use]
pub fn waiting_children(session: &Session, agents: &BTreeMap<String, String>) -> BTreeSet<String> {
    rows_of(session, SKILL)
        .filter_map(|row| Transcript::read(agents.get(cell(row, "agent"))?))
        .flat_map(|transcript| {
            transcript
                .lines
                .iter()
                .flat_map(|line| waiting_notices(&line.entry))
                .filter_map(|notice| notice.task)
                .filter_map(plain_id)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// What `call` ran, as a kind and a name; a tool of no name when the
/// transcript doesn't hold the call.
fn named(call: Option<&Call>) -> (&'static str, String) {
    let Some(call) = call else {
        return ("tool", dash());
    };
    match call.name.as_str() {
        "Bash" => {
            let (kind, name) = ran(call.input("command"));
            (kind, if name.is_empty() { dash() } else { name })
        }
        "Read" => ("file", file_kind(call.input("file_path"))),
        name => ("tool", name.to_owned()),
    }
}

/// The base name of `path` with each run of digits as `<n>`.
fn file_kind(path: &str) -> String {
    let mut name = String::new();
    let mut in_digits = false;
    for character in path.rsplit('/').next().unwrap_or_default().chars() {
        let digit = character.is_ascii_digit();
        if !digit {
            name.push(character);
        } else if !in_digits {
            name.push_str("<n>");
        }
        in_digits = digit;
    }
    name
}

/// What one source added to an owner's context.
#[derive(Default)]
struct Filled {
    times: usize,
    characters: usize,
    reread: usize,
}

/// `kind name times characters reread` of each source of `transcript`.
fn context_rows(transcript: &Transcript) -> Vec<Vec<String>> {
    let lines = &transcript.lines;
    let compactions: Vec<usize> = (0..lines.len())
        .filter(|at| lines[*at].is_compaction())
        .chain([lines.len()])
        .collect();
    // How many requests were sent up to the line at `at`.
    let sent = |at: usize| {
        transcript
            .requests
            .partition_point(|request| request.first <= at)
    };
    let mut sources: BTreeMap<(usize, String), Filled> = BTreeMap::new();
    for (at, line) in lines.iter().enumerate() {
        let until = compactions[compactions.partition_point(|cut| *cut < at)];
        let after = sent(until) - sent(at);
        for addition in line.additions(Driver::Session, &transcript.calls) {
            let (kind, name) = match addition.source {
                Source::Operator => ("operator", dash()),
                Source::Agents => ("agents", dash()),
                Source::Handbacks => ("handbacks", dash()),
                Source::Text => ("text", dash()),
                Source::Calls => ("calls", dash()),
                Source::Harness => ("harness", dash()),
                Source::Results => {
                    named(addition.result_of.and_then(|id| transcript.calls.get(id)))
                }
            };
            let order = KINDS
                .iter()
                .position(|known| *known == kind)
                .unwrap_or(KINDS.len() - 1);
            let filled = sources.entry((order, name)).or_default();
            filled.times += 1;
            filled.characters += addition.characters;
            filled.reread += addition.characters * after;
        }
    }
    sources
        .into_iter()
        .map(|((order, name), filled)| {
            vec![
                KINDS[order].to_owned(),
                name,
                filled.times.to_string(),
                filled.characters.to_string(),
                filled.reread.to_string(),
            ]
        })
        .collect()
}

/// Nanoseconds as seconds, with no trailing zero.
fn seconds(nanos: i128) -> String {
    let sign = if nanos < 0 { "-" } else { "" };
    let nanos = nanos.unsigned_abs();
    let whole = NANOS.unsigned_abs();
    let text = format!("{sign}{}.{:09}", nanos / whole, nanos % whole);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// `time gap written kind name` of each request of `transcript` sent long
/// after the one before it, or that wrote its context again.
fn gap_rows(transcript: &Transcript) -> Vec<Vec<String>> {
    let lines = &transcript.lines;
    transcript
        .requests
        .iter()
        .zip(transcript.requests.iter().skip(1))
        .filter_map(|(before, sent)| {
            let gap = lines[sent.first]
                .nanos()
                .zip(lines[before.first].nanos())
                .map(|(time, before)| time - before);
            let again = sent.usage.is_rewrite(before.usage.context());
            if !again && gap.is_none_or(|gap| gap <= GAP) {
                return None;
            }
            let last = lines[..sent.first]
                .iter()
                .rev()
                .find_map(|line| line.calls().last());
            let (kind, name) =
                last.map_or_else(|| ("-", dash()), |id| named(transcript.calls.get(id)));
            Some(vec![
                utc(lines[sent.first].time),
                gap.map_or_else(dash, seconds),
                if again {
                    sent.usage.written().to_string()
                } else {
                    dash()
                },
                kind.to_owned(),
                name,
            ])
        })
        .collect()
}

/// An agent's hand-off: its last `SubagentHandback` message, else its last
/// text.
fn handoff(transcript: &Transcript) -> Option<&str> {
    let lines = || transcript.lines.iter().rev();
    let said = |text: &&str| !text.trim().is_empty();
    lines()
        .find_map(|line| {
            line.calls()
                .filter_map(|id| transcript.calls.get(id))
                .filter(|call| call.name == "SubagentHandback")
                .map(|call| call.input("message"))
                .filter(said)
                .last()
        })
        .or_else(|| lines().find_map(|line| line.texts().filter(said).last()))
}

/// `finished outstanding` of a hand-off.
fn handoff_cells(text: &str) -> [String; 2] {
    let values = |key: &'static str| {
        text.lines().filter_map(move |line| {
            let value = line.trim().strip_prefix(key)?.strip_prefix(':')?;
            Some(value.trim())
        })
    };
    let is_some = |item: &&str| !matches!(*item, "" | "-" | "none");
    match values("finished").find(|value| matches!(*value, "yes" | "no")) {
        Some("no") => {
            let left: Vec<&str> = values("waiting")
                .chain(values("waiting for"))
                .flat_map(|value| value.split(','))
                .map(str::trim)
                .filter(is_some)
                .collect();
            let left = if left.is_empty() {
                "none".to_owned()
            } else {
                left.join(",")
            };
            ["no".to_owned(), left]
        }
        Some(finished) => [finished.to_owned(), dash()],
        None if values("stopped").any(|value| is_some(&value)) => ["stopped".to_owned(), dash()],
        None => [dash(), dash()],
    }
}

/// What the agent of `transcript` had last put in the background at `until`.
fn background_operation(transcript: &Transcript, until: i128) -> Option<String> {
    let failed: HashSet<&str> = transcript
        .lines
        .iter()
        .flat_map(Line::failed_calls)
        .collect();
    let mut latest: Option<(i128, &Call)> = None;
    for line in &transcript.lines {
        let Some(time) = line.nanos().filter(|time| *time <= until) else {
            continue;
        };
        let call = |id: &str| transcript.calls.get(id);
        let started = line
            .calls()
            .filter(|id| !failed.contains(id))
            .filter_map(call)
            .filter(|call| call.is_background());
        let moved = line
            .results()
            .filter_map(|(id, text)| Some((call(id)?, text)))
            .filter(|(call, text)| !call.is_background() && line.is_backgrounded(call, text))
            .map(|(call, _)| call);
        for call in started.chain(moved) {
            if latest.is_none_or(|(other, _)| other <= time) {
                latest = Some((time, call));
            }
        }
    }
    let (kind, name) = named(Some(latest?.1));
    Some(format!("{kind} {name}"))
}

/// `time child child_description operation` of each wait notice the agent of
/// `transcript` received; `children` are the transcripts by agent id.
fn notice_rows(transcript: &Transcript, children: &BTreeMap<String, String>) -> Vec<Vec<String>> {
    transcript
        .lines
        .iter()
        .flat_map(|line| waiting_notices(&line.entry).map(move |notice| (line, notice)))
        .map(|(line, notice)| {
            let child = notice.task.and_then(plain_id);
            let operation = child
                .and_then(|child| Transcript::read(children.get(child)?))
                .zip(line.nanos())
                .and_then(|(child, until)| background_operation(&child, until));
            // The summary is `Agent "<description>"`.
            let description = notice
                .summary
                .split_once('"')
                .and_then(|(_, rest)| rest.rsplit_once('"'))
                .map_or_else(dash, |(description, _)| description.to_owned());
            vec![
                utc(line.time),
                child.map_or_else(dash, str::to_owned),
                description,
                operation.unwrap_or_else(|| "unknown".to_owned()),
            ]
        })
        .collect()
}

impl AgentTables {
    /// `session`'s rows, from what was `found` of its owners' and skill-step
    /// agents' transcripts.
    #[must_use]
    pub fn read(session: &Session, found: &Found) -> Self {
        let mut tables = Self::default();
        let cells = |row: &Row, columns: &[&str]| -> Vec<String> {
            columns
                .iter()
                .map(|column| cell(row, column).to_owned())
                .collect()
        };
        let transcript_of = |row: &Row| Transcript::read(found.agents.get(cell(row, "agent"))?);
        for row in rows_of(session, OWNER) {
            let lead = cells(row, &["agent", "item", "description"]);
            let after_lead = |rest: Vec<String>| [lead.clone(), rest].concat();
            tables.owners.all += 1;
            let Some(transcript) = transcript_of(row) else {
                tables
                    .contexts
                    .push(after_lead([vec!["no".to_owned()], dashes(5)].concat()));
                continue;
            };
            tables.owners.read += 1;
            let mut sources = context_rows(&transcript);
            if sources.is_empty() {
                sources.push(dashes(5));
            }
            tables.contexts.extend(
                sources
                    .into_iter()
                    .map(|source| after_lead([vec!["yes".to_owned()], source].concat())),
            );
            tables
                .gaps
                .extend(gap_rows(&transcript).into_iter().map(after_lead));
        }
        for row in rows_of(session, SKILL) {
            let mut lead = cells(row, &["agent", "item", "description"]);
            let transcript = transcript_of(row);
            tables.skill_agents.all += 1;
            tables.skill_agents.read += usize::from(transcript.is_some());
            let read = if transcript.is_some() { "yes" } else { "no" };
            let handed = transcript
                .as_ref()
                .and_then(handoff)
                .map_or_else(|| [dash(), dash()], handoff_cells);
            tables.notices.extend(
                transcript
                    .iter()
                    .flat_map(|transcript| notice_rows(transcript, &found.children))
                    .map(|notice| [&lead[..2], &notice].concat()),
            );
            lead.push(read.to_owned());
            lead.extend(handed);
            tables.handoffs.push(lead);
        }
        tables
    }
}
