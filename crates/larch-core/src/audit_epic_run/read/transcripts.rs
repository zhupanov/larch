//! The drivers' transcripts (#9219): what filled the contexts of a session's
//! two drivers, their compactions, the drain, the operator's messages by
//! time, and the loop driver's turns and requests.
//!
//! [`agents`] reads those of its owners and skill-step agents (#9220).
//!
//! The CLI finds the files, only through the binding `/implement-epic` wrote
//! on this machine, and hands their text over as a [`Found`]. A request
//! counts by the reader the costs are priced with. Nothing of a message's
//! text leaves this module: a table holds counts, times, models, ids, and
//! fixed words.

pub mod agents;
pub mod lines;

use super::{
    Session,
    costs::{Row, cell, checkpoint_rows, drain_rows},
    shell::epic_verbs,
};
use crate::implement_epic::{
    bindings::{Binding, session_number},
    cost::driver::{ROLE as LOOP_ROLE, decode_id},
    is_token, parse_utc,
    records::Fault,
    utc_seconds,
};
use lines::{Driver, SOURCES, Sender, Transcript};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const CONTEXT_COLUMNS: [&str; 12] = [
    "driver",
    "span",
    "from",
    "to",
    "end",
    "operator",
    "agents",
    "handbacks",
    "text",
    "calls",
    "results",
    "harness",
];
pub const COMPACTION_COLUMNS: [&str; 5] = ["driver", "time", "trigger", "before", "after"];
pub const DRIVER_COLUMNS: [&str; 6] = [
    "driver",
    "transcript",
    "opening",
    "drained",
    "context",
    "from",
];
pub const MESSAGE_COLUMNS: [&str; 3] = ["time", "what", "number"];
pub const TURN_COLUMNS: [&str; 5] = ["turn", "time", "prompt", "purpose", "messages"];
pub const REQUEST_COLUMNS: [&str; 8] = [
    "turn", "time", "model", "input", "output", "read", "write5m", "write1h",
];

/// What the CLI found of one session's drivers on this machine.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Found {
    /// The session's binding, when it counts.
    pub binding: Option<Binding>,
    /// The text of each driver's transcript.
    pub loop_driver: Option<String>,
    pub session_agent: Option<String>,
    /// The text of each owner's and skill-step agent's transcript, by id.
    pub agents: BTreeMap<String, String>,
    /// The same of each agent a skill-step agent was told waits.
    pub children: BTreeMap<String, String>,
    /// Why a transcript, or the binding, was refused.
    pub faults: Vec<String>,
}

/// One session's rows of the transcript tables, without its key.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DriverTables {
    pub contexts: Vec<Vec<String>>,
    pub compactions: Vec<Vec<String>>,
    pub drivers: Vec<Vec<String>>,
    pub messages: Vec<Vec<String>>,
    pub turns: Vec<Vec<String>>,
    pub requests: Vec<Vec<String>>,
    /// Whether a binding of the session counts.
    pub is_bound: bool,
    /// How many of its drivers the binding names, and how many were read.
    pub bound: usize,
    pub read: usize,
}

fn dash() -> String {
    "-".to_owned()
}

fn dashes(count: usize) -> Vec<String> {
    vec![dash(); count]
}

/// Unix milliseconds to the second, `-` for none.
fn utc(time: Option<i64>) -> String {
    time.map_or_else(dash, |time| utc_seconds(time.div_euclid(1000)))
}

/// The session's agents row of `role`, when it has one.
fn agent_row<'a>(session: &'a Session, role: &str) -> Option<&'a Row> {
    session
        .costs
        .iter()
        .flat_map(|costs| &costs.agents)
        .find(|row| cell(row, "role") == role)
}

/// `id`, when it is a plain name: it names a file.
fn plain_id(id: &str) -> Option<&str> {
    Some(id).filter(|id| is_token(id) && !id.contains('.'))
}

/// The id of the session's agent, when it is a plain name.
#[must_use]
pub fn session_agent(session: &Session) -> Option<&str> {
    agent_row(session, "session").and_then(|row| plain_id(cell(row, "agent")))
}

/// The part of a transcript a session's figures count.
struct Part {
    /// Its lines, by index.
    lines: std::ops::Range<usize>,
    /// Its requests, by index.
    requests: std::ops::Range<usize>,
}

/// The interval the loop driver's cost `row` priced: from the request
/// `first_id` to the request `last_id`, and before them what prompted the
/// first. `None` when it is empty.
fn interval(transcript: &Transcript, row: &Row) -> Option<Part> {
    let find = |column: &str| {
        let id = Some(cell(row, column)).filter(|id| *id != "-")?;
        let id = decode_id(id)?;
        transcript
            .requests
            .iter()
            .position(|sent| sent.usage.id == id)
    };
    let (first, last) = (find("first_id")?, find("last_id")?);
    let requests = &transcript.requests;
    // The row's times are whole seconds.
    let second = |request: usize| {
        let time = transcript.lines[requests[request].first].time;
        time.map(|time| time.div_euclid(1000))
    };
    let early = second(first)
        .zip(parse_utc(cell(row, "first")))
        .is_some_and(|(time, from)| time < from);
    let late = second(last)
        .zip(parse_utc(cell(row, "last")))
        .is_some_and(|(time, to)| time > to);
    if last < first || early || late {
        return None;
    }
    let before = first.checked_sub(1).map(|before| &requests[before]);
    let after = before.map_or(0, |before| before.last + 1);
    // The request before may run on past the prompt.
    let earliest = before.map_or(0, |before| before.first + 1);
    let prompt = (earliest..requests[first].first).rfind(|at| {
        matches!(
            transcript.lines[*at].message(Driver::Loop),
            Some((Sender::Operator, _))
        )
    });
    Some(Part {
        lines: prompt.unwrap_or(after)..requests[last].last + 1,
        requests: first..last + 1,
    })
}

/// A driver's rows of `contexts.tsv`: `part` split at the first line at or
/// after the session's first checkpoint, and at each compaction.
fn context_rows(
    transcript: &Transcript,
    part: &Part,
    driver: Driver,
    first_checkpoint: Option<i64>,
) -> Vec<Vec<String>> {
    let lines = &transcript.lines;
    let checkpoint = first_checkpoint.and_then(|checkpoint| {
        part.lines.clone().find(|at| {
            lines[*at]
                .time
                .is_some_and(|time| time.div_euclid(1000) >= checkpoint)
        })
    });
    let cuts = part
        .lines
        .clone()
        .skip(1)
        .filter_map(|at| {
            if lines[at].is_compaction() {
                Some((at, "compaction"))
            } else {
                (Some(at) == checkpoint).then_some((at, "first checkpoint"))
            }
        })
        .chain([(part.lines.end, "end")]);
    let mut start = part.lines.start;
    cuts.zip(1..)
        .map(|((until, end), span): (_, usize)| {
            let within = &lines[start..until];
            start = until;
            let mut added = [0; SOURCES];
            for line in within {
                for addition in line.additions(driver, &transcript.calls) {
                    added[addition.source as usize] += addition.characters;
                }
            }
            let mut row = vec![
                driver.as_str().to_owned(),
                span.to_string(),
                utc(within.iter().find_map(|line| line.time)),
                utc(within.iter().rev().find_map(|line| line.time)),
                end.to_owned(),
            ];
            row.extend(added.iter().map(usize::to_string));
            row
        })
        .collect()
}

/// A driver's rows of `compactions.tsv`.
fn compaction_rows(transcript: &Transcript, part: &Part, driver: Driver) -> Vec<Vec<String>> {
    transcript.lines[part.lines.clone()]
        .iter()
        .filter(|line| line.is_compaction())
        .map(|line| {
            let said = |name: &str| line.entry.pointer(&format!("/compactMetadata/{name}"));
            let tokens = |name: &str| {
                said(name)
                    .and_then(Value::as_u64)
                    .map_or_else(dash, |tokens| tokens.to_string())
            };
            vec![
                driver.as_str().to_owned(),
                utc(line.time),
                // A fixed word, never whatever the transcript holds.
                said("trigger")
                    .and_then(Value::as_str)
                    .filter(|trigger| matches!(*trigger, "auto" | "manual"))
                    .map_or_else(dash, str::to_owned),
                tokens("preTokens"),
                tokens("postTokens"),
            ]
        })
        .collect()
}

/// What the results of a session agent's `checkpoint` calls said.
enum Drain {
    /// The first `driver <tokens> over`: its time and its tokens.
    Over(Option<i64>, u64),
    /// Every checkpoint said `ok`.
    Never,
    Unknown,
}

/// The verdicts a checkpoint of `epic` printed in `text`: under its line
/// `checkpoint <time> <epic>`, the line `driver <tokens> <ok|over>`.
fn verdicts(text: &str, epic: &str) -> Vec<(u64, bool)> {
    let mut ours = false;
    let mut found = Vec::new();
    for line in text.lines() {
        match line.split(' ').collect::<Vec<_>>()[..] {
            ["checkpoint", time, of] if parse_utc(time).is_some() => ours = of == epic,
            ["driver", tokens, verdict @ ("ok" | "over")] if ours => {
                if let Ok(tokens) = tokens.parse() {
                    found.push((tokens, verdict == "over"));
                }
                ours = false;
            }
            _ => {}
        }
    }
    found
}

fn drain(transcript: &Transcript, epic: &str) -> Drain {
    let ran = |id: &str| {
        transcript
            .calls
            .get(id)
            .filter(|call| call.name == "Bash")
            .map_or(0, |call| {
                epic_verbs(call.input("command"))
                    .iter()
                    .filter(|verb| *verb == "checkpoint")
                    .count()
            })
    };
    let mut waiting: BTreeSet<&str> = transcript
        .lines
        .iter()
        .flat_map(lines::Line::calls)
        .filter(|id| ran(id) > 0)
        .collect();
    let (mut told, mut untold) = (false, false);
    for line in &transcript.lines {
        for (id, text) in line.results() {
            // A call the harness did not make is no checkpoint.
            if !waiting.remove(id) || text.starts_with("<tool_use_error>") {
                continue;
            }
            let said = verdicts(&text, epic);
            if let Some((tokens, _)) = said.iter().find(|(_, over)| *over) {
                return Drain::Over(line.time, *tokens);
            }
            told |= !said.is_empty();
            untold |= said.len() < ran(id);
        }
    }
    if told && !untold && waiting.is_empty() {
        Drain::Never
    } else {
        Drain::Unknown
    }
}

/// `drained context from` of the session's agent, by the first that tells:
/// the costs comment's drain line, its transcript, a checkpoint line at or
/// over `limit`.
fn drain_cells(
    session: &Session,
    transcript: Option<&Transcript>,
    epic: &str,
    limit: u64,
) -> [String; 3] {
    let costs = session.costs.as_ref();
    let recorded = costs.map_or_default(drain_rows);
    if let Some([time, context]) = recorded.first().map(Vec::as_slice) {
        return [time.clone(), context.clone(), "recorded".to_owned()];
    }
    match transcript.map_or(Drain::Unknown, |transcript| drain(transcript, epic)) {
        Drain::Over(time, tokens) => {
            return [utc(time), tokens.to_string(), "transcript".to_owned()];
        }
        Drain::Never => return ["none".to_owned(), dash(), dash()],
        Drain::Unknown => {}
    }
    costs
        .map_or_default(checkpoint_rows)
        .into_iter()
        .find_map(|row| {
            let [time, _, context, ..] = &row[..] else {
                return None;
            };
            let over = context.parse::<u64>().is_ok_and(|tokens| tokens >= limit);
            over.then(|| [time.clone(), context.clone(), "checkpoint".to_owned()])
        })
        .unwrap_or_else(|| [dash(), dash(), dash()])
}

/// Whether an agent's `prompt` names `epic`: by its reference, or by its loop
/// directory, where the brief the loop driver points a session agent at lies.
fn names_epic(prompt: &str, epic: &str, loop_dir: &str) -> bool {
    let loop_name = loop_dir.rsplit('/').find(|name| !name.is_empty());
    prompt
        .split(|character: char| character.is_whitespace() || "\"'`()<>,;/".contains(character))
        .any(|word| Some(word) == loop_name)
        || prompt.match_indices(epic).any(|(at, _)| {
            // An owner's or a project's name may hold any of these.
            let named =
                |character: char| character.is_ascii_alphanumeric() || "-_./".contains(character);
            !prompt[..at].ends_with(named)
                && !prompt[at + epic.len()..]
                    .starts_with(|next: char| next.is_ascii_alphanumeric() || next == '_')
        })
}

/// The rows of `messages.tsv`: the operator's messages by time alone, and the
/// session agents started for the audited epic.
fn message_rows(transcript: &Transcript, epic: &str, loop_dir: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for line in &transcript.lines {
        if matches!(line.message(Driver::Loop), Some((Sender::Operator, _))) {
            rows.push(vec![utc(line.time), "operator".to_owned(), dash()]);
        }
        for id in line.calls() {
            let call = &transcript.calls[id];
            if let Some(number) = session_number(call.input("description"))
                && call.is_agent()
                && names_epic(call.input("prompt"), epic, loop_dir)
            {
                rows.push(vec![
                    utc(line.time),
                    "session".to_owned(),
                    number.to_string(),
                ]);
            }
        }
    }
    rows
}

/// What began a turn; the first in this order names it.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Prompt {
    Operator,
    Answer,
    Checkpoint,
    Relay,
    Notice,
}

impl Prompt {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::Answer => "answer",
            Self::Checkpoint => "checkpoint",
            Self::Relay => "relay",
            Self::Notice => "notice",
        }
    }
}

/// The requests from the inputs that began them to the next inputs.
struct Turn {
    /// Each input and its time.
    inputs: Vec<(Prompt, Option<i64>)>,
    requests: Vec<usize>,
}

/// The loop driver's turns over its whole transcript. `agents` are the ids
/// of session agents, beside those the transcript shows it start.
fn turns(transcript: &Transcript, agents: &BTreeSet<&str>) -> Vec<Turn> {
    let mut agents = agents.clone();
    let mut turns: Vec<Turn> = Vec::new();
    let mut inputs = Vec::new();
    for (at, line) in transcript.lines.iter().enumerate() {
        if let Some(request) = line
            .request
            .filter(|request| transcript.requests[*request].first == at)
        {
            if turns.is_empty() || !inputs.is_empty() {
                turns.push(Turn {
                    inputs: std::mem::take(&mut inputs),
                    requests: Vec::new(),
                });
            }
            if let Some(turn) = turns.last_mut() {
                turn.requests.push(request);
            }
        }
        for (id, text) in line.results() {
            let Some(call) = transcript.calls.get(id) else {
                continue;
            };
            if call.name == "AskUserQuestion" {
                inputs.push((Prompt::Answer, line.time));
            }
            if call.is_agent() && session_number(call.input("description")).is_some() {
                agents.insert(line.started_agent());
                if line.is_foreground_handback(id, &text) {
                    inputs.push((Prompt::Checkpoint, line.time));
                }
            }
        }
        let prompt = match line.message(Driver::Loop) {
            Some((Sender::Operator, _)) => Prompt::Operator,
            Some((Sender::Handback, _)) if agents.contains(line.from()) => Prompt::Checkpoint,
            Some((Sender::Handback | Sender::Agent, _)) => Prompt::Relay,
            Some((Sender::Notice, _)) => Prompt::Notice,
            Some((Sender::Harness, _)) | None => continue,
        };
        inputs.push((prompt, line.time));
    }
    turns
}

/// What the loop driver did of the run's in `requests`, in a fixed order.
fn purpose(transcript: &Transcript, requests: &[usize]) -> String {
    const VERBS: [(&str, &str); 5] = [
        ("loop-start", "start"),
        ("loop-end", "end"),
        ("loop-answer", "answer"),
        ("loop-grant", "grant"),
        ("loop-hold", "hold"),
    ];
    let mut done: BTreeSet<usize> = BTreeSet::new();
    for request in requests {
        let sent = &transcript.requests[*request];
        let calls = transcript.lines[sent.first..=sent.last]
            .iter()
            .filter(|line| line.request == Some(*request))
            .flat_map(lines::Line::calls);
        for call in calls.map(|id| &transcript.calls[id]) {
            match call.name.as_str() {
                "Bash" => {
                    done.extend(
                        epic_verbs(call.input("command"))
                            .iter()
                            .filter_map(|ran| VERBS.iter().position(|(verb, _)| verb == ran)),
                    );
                }
                "AskUserQuestion" => {
                    done.insert(VERBS.len());
                }
                "SendMessage" => {
                    done.insert(VERBS.len() + 1);
                }
                _ => {}
            }
        }
    }
    let words: Vec<&str> = VERBS
        .iter()
        .map(|(_, word)| *word)
        .chain(["ask", "relay"])
        .enumerate()
        .filter(|(at, _)| done.contains(at))
        .map(|(_, word)| word)
        .collect();
    words.join(",")
}

/// The rows of `loop-turns.tsv` and `loop-requests.tsv`, for the interval's
/// `priced` requests.
fn turn_rows(
    transcript: &Transcript,
    priced: &std::ops::Range<usize>,
    agents: &BTreeSet<&str>,
) -> (Vec<Vec<String>>, Vec<Vec<String>>) {
    let (mut rows, mut requests) = (Vec::new(), Vec::new());
    for (turn, number) in turns(transcript, agents).iter().zip(1_usize..) {
        let own: Vec<usize> = turn
            .requests
            .iter()
            .copied()
            .filter(|request| priced.contains(request))
            .collect();
        let time_of = |request: usize| transcript.lines[transcript.requests[request].first].time;
        // The first input of the kind that names the turn.
        let prompt = turn.inputs.iter().min_by_key(|(prompt, _)| *prompt);
        let messages: Vec<String> = turn
            .inputs
            .iter()
            .filter(|(prompt, _)| matches!(prompt, Prompt::Operator | Prompt::Answer))
            .map(|(prompt, time)| format!("{}@{}", prompt.as_str(), utc(*time)))
            .collect();
        rows.push(vec![
            number.to_string(),
            utc(prompt.map_or_else(
                || turn.requests.first().and_then(|first| time_of(*first)),
                |(_, time)| *time,
            )),
            prompt
                .map_or("other", |(prompt, _)| prompt.as_str())
                .to_owned(),
            purpose(
                transcript,
                if own.is_empty() { &turn.requests } else { &own },
            ),
            messages.join(","),
        ]);
        requests.extend(own.iter().map(|request| {
            let usage = &transcript.requests[*request].usage;
            let mut row = vec![
                number.to_string(),
                utc(time_of(*request)),
                usage.model.clone(),
            ];
            row.extend(
                [
                    usage.input,
                    usage.output,
                    usage.cache_read,
                    usage.write_5m,
                    usage.write_1h,
                ]
                .map(|tokens| tokens.to_string()),
            );
            row
        }));
    }
    (rows, requests)
}

impl DriverTables {
    /// `session`'s rows, from what was `found` of its drivers, and a fault
    /// for each refusal. `agents` are the ids of every session's agent, and
    /// `limit` the context at which a session agent drains.
    #[must_use]
    pub fn read(
        session: &Session,
        found: &Found,
        epic: &str,
        agents: &BTreeSet<&str>,
        limit: u64,
    ) -> (Self, Vec<Fault>) {
        let mut tables = Self::default();
        let first_checkpoint = session
            .costs
            .as_ref()
            .map_or_default(checkpoint_rows)
            .iter()
            .filter_map(|row| parse_utc(&row[0]))
            .min();
        for (driver, role, text) in [
            (Driver::Loop, LOOP_ROLE, &found.loop_driver),
            (Driver::Session, "session", &found.session_agent),
        ] {
            let transcript = text.as_deref().and_then(Transcript::read);
            let row = agent_row(session, role);
            let part = transcript.as_ref().and_then(|transcript| match driver {
                Driver::Loop => interval(transcript, row?),
                Driver::Session => Some(Part {
                    lines: 0..transcript.lines.len(),
                    requests: 0..transcript.requests.len(),
                }),
            });
            let unknown = |columns: usize| {
                let mut row = dashes(columns);
                driver.as_str().clone_into(&mut row[0]);
                vec![row]
            };
            let counted = transcript.as_ref().zip(part.as_ref());
            tables.contexts.extend(counted.map_or_else(
                || unknown(CONTEXT_COLUMNS.len()),
                |(transcript, part)| context_rows(transcript, part, driver, first_checkpoint),
            ));
            tables.compactions.extend(counted.map_or_else(
                || unknown(COMPACTION_COLUMNS.len()),
                |(transcript, part)| compaction_rows(transcript, part, driver),
            ));
            let opening = match (&transcript, counted) {
                (Some(_), counted) => counted
                    .and_then(|(transcript, part)| {
                        transcript.requests[part.requests.clone()].first()
                    })
                    .map_or_else(dash, |sent| sent.usage.context().to_string()),
                (None, _) => row.map_or_else(dash, |row| cell(row, "opening").to_owned()),
            };
            let mut cells = vec![
                driver.as_str().to_owned(),
                if transcript.is_some() { "yes" } else { "no" }.to_owned(),
                opening,
            ];
            cells.extend(match driver {
                Driver::Loop => [dash(), dash(), dash()],
                Driver::Session => drain_cells(session, transcript.as_ref(), epic, limit),
            });
            tables.drivers.push(cells);
            tables.read += usize::from(transcript.is_some());
            if driver == Driver::Loop {
                tables.messages = transcript.as_ref().zip(found.binding.as_ref()).map_or_else(
                    || vec![dashes(MESSAGE_COLUMNS.len())],
                    |(transcript, binding)| message_rows(transcript, epic, &binding.loop_dir),
                );
                (tables.turns, tables.requests) = counted.map_or_else(
                    || {
                        (
                            vec![dashes(TURN_COLUMNS.len())],
                            vec![dashes(REQUEST_COLUMNS.len())],
                        )
                    },
                    |(transcript, part)| turn_rows(transcript, &part.requests, agents),
                );
            }
        }
        if let Some(binding) = &found.binding {
            tables.is_bound = true;
            tables.bound = 1 + usize::from(
                session_agent(session)
                    .is_some_and(|id| binding.agents.iter().any(|agent| agent == id)),
            );
        }
        let faults = found
            .faults
            .iter()
            .map(|why| Fault::new(&session.key, "transcript", why, true))
            .collect();
        (tables, faults)
    }
}
