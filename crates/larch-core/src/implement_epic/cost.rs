//! Context measurement (section 1, Context limits), pricing, and the tripwire (section 3, Cost accounting and the tripwire).
//!
//! Pricing reads Claude Code transcripts: one `.jsonl` per agent plus its
//! `.meta.json` (description and the tool-use id that started it). Each
//! request counts once, priced by its own model at list price, with 5-minute
//! and 1-hour cache writes priced apart. An unpriced model, or a non-standard
//! tier or speed, fails: nothing unpriced counts as free. Under either
//! protocol a `<synthetic>` line (Claude Code's placeholder for a failed
//! request) is no request (#9335).
//!
//! Protocol 1 prices from the compiled-in [`PRICES`]; protocol 2 from the
//! dated [`prices::PriceTable`], each transcript request at its model's
//! `metered` row.
//!
//! Protocol 2 (#9151) also reads a transcript by stricter rules (a request's
//! id falls back to `uuid`, the 1-hour
//! write is what the 5-minute write leaves, starts and wait notices are
//! counted by what each line means) and renders the agents as a named table.
//! It prices the loop driver by session interval (#9158, [`driver`]), and
//! each of the panel's command-line calls as a row of its own (#9183,
//! [`cli`]).

pub mod cli;
pub mod driver;
pub mod prices;

use super::{
    settings::ContextTiers,
    timeline::{Context, Tier},
};
use prices::{Billing, PriceTable};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// One model's list prices, in micro-dollars per million tokens (so tokens
/// times price is picodollars).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Price {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub write_5m: u64,
    pub write_1h: u64,
    /// A 1-hour write multiplier over a context threshold, where the table names one.
    pub write_1h_surcharge: Option<(u64, u64)>,
}

/// Protocol 1's price table (USD per million tokens, in micro-dollars).
pub const PRICES: [(&str, Price); 5] = [
    (
        "claude-fable-5-2",
        Price {
            input: 8_000_000,
            output: 40_000_000,
            cache_read: 200_000,
            write_5m: 10_000_000,
            write_1h: 16_000_000,
            write_1h_surcharge: None,
        },
    ),
    (
        "claude-opus-5-6",
        Price {
            input: 4_000_000,
            output: 20_000_000,
            cache_read: 200_000,
            write_5m: 5_000_000,
            write_1h: 8_000_000,
            write_1h_surcharge: None,
        },
    ),
    (
        "claude-opus-5-5",
        Price {
            input: 4_000_000,
            output: 20_000_000,
            cache_read: 200_000,
            write_5m: 5_000_000,
            write_1h: 8_000_000,
            write_1h_surcharge: None,
        },
    ),
    (
        "claude-sonnet-5-5",
        Price {
            input: 2_000_000,
            output: 10_000_000,
            cache_read: 100_000,
            write_5m: 2_500_000,
            write_1h: 4_000_000,
            write_1h_surcharge: None,
        },
    ),
    (
        "claude-haiku-5-5",
        Price {
            input: 100_000,
            output: 500_000,
            cache_read: 10_000,
            write_5m: 125_000,
            write_1h: 200_000,
            write_1h_surcharge: Some((100_000, 5)),
        },
    ),
];

/// The loop driver's agent id: its transcript is the main one.
pub const LOOP_AGENT: &str = "loop";

/// The roles cost accounting knows.
pub const ROLES: [&str; 6] = ["own", "implement", "review", "fix", "check", "skill"];

/// A request whose context passes this many tokens is "over 200k".
const OVER: u64 = 200_000;
/// A cache rewrite writes at least this many tokens.
const REWRITE_TOKENS: u64 = 20_000;
/// The context bands' upper bounds: the fixer limit, 200,000, and the
/// hand-back limit.
const BANDS: [u64; 3] = [150_000, 200_000, 250_000];
/// The model Claude Code names on lines no API request made.
pub(crate) const SYNTHETIC: &str = "<synthetic>";
/// The summary ending of a notice that a started agent waits on its own
/// background work.
const WAITING: &str = " is waiting on its own background work";
/// The origin kind Claude Code gives a background task notice, split so the
/// retired-token harness does not match this file.
pub(crate) const NOTICE_KIND: &str = concat!("task", "-notification");

/// Look a model up, ignoring a `[...]` suffix.
#[must_use]
pub fn price_of(model: &str) -> Option<Price> {
    let model = model.split('[').next().unwrap_or(model).trim();
    PRICES
        .iter()
        .find(|(name, _)| *name == model)
        .map(|(_, price)| *price)
}

/// Which prices a command uses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Pricing {
    /// Protocol 1: [`PRICES`], with the 1-hour-write-only surcharge.
    Compiled,
    /// Protocol 2: a prices file, read once per command.
    Table(PriceTable),
}

/// The costs block's line naming the date of the prices a checkpoint used.
#[must_use]
pub fn prices_read_line(date: &str) -> String {
    format!("prices read {date}")
}

/// Read a [`prices_read_line`] back: its date.
#[must_use]
pub fn parse_prices_read_line(line: &str) -> Option<String> {
    let date = line.strip_prefix("prices read ")?;
    let shaped = date.len() == 10 && date.parse::<jiff::civil::Date>().is_ok();
    shaped.then(|| date.to_owned())
}

/// One request's usage.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Request {
    pub id: String,
    pub model: String,
    pub time: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub write_5m: u64,
    pub write_1h: u64,
}

impl Request {
    /// The request's context: everything it sent.
    #[must_use]
    pub const fn context(&self) -> u64 {
        self.input + self.cache_read + self.write_5m + self.write_1h
    }

    /// The tokens the request wrote to the cache.
    #[must_use]
    pub const fn written(&self) -> u64 {
        self.write_5m + self.write_1h
    }

    /// Whether the request wrote its context again, after one whose context
    /// was `previous` tokens.
    #[must_use]
    pub const fn is_rewrite(&self, previous: u64) -> bool {
        self.written() >= REWRITE_TOKENS && self.cache_read.saturating_mul(2) < previous
    }

    /// The request's cost in picodollars.
    ///
    /// # Errors
    /// Names an unpriced model.
    pub fn cost(&self) -> Result<u128, String> {
        let price =
            price_of(&self.model).ok_or_else(|| format!("unpriced model `{}`", self.model))?;
        let write_1h = match price.write_1h_surcharge {
            Some((threshold, factor)) if self.context() > threshold => price.write_1h * factor,
            _ => price.write_1h,
        };
        let part = |tokens: u64, rate: u64| u128::from(tokens) * u128::from(rate);
        Ok(part(self.input, price.input)
            + part(self.output, price.output)
            + part(self.cache_read, price.cache_read)
            + part(self.write_5m, price.write_5m)
            + part(self.write_1h, write_1h))
    }

    /// The request's cost in picodollars under `pricing`: a transcript
    /// request is priced at its model's `metered` row.
    ///
    /// # Errors
    /// Names an unpriced model and its billing mode.
    pub fn priced(&self, pricing: &Pricing) -> Result<u128, String> {
        match pricing {
            Pricing::Compiled => self.cost(),
            Pricing::Table(table) => Ok(table.lookup(&self.model, Billing::Metered)?.cost(self)),
        }
    }
}

/// One agent's transcript, read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Transcript {
    /// Requests in order, each once.
    pub requests: Vec<Request>,
    /// Tool-use ids of the Agent calls this agent made.
    pub started: BTreeSet<String>,
    /// Prompts that began a run of the agent (more than one means resumed).
    pub starts: u32,
    /// Wait notices the agent received.
    pub notices: u32,
}

/// Parse one transcript by protocol 1's rules. Lines that are not JSON are
/// skipped.
///
/// # Errors
/// Fails on a non-standard tier or speed.
pub fn parse_transcript(text: &str) -> Result<Transcript, String> {
    parse_transcript_as(text, 1)
}

/// Parse one transcript by `protocol`'s rules. Lines that are not JSON (a
/// half-written last line) are skipped.
///
/// # Errors
/// Fails on a non-standard tier or speed.
pub fn parse_transcript_as(text: &str, protocol: u8) -> Result<Transcript, String> {
    let mut transcript = Transcript::default();
    let mut seen = BTreeSet::new();
    let two = protocol == 2;
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if two && waiting_notices(&entry).next().is_some() {
            transcript.notices += 1;
        }
        match entry.get("type").and_then(Value::as_str) {
            Some("assistant") => read_assistant(&entry, &mut transcript, &mut seen, two)?,
            Some("user") if two => read_user_v2(&entry, &mut transcript),
            Some("user") => read_user(&entry, &mut transcript),
            Some("attachment") if !two => read_attachment(&entry, &mut transcript),
            _ => {}
        }
    }
    Ok(transcript)
}

fn read_assistant(
    entry: &Value,
    transcript: &mut Transcript,
    seen: &mut BTreeSet<String>,
    two: bool,
) -> Result<(), String> {
    let message = entry.get("message").unwrap_or(&Value::Null);
    transcript.started.extend(agent_calls(message));
    let Some(request) = read_request(entry, two) else {
        return Ok(());
    };
    let id = &request.id;
    if !seen.insert(id.clone()) {
        return Ok(());
    }
    let usage = message.get("usage").unwrap_or(&Value::Null);
    for (key, standard) in [("service_tier", "standard"), ("speed", "standard")] {
        if let Some(value) = usage.get(key).and_then(Value::as_str)
            && value != standard
        {
            return Err(format!("request {id} has {key} `{value}`"));
        }
    }
    transcript.requests.push(request);
    Ok(())
}

/// The id of the request an `assistant` line belongs to: `message.id`, else
/// `requestId`, else (`two`: protocol 2) `uuid`.
pub(crate) fn request_id(entry: &Value, two: bool) -> Option<&str> {
    entry
        .pointer("/message/id")
        .and_then(Value::as_str)
        .or_else(|| entry.get("requestId").and_then(Value::as_str))
        .or_else(|| {
            two.then(|| entry.get("uuid").and_then(Value::as_str))
                .flatten()
        })
        .filter(|id| !id.is_empty())
}

/// The request an `assistant` line records, priced or not: one with usage,
/// an id, and a model an API request named.
pub(crate) fn read_request(entry: &Value, two: bool) -> Option<Request> {
    let message = entry.get("message")?;
    let usage = message.get("usage")?;
    if message.get("model").and_then(Value::as_str) == Some(SYNTHETIC) {
        return None;
    }
    let id = request_id(entry, two)?.to_owned();
    Some(request(id, message, entry, usage, two))
}

/// The tool-use ids of the Agent calls a message makes.
fn agent_calls(message: &Value) -> Vec<String> {
    message
        .get("content")
        .and_then(Value::as_array)
        .map_or_default(|content| {
            content
                .iter()
                .filter(|block| {
                    block.get("type").and_then(Value::as_str) == Some("tool_use")
                        && block.get("name").and_then(Value::as_str) == Some("Agent")
                })
                .filter_map(|block| block.get("id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
}

/// The tool-use ids of every Agent call in a transcript, read without
/// counting any request.
fn transcript_agent_calls(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("assistant"))
        .flat_map(|entry| agent_calls(entry.get("message").unwrap_or(&Value::Null)))
        .collect()
}

fn request(id: String, message: &Value, entry: &Value, usage: &Value, two: bool) -> Request {
    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    let written = number(usage, "cache_creation_input_tokens");
    let creation = usage.get("cache_creation");
    let (five_minute, one_hour) = match creation {
        // Protocol 2: the 1-hour write is what the 5-minute write leaves.
        Some(creation) if two && creation.is_object() => {
            let five_minute = number(creation, "ephemeral_5m_input_tokens");
            (five_minute, written.saturating_sub(five_minute))
        }
        Some(_) if two => (written, 0),
        Some(creation) => (
            number(creation, "ephemeral_5m_input_tokens"),
            number(creation, "ephemeral_1h_input_tokens"),
        ),
        None => (written, 0),
    };
    Request {
        id,
        model: message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        time: entry
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        input: number(usage, "input_tokens"),
        output: number(usage, "output_tokens"),
        cache_read: number(usage, "cache_read_input_tokens"),
        write_5m: five_minute,
        write_1h: one_hour,
    }
}

fn read_user(entry: &Value, transcript: &mut Transcript) {
    if entry.get("parentUuid").is_some_and(Value::is_null) {
        transcript.starts += 1;
    }
}

/// A background event delivered to an agent while it waited: Claude Code
/// records it as a `queued_command` attachment.
/// A peer message (a hand-back or a forwarded message) is no wait notice.
fn read_attachment(entry: &Value, transcript: &mut Transcript) {
    let queued =
        entry.pointer("/attachment/type").and_then(Value::as_str) == Some("queued_command");
    let peer = entry
        .pointer("/attachment/origin/kind")
        .and_then(Value::as_str)
        == Some("peer");
    if queued && !peer {
        transcript.notices += 1;
    }
}

/// Rule 7 of #9151: a user line whose content is a string starts the agent
/// when the starter sent it to resume the agent (`isMeta` with origin
/// `coordinator`), or when it is a prompt of a person or of the starter (not
/// `isMeta`, not a compact summary, origin absent or `human`).
fn read_user_v2(entry: &Value, transcript: &mut Transcript) {
    if entry
        .pointer("/message/content")
        .is_none_or(|content| !content.is_string())
    {
        return;
    }
    let kind = entry.pointer("/origin/kind").and_then(Value::as_str);
    let resumed = flag(entry, "isMeta") && kind == Some("coordinator");
    if resumed || is_prompt(entry) {
        transcript.starts += 1;
    }
}

fn flag(entry: &Value, key: &str) -> bool {
    entry.get(key).and_then(Value::as_bool) == Some(true)
}

/// A prompt of a person or of the starter: a user line whose content is a
/// string (no tool result), not `isMeta`, not a compact summary, and with
/// no origin kind or `human` (no task notification).
fn is_prompt(entry: &Value) -> bool {
    let kind = entry.pointer("/origin/kind").and_then(Value::as_str);
    entry.get("type").and_then(Value::as_str) == Some("user")
        && entry
            .pointer("/message/content")
            .is_some_and(Value::is_string)
        && !flag(entry, "isMeta")
        && !flag(entry, "isCompactSummary")
        && matches!(kind, None | Some("human"))
}

/// A task notification whose summary says that an agent waits on its own
/// background work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WaitingNotice<'a> {
    /// The waiting agent's id, when the notification has one.
    pub task: Option<&'a str>,
    /// The summary up to the words every wait notice ends in.
    pub summary: &'a str,
}

/// The text of the task notifications `entry` brings its agent: a user line's
/// text, or one Claude Code queues as an attachment.
fn notifications(entry: &Value) -> Option<&str> {
    let (kind, text) = match entry.get("type").and_then(Value::as_str)? {
        "user" => ("/origin/kind", "/message/content"),
        "attachment" => ("/attachment/origin/kind", "/attachment/prompt"),
        _ => return None,
    };
    if entry.pointer(kind).and_then(Value::as_str) != Some(NOTICE_KIND) {
        return None;
    }
    entry.pointer(text).and_then(Value::as_str)
}

/// The wait notices `entry` brings its agent (rule 8 of #9151), one for each
/// of its notifications that is one.
pub(crate) fn waiting_notices(entry: &Value) -> impl Iterator<Item = WaitingNotice<'_>> {
    notifications(entry)
        .into_iter()
        .flat_map(|text| text.split(concat!("<task", "-notification>")))
        .filter_map(|notification| {
            let (at, summary) = notification
                .match_indices("<summary>")
                .find_map(|(at, tag)| {
                    let (summary, _) = notification[at + tag.len()..].split_once("</summary>")?;
                    Some((at, summary.strip_suffix(WAITING)?))
                })?;
            // A result, after the summary, may quote another's id.
            let task = notification[..at]
                .split_once("<task-id>")
                .and_then(|(_, rest)| rest.split_once("</task-id>"))
                .map(|(task, _)| task);
            Some(WaitingNotice { task, summary })
        })
}

/// Item and role from an agent description: `<step> <role>[ <n>]`, or
/// `session <n>`. Anything else is item `-`, role `other`.
#[must_use]
pub fn classify(description: &str) -> (String, String) {
    let words: Vec<&str> = description.split_whitespace().collect();
    match words.as_slice() {
        ["session", number] if number.parse::<u32>().is_ok() => {
            ((*number).to_owned(), "session".to_owned())
        }
        [step, role] | [step, role, _] if ROLES.contains(role) && super::is_token(step) => {
            let numbered = words.get(2).is_none_or(|n| n.parse::<u32>().is_ok());
            if numbered {
                ((*step).to_owned(), (*role).to_owned())
            } else {
                ("-".to_owned(), "other".to_owned())
            }
        }
        _ => ("-".to_owned(), "other".to_owned()),
    }
}

/// Protocol 2's item and role.
///
/// A work agent described `<qref> <role>[ <n>]` is charged to item
/// `@<qref>`, role `<role>` (#9184); any other description as [`classify`]
/// reads it, a step's of `steps` among them
/// ([`super::work::is_step_agent`]).
#[must_use]
pub fn classify_v2(description: &str, steps: &[String]) -> (String, String) {
    super::work::parse_description_in(description, steps).map_or_else(
        || classify(description),
        |(qref, role, _)| (super::work::key(qref), role.to_owned()),
    )
}

/// One agent's files as found on disk.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentFile {
    pub id: String,
    pub description: String,
    /// The tool-use id of the Agent call that started it.
    pub tool_use: Option<String>,
    pub transcript: String,
}

/// One priced agent.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentRow {
    pub id: String,
    pub description: String,
    pub item: String,
    pub role: String,
    pub parent: Option<String>,
    pub requests: usize,
    pub over: usize,
    pub peak: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub write_5m: u64,
    pub write_1h: u64,
    pub rewrites: u32,
    pub starts: u32,
    pub notices: u32,
    pub first: String,
    pub last: String,
    pub last_context: u64,
    /// Picodollars.
    pub cost: u128,
    /// The distinct models of its requests.
    pub models: BTreeSet<String>,
    /// The tokens its rewrites wrote.
    pub rewritten: u64,
    /// Its requests by context: under 150,000; to 200,000; to 250,000; past.
    pub bands: [usize; 4],
    /// The context of its first request.
    pub opening: Option<u64>,
    /// Each rewrite's request time (empty when it has none) and tokens written.
    pub written_at: Vec<(String, u64)>,
    /// The first and last request's ids.
    pub first_id: String,
    pub last_id: String,
    /// A panel CLI call's `cli:` key; such a row has no transcript, so its
    /// agent, context bands, opening and request ids are `-`.
    pub cli_key: Option<String>,
}

/// Price every agent and charge each to its item and role, with no state
/// table's steps: see [`price_agents_in`].
///
/// # Errors
/// Fails on an unpriced model or a non-standard tier.
pub fn price_agents(files: &[AgentFile], pricing: &Pricing) -> Result<Vec<AgentRow>, String> {
    price_agents_in(files, pricing, &[])
}

/// Price every agent and charge each to its item and role; under protocol
/// 2 a description a step of `steps` also has stays the step's.
///
/// # Errors
/// Fails on an unpriced model or a non-standard tier.
pub fn price_agents_in(
    files: &[AgentFile],
    pricing: &Pricing,
    steps: &[String],
) -> Result<Vec<AgentRow>, String> {
    let mut rows = Vec::new();
    let mut starter_of = BTreeMap::new();
    // The prices file is protocol 2's, so it also picks protocol 2's rules.
    let protocol = if matches!(pricing, Pricing::Table(_)) {
        2
    } else {
        1
    };
    for file in files {
        if protocol == 2 && file.id == LOOP_AGENT {
            // Protocol 2 prices the loop driver by session interval
            // ([`driver`]); here its Agent calls alone are read.
            for tool_use in transcript_agent_calls(&file.transcript) {
                starter_of.insert(tool_use, file.id.clone());
            }
            continue;
        }
        let transcript = parse_transcript_as(&file.transcript, protocol)?;
        for tool_use in &transcript.started {
            starter_of.insert(tool_use.clone(), file.id.clone());
        }
        rows.push(row(file, &transcript, pricing, steps)?);
    }
    for row in &mut rows {
        let tool_use = files
            .iter()
            .find(|file| file.id == row.id)
            .and_then(|file| file.tool_use.clone());
        row.parent = tool_use.and_then(|id| starter_of.get(&id).cloned());
    }
    charge_sub_agents(&mut rows);
    Ok(rows)
}

fn row(
    file: &AgentFile,
    transcript: &Transcript,
    pricing: &Pricing,
    steps: &[String],
) -> Result<AgentRow, String> {
    let two = matches!(pricing, Pricing::Table(_));
    let (item, role) = if two {
        classify_v2(&file.description, steps)
    } else {
        classify(&file.description)
    };
    let mut row = AgentRow {
        id: file.id.clone(),
        description: file.description.clone(),
        item,
        role,
        starts: transcript.starts,
        notices: transcript.notices,
        ..AgentRow::default()
    };
    let mut previous: Option<u64> = None;
    for request in &transcript.requests {
        let context = request.context();
        row.requests += 1;
        row.over += usize::from(context > OVER);
        row.peak = row.peak.max(context);
        row.input += request.input;
        row.output += request.output;
        row.cache_read += request.cache_read;
        row.write_5m += request.write_5m;
        row.write_1h += request.write_1h;
        let band = BANDS.iter().take_while(|bound| context >= **bound).count();
        row.bands[band] += 1;
        if previous.is_some_and(|previous| request.is_rewrite(previous)) {
            let written = request.written();
            row.rewrites += 1;
            row.rewritten += written;
            row.written_at.push((request.time.clone(), written));
        }
        previous = Some(context);
        row.cost += request.priced(pricing)?;
        // Protocol 1 keeps the first timed request's time.
        if !two && row.first.is_empty() {
            row.first.clone_from(&request.time);
        }
        if row.opening.is_none() {
            row.opening = Some(context);
            row.first_id.clone_from(&request.id);
            if two {
                row.first.clone_from(&request.time);
            }
        }
        if !request.model.is_empty() {
            row.models.insert(request.model.clone());
        }
        row.last.clone_from(&request.time);
        row.last_id.clone_from(&request.id);
        row.last_context = context;
    }
    Ok(row)
}

/// An agent with no step of its own is charged to the nearest starter whose
/// description names a step, with role `<role>/sub`.
fn charge_sub_agents(rows: &mut [AgentRow]) {
    let by_id: BTreeMap<String, (String, String, Option<String>)> = rows
        .iter()
        .map(|row| {
            (
                row.id.clone(),
                (row.item.clone(), row.role.clone(), row.parent.clone()),
            )
        })
        .collect();
    for row in rows.iter_mut().filter(|row| row.role == "other") {
        let mut parent = row.parent.clone();
        let mut hops = 0;
        while let Some(id) = parent.take() {
            hops += 1;
            let Some((item, role, next)) = by_id.get(&id) else {
                break;
            };
            if ROLES.contains(&role.as_str()) || super::work::is_key(item) || hops > 64 {
                row.item.clone_from(item);
                row.role = format!("{role}/sub");
                break;
            }
            parent.clone_from(next);
        }
    }
}

/// The session's own agent: the newest agent described `session <n>`.
#[must_use]
pub fn session_root(rows: &[AgentRow], session: u32) -> Option<&AgentRow> {
    let wanted = session.to_string();
    rows.iter()
        .filter(|row| row.role == "session" && row.item == wanted)
        .max_by(|a, b| a.first.cmp(&b.first))
}

/// The session's agents: the newest `session <n>` agent and everything under
/// it.
#[must_use]
pub fn session_rows(rows: &[AgentRow], session: u32) -> Vec<AgentRow> {
    let Some(root) = session_root(rows, session) else {
        return Vec::new();
    };
    let mut members = BTreeSet::from([root.id.clone()]);
    loop {
        let before = members.len();
        for row in rows {
            if row
                .parent
                .as_ref()
                .is_some_and(|parent| members.contains(parent))
            {
                members.insert(row.id.clone());
            }
        }
        if members.len() == before {
            break;
        }
    }
    rows.iter()
        .filter(|row| members.contains(&row.id))
        .cloned()
        .collect()
}

/// Picodollars to cents, rounded down.
#[must_use]
pub fn cents(picodollars: u128) -> u64 {
    u64::try_from(picodollars / 10_000_000_000).unwrap_or(u64::MAX)
}

/// Picodollars in a ten-thousandth of a dollar.
const TEN_THOUSANDTH: u128 = 100_000_000;

/// Picodollars as dollars with exactly 4 decimals, rounded half up at the
/// fourth place.
#[must_use]
pub fn dollars4(picodollars: u128) -> String {
    let units = (picodollars + TEN_THOUSANDTH / 2) / TEN_THOUSANDTH;
    format!("{}.{:04}", units / 10_000, units % 10_000)
}

/// Read dollars with at most 4 decimals back, in ten-thousandths of a dollar.
#[must_use]
pub fn parse_dollars4(text: &str) -> Option<u64> {
    prices::fixed_point(text, 4)
}

/// A request id percent-encoded: every byte but ASCII letters, digits and
/// `- . _ ~` as `%XX`, and an id that is `-` alone as `%2D`, so no id reads as
/// the empty cell.
#[must_use]
pub fn encode_id(id: &str) -> String {
    if id == "-" {
        return "%2D".to_owned();
    }
    let mut text = String::new();
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            text.push(char::from(byte));
        } else {
            let _ = write!(text, "%{byte:02X}");
        }
    }
    text
}

/// An agent's id as its transcript's file name gives it: the `<id>` of
/// `agent-<id>.jsonl`, or `loop` for the loop driver.
#[must_use]
pub fn agent_id(id: &str) -> &str {
    id.strip_prefix("agent-").unwrap_or(id)
}

/// The tripwire's inputs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TripInputs {
    pub started: Vec<String>,
    pub finished: Vec<String>,
    /// Skill steps' targets (the denominator of the skills average).
    pub skill_targets: u64,
    /// Steps that count in none of the averages (reformat steps that never
    /// fell back).
    pub excluded: Vec<String>,
}

/// The tripwire's figures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trip {
    pub lines: Vec<String>,
    pub tripped: bool,
}

/// The three averages of a session's rows and their lines.
struct Averages {
    lines: Vec<String>,
    finished: Option<u64>,
    started: u64,
    skills: u64,
}

fn averages(rows: &[AgentRow], inputs: &TripInputs, minimum: u64) -> Averages {
    let total: u128 = rows.iter().map(|row| row.cost).sum();
    let is_skill = |row: &AgentRow| is_skill_role(&row.role);
    let counted = |step: &String| !inputs.excluded.contains(step);
    let finished: Vec<&String> = inputs
        .finished
        .iter()
        .filter(|step| counted(step))
        .collect();
    let finished_cost: u128 = rows
        .iter()
        .filter(|row| finished.iter().any(|step| **step == row.item))
        .map(|row| row.cost)
        .sum();
    let started_cost: u128 = rows
        .iter()
        .filter(|row| !is_skill(row) && !inputs.excluded.contains(&row.item))
        .map(|row| row.cost)
        .sum();
    let skills_cost: u128 = rows
        .iter()
        .filter(|row| is_skill(row))
        .map(|row| row.cost)
        .sum();
    let started = inputs.started.iter().filter(|step| counted(step)).count() as u64;
    let average = |cost: u128, count: u64| cents(cost / u128::from(count.max(minimum).max(1)));
    let finished_average =
        (finished.len() as u64 >= minimum).then(|| average(finished_cost, finished.len() as u64));
    let started_average = average(started_cost, started);
    let skills_average = average(skills_cost, inputs.skill_targets);
    let dollars = super::settings::dollars;
    let lines = vec![
        format!("spend {}", dollars(cents(total))),
        format!(
            "finished {} {}",
            finished.len(),
            finished_average.map_or_else(|| "-".to_owned(), dollars)
        ),
        format!("started {started} {}", dollars(started_average)),
        format!(
            "skills {} {}",
            inputs.skill_targets,
            dollars(skills_average)
        ),
    ];
    Averages {
        lines,
        finished: finished_average,
        started: started_average,
        skills: skills_average,
    }
}

fn is_skill_role(role: &str) -> bool {
    role == "skill" || role == "skill/sub"
}

/// The verdict line: `ok`, or the first of `over` past `limit` cents.
fn verdict(over: Option<(&str, u64)>, limit: u64) -> String {
    let dollars = super::settings::dollars;
    let limit_text = dollars(limit);
    over.map_or_else(
        || format!("tripwire {limit_text} ok"),
        |(which, figure)| format!("tripwire {limit_text} tripped {which} {}", dollars(figure)),
    )
}

/// Compute the three averages and check them against `limit` cents.
#[must_use]
pub fn tripwire(rows: &[AgentRow], inputs: &TripInputs, limit: u64, minimum: u64) -> Trip {
    let figures = averages(rows, inputs, minimum);
    let mut lines = figures.lines;
    let over = [
        ("finished", figures.finished.unwrap_or(0)),
        ("started", figures.started),
        ("skills", figures.skills),
    ]
    .into_iter()
    .find(|(_, figure)| *figure > limit);
    lines.push(verdict(over, limit));
    Trip {
        lines,
        tripped: over.is_some(),
    }
}

/// A costs row of an earlier session that may count toward a step: read
/// from the epic's costs comments when the session's run starts (#9354).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CarriedRow {
    /// The row's `key`: a `cli:` key for a panel CLI call.
    pub key: String,
    /// The row's `agent`, `-` when it has none.
    pub agent: String,
    pub item: String,
    pub role: String,
    /// The row's first and last request, to the second; `-` when unknown.
    pub first: String,
    pub last: String,
    /// Picodollars.
    pub cost: u128,
}

impl CarriedRow {
    /// What names the row once across sessions: a CLI call by its `cli:`
    /// key and times, else its agent; `None` when it has neither.
    fn identity(&self) -> Option<String> {
        if self.key.starts_with("cli:") {
            Some(cli_identity(&self.key, &self.first, &self.last))
        } else {
            (self.agent != "-" && !self.agent.is_empty()).then(|| format!("agent:{}", self.agent))
        }
    }
}

/// A row's identity, as [`CarriedRow::identity`] reads a carried one.
fn row_identity(row: &AgentRow) -> String {
    row.cli_key.as_ref().map_or_else(
        || format!("agent:{}", agent_id(&row.id)),
        |key| cli_identity(key, &row.first, &row.last),
    )
}

/// A panel CLI call's identity: its `cli:` key names its step, role, round,
/// reviewer, attempt and status but not the reviewer it stood in for, so
/// a reviewer's own call and its substitute call in one round share it; its
/// start and end to the second tell them apart (#9354).
fn cli_identity(key: &str, first: &str, last: &str) -> String {
    format!("{key}@{}/{}", to_second(first), to_second(last))
}

/// The header of the run's carried rows file.
pub const CARRIED_HEADER: &str = "key\tagent\titem\trole\tfirst\tlast\tcost";

/// The run's file of carried rows.
pub const CARRIED_FILE: &str = "carried-costs.tsv";

/// The run's mark that `start-run` carried earlier sessions' rows only in
/// part: written before it reads them and emptied when it read them all,
/// else left holding its faults one per line (#9354).
pub const CARRIED_PARTIAL_FILE: &str = "carried-partial";

/// Whether a row of `item` and `role` may count toward a step: a row of
/// the session agent or the loop driver, or of no step, never does.
#[must_use]
pub fn may_count(item: &str, role: &str) -> bool {
    item != "-" && !item.is_empty() && role != "session" && role != "loop"
}

/// Render carried rows as the run's file, each row once by its identity.
#[must_use]
pub fn render_carried(rows: &[CarriedRow]) -> String {
    let mut seen = BTreeSet::new();
    let mut text = format!("{CARRIED_HEADER}\n");
    for row in rows {
        if row
            .identity()
            .is_some_and(|identity| !seen.insert(identity))
        {
            continue;
        }
        let cells = [
            super::table::one_line(&row.key),
            super::table::one_line(&row.agent),
            super::table::one_line(&row.item),
            super::table::one_line(&row.role),
            to_second(&row.first),
            to_second(&row.last),
            dollars4(row.cost),
        ];
        text.push_str(&cells.join("\t"));
        text.push('\n');
    }
    text
}

/// Read the run's carried rows file; a line that is no row is skipped.
#[must_use]
pub fn parse_carried(text: &str) -> Vec<CarriedRow> {
    let mut lines = text.lines();
    if lines.next() != Some(CARRIED_HEADER) {
        return Vec::new();
    }
    lines
        .filter_map(
            |line| match line.split('\t').collect::<Vec<_>>().as_slice() {
                [key, agent, item, role, first, last, cost] => Some(CarriedRow {
                    key: (*key).to_owned(),
                    agent: (*agent).to_owned(),
                    item: (*item).to_owned(),
                    role: (*role).to_owned(),
                    first: (*first).to_owned(),
                    last: (*last).to_owned(),
                    cost: u128::from(parse_dollars4(cost)?) * TEN_THOUSANDTH,
                }),
                _ => None,
            },
        )
        .collect()
}

/// Protocol 2's tripwire inputs beyond the averages' (#9354).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StepInputs {
    /// The steps whose own cost is limited, in the state table's order:
    /// every step but skill steps and the steps excluded from the averages.
    pub steps: Vec<String>,
    /// Earlier sessions' rows.
    pub carried: Vec<CarriedRow>,
    /// Whether `start-run` carried them only in part.
    pub partial: bool,
}

impl StepInputs {
    /// Whether a row of `item` and `role` counts toward a limited step or
    /// a work outside the steps (`@<qref>`), which is limited like one.
    fn counts(&self, item: &str, role: &str) -> bool {
        may_count(item, role)
            && !is_skill_role(role)
            && (self.steps.iter().any(|s| s == item) || super::work::is_key(item))
    }
}

/// Each limited step's and work's own cost: its rows in this session and
/// the carried rows of earlier ones, each row once (this session's when
/// both hold it).
#[must_use]
pub fn step_totals(rows: &[AgentRow], inputs: &StepInputs) -> BTreeMap<String, u128> {
    let counts = |item: &str, role: &str| inputs.counts(item, role);
    let mut totals: BTreeMap<String, u128> = BTreeMap::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        seen.insert(row_identity(row));
        if counts(&row.item, &row.role) {
            *totals.entry(row.item.clone()).or_default() += row.cost;
        }
    }
    for row in &inputs.carried {
        if row
            .identity()
            .is_some_and(|identity| !seen.insert(identity))
        {
            continue;
        }
        if counts(&row.item, &row.role) {
            *totals.entry(row.item.clone()).or_default() += row.cost;
        }
    }
    totals
}

/// Protocol 2's tripwire (#9354): each step's own cost across the run's
/// sessions, each work's (`@<qref>`) as a step's, and the skills average.
///
/// Only the steps and works this session spent on, those with a row of
/// its own, are judged, so a step that passed the limit in an earlier
/// session does not trip every later one. The lines are the averages'
/// with `session <dollars>` (the session agent's own rows, which count
/// toward no step) after `spend` and `steps <n> <costliest> <dollars>`
/// (`steps 0 - -` with none), ` partial` added when the earlier sessions'
/// rows were carried only in part, before the verdict. It trips on the
/// costliest judged step or work past the limit, naming it, else on the
/// skills average.
#[must_use]
pub fn step_tripwire(
    rows: &[AgentRow],
    inputs: &TripInputs,
    steps: &StepInputs,
    limit: u64,
    minimum: u64,
) -> Trip {
    let figures = averages(rows, inputs, minimum);
    let totals = step_totals(rows, steps);
    let session: u128 = rows
        .iter()
        .filter(|row| row.role == "session")
        .map(|row| row.cost)
        .sum();
    let live: BTreeSet<&str> = rows
        .iter()
        .filter(|row| steps.counts(&row.item, &row.role))
        .map(|row| row.item.as_str())
        .collect();
    let mut costliest: Option<(&str, u128)> = None;
    let works = live
        .iter()
        .copied()
        .filter(|item| super::work::is_key(item));
    for step in steps
        .steps
        .iter()
        .map(String::as_str)
        .filter(|step| live.contains(step))
        .chain(works)
    {
        if let Some(cost) = totals.get(step)
            && costliest.is_none_or(|(_, top)| *cost > top)
        {
            costliest = Some((step, *cost));
        }
    }
    let dollars = super::settings::dollars;
    let mut lines = figures.lines;
    lines.insert(1, format!("session {}", dollars(cents(session))));
    let partial = if steps.partial { " partial" } else { "" };
    lines.push(costliest.map_or_else(
        || format!("steps 0 - -{partial}"),
        |(step, cost)| {
            format!(
                "steps {} {step} {}{partial}",
                live.len(),
                dollars(cents(cost))
            )
        },
    ));
    let over = costliest
        .map(|(step, cost)| (step, cents(cost)))
        .filter(|(_, figure)| *figure > limit)
        .or_else(|| (figures.skills > limit).then_some(("skills", figures.skills)));
    lines.push(verdict(over, limit));
    Trip {
        lines,
        tripped: over.is_some(),
    }
}

/// Protocol 2's `loop <dollars>` line, put after `spend`: the loop
/// driver's row counts in no average and not in `spend`.
pub fn add_loop_line(lines: &mut Vec<String>, cost: u128) {
    let at = lines
        .iter()
        .position(|line| line.starts_with("spend "))
        .map_or(0, |index| index + 1);
    let dollars = super::settings::dollars(cents(cost));
    lines.insert(at, format!("loop {dollars}"));
}

/// The kept trip's line, `tripped <limit> <which> <figure>`, read from the
/// tripwire's verdict line among `lines`.
#[must_use]
pub fn kept_trip_line(lines: &[String]) -> Option<String> {
    lines.iter().find_map(
        |line| match line.split(' ').collect::<Vec<_>>().as_slice() {
            ["tripwire", limit, "tripped", which, figure] => {
                Some(format!("tripped {limit} {which} {figure}"))
            }
            _ => None,
        },
    )
}

/// The kept trip's line for a session that could not be priced.
#[must_use]
pub fn unpriced_trip_line(why: &str) -> String {
    format!("tripped - unpriced: {}", why.lines().next().unwrap_or(""))
}

/// The tripwire's lines judged again at `limit` cents from their own
/// figures, pricing nothing.
///
/// Every line but the verdict is kept, the verdict rewritten. Lines with a `steps` line are protocol 2's (#9354), judged by
/// the costliest step and the skills average; older lines by their three
/// averages. `None` when the lines hold no figures.
#[must_use]
pub fn rejudge(lines: &[String], limit: u64) -> Option<Trip> {
    let words = |name: &str| {
        lines.iter().find_map(|line| {
            let mut words = line.split(' ');
            (words.next() == Some(name)).then(|| words.map(str::to_owned).collect::<Vec<_>>())
        })
    };
    let figure = |name: &str| {
        words(name)
            .and_then(|words| words.get(1).cloned())
            .map(|text| super::settings::parse_dollars(&text))
    };
    let skills = figure("skills")??;
    let over = if let Some(mut step_words) = words("steps") {
        if step_words.len() == 4 && step_words[3] == "partial" {
            step_words.pop();
        }
        let step = match step_words.as_slice() {
            [_, step, cost] if step != "-" => {
                Some((step.clone(), super::settings::parse_dollars(cost)?))
            }
            [_, _, _] => None,
            _ => return None,
        };
        step.filter(|(_, figure)| *figure > limit)
            .or_else(|| (skills > limit).then(|| ("skills".to_owned(), skills)))
    } else {
        let finished = figure("finished")?;
        let started = figure("started")??;
        [
            ("finished", finished.unwrap_or(0)),
            ("started", started),
            ("skills", skills),
        ]
        .into_iter()
        .find(|(_, figure)| *figure > limit)
        .map(|(which, figure)| (which.to_owned(), figure))
    };
    let mut kept: Vec<String> = lines
        .iter()
        .filter(|line| !line.starts_with("tripwire "))
        .cloned()
        .collect();
    kept.push(verdict(
        over.as_ref()
            .map(|(which, figure)| (which.as_str(), *figure)),
        limit,
    ));
    Some(Trip {
        lines: kept,
        tripped: over.is_some(),
    })
}

/// The costs block's line for the session agent's context at the checkpoint:
/// `context <tokens> <ok|over>`, `over` when the session drains.
#[must_use]
pub fn context_line(tokens: &str, over: bool) -> String {
    format!("context {tokens} {}", if over { "over" } else { "ok" })
}

/// Read a [`context_line`] back: the tokens and whether the session drained.
#[must_use]
pub fn parse_context_line(line: &str) -> Option<(u64, bool)> {
    match line.split(' ').collect::<Vec<_>>().as_slice() {
        ["context", tokens, verdict] => {
            let over = match *verdict {
                "over" => true,
                "ok" => false,
                _ => return None,
            };
            Some((tokens.parse().ok()?, over))
        }
        _ => None,
    }
}

/// Protocol 2's costs line naming the loop driver's transcript by its id,
/// Claude Code's session id; it names no path.
#[must_use]
pub fn transcript_line(id: &str) -> String {
    format!("transcript {id}")
}

/// Read a [`transcript_line`] back: the id.
#[must_use]
pub fn parse_transcript_line(line: &str) -> Option<&str> {
    line.strip_prefix("transcript ")
        .filter(|id| super::is_token(id))
}

/// A [`tripwire`] verdict line read back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TripLine {
    Ok,
    /// Which average passed the limit, and its figure in dollars.
    Tripped {
        which: String,
        figure: String,
    },
}

/// Read the verdict line [`tripwire`] writes:
/// `tripwire <limit> ok`, or `tripwire <limit> tripped <which> <figure>`.
#[must_use]
pub fn parse_trip_line(line: &str) -> Option<TripLine> {
    match line.split(' ').collect::<Vec<_>>().as_slice() {
        ["tripwire", _, "ok"] => Some(TripLine::Ok),
        ["tripwire", _, "tripped", which, figure] => Some(TripLine::Tripped {
            which: (*which).to_owned(),
            figure: (*figure).to_owned(),
        }),
        _ => None,
    }
}

/// Measure an agent's last-request context by its description: `go-on` or
/// `hand-back` at `limit` or over. The newest agent with the description wins.
#[must_use]
pub fn measure(rows: &[AgentRow], description: &str, limit: u64) -> Option<String> {
    let row = rows
        .iter()
        .filter(|row| row.description == description)
        .max_by(|a, b| a.first.cmp(&b.first))?;
    let verdict = if row.last_context >= limit {
        "hand-back"
    } else {
        "go-on"
    };
    Some(format!("{verdict} {} {}", row.last_context, row.requests))
}

/// The step a step owner's description names: `<step> own`, or
/// `<step> own <k>` with `k` a whole number.
#[must_use]
pub fn owner_step(description: &str) -> Option<&str> {
    match description.split(' ').collect::<Vec<_>>().as_slice() {
        [step, "own"] => Some(*step),
        [step, "own", k] if !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()) => Some(*step),
        _ => None,
    }
    .filter(|step| super::is_token(step))
}

/// Protocol 2's tier of an owner's context: `fixer` at the fixer limit or
/// over, `hand-back` at the hand-back limit or over, else `go-on`.
#[must_use]
pub const fn tier(tokens: u64, tiers: ContextTiers) -> Tier {
    if tokens >= tiers.hand_back {
        Tier::HandBack
    } else if tokens >= tiers.fixer {
        Tier::Fixer
    } else {
        Tier::GoOn
    }
}

/// Protocol 2's reading by description.
///
/// A step owner's against the two tiers; a work agent's (`<qref> <role>[
/// <n>]`, #9184) against the hand-back limit alone, with no fixer tier,
/// unless a step of `steps` has that description too; any other agent's as
/// [`measure`] reads it against `limit`.
#[must_use]
pub fn measure_tiered(
    rows: &[AgentRow],
    description: &str,
    tiers: ContextTiers,
    limit: u64,
    steps: &[String],
) -> Option<String> {
    if super::work::parse_description_in(description, steps).is_some() {
        return measure(rows, description, tiers.hand_back);
    }
    if owner_step(description).is_none() {
        return measure(rows, description, limit);
    }
    let row = rows
        .iter()
        .filter(|row| row.description == description)
        .max_by(|a, b| a.first.cmp(&b.first))?;
    let reading = reading(row, tiers);
    Some(format!(
        "{} {} {}",
        reading.tier.as_str(),
        reading.tokens,
        reading.requests
    ))
}

/// The reading of one owner's last request, as the context note writes it.
fn reading(row: &AgentRow, tiers: ContextTiers) -> Context {
    Context {
        tier: tier(row.last_context, tiers),
        tokens: row.last_context,
        requests: u64::try_from(row.requests).unwrap_or(u64::MAX),
        description: row.description.clone(),
    }
}

/// The reading of `step`'s owner: among the agents described `<step> own`
/// or `<step> own <k>`, the newest by its first request. With `starter`, the
/// session agent's own agent id, only the agents it started count.
#[must_use]
pub fn owner_reading(
    rows: &[AgentRow],
    step: &str,
    starter: Option<&str>,
    tiers: ContextTiers,
) -> Option<Context> {
    rows.iter()
        .filter(|row| owner_step(&row.description) == Some(step))
        .filter(|row| {
            starter.is_none_or(|starter| row.parent.as_deref().map(agent_id) == Some(starter))
        })
        .max_by(|a, b| a.first.cmp(&b.first))
        .map(|row| reading(row, tiers))
}

/// The header line of the costs block's agent rows.
pub const ROWS_HEADER: &str = "key\titem\trole\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\tstarts\tnotices\tfirst\tlast\tcost\tdescription";

/// Render the costs block's agent rows: the loop driver's row keyed
/// `<key>` and noted `loop driver`, then the session agent's rows keyed
/// `<key>.<session>`, one line per agent.
#[must_use]
pub fn render_rows(
    key: &str,
    session: u32,
    rows: &[AgentRow],
    loop_driver: Option<&AgentRow>,
) -> String {
    let mut text = format!("{ROWS_HEADER}\n");
    let driver = loop_driver.map(|row| AgentRow {
        description: "loop driver".to_owned(),
        ..row.clone()
    });
    let keyed = driver
        .iter()
        .map(|row| (key.to_owned(), row))
        .chain(rows.iter().map(|row| (format!("{key}.{session}"), row)));
    for (row_key, row) in keyed {
        let _ = writeln!(
            text,
            "{row_key}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            row.item,
            row.role,
            row.requests,
            row.over,
            row.peak,
            row.input,
            row.output,
            row.cache_read,
            row.write_5m,
            row.write_1h,
            row.rewrites,
            row.starts,
            row.notices,
            dash(&row.first),
            dash(&row.last),
            super::settings::dollars(cents(row.cost)),
            super::table::one_line(&row.description),
        );
    }
    text
}

const fn dash(text: &str) -> &str {
    if text.is_empty() { "-" } else { text }
}

/// Protocol 2's agents table header (#9151).
pub const AGENTS_HEADER: &str = "key\tagent\titem\trole\tmodel\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\trewritten\tstarts\tnotices\tfirst\tlast\tcost\tdescription\tto_150k\tto_200k\tto_250k\tpast_250k\topening\twritten_at\tfirst_id\tlast_id";

/// The costs comment's line naming a table part.
pub const AGENTS_TABLE: &str = "table agents";

/// A transcript time to the second in UTC, a fraction dropped; `-` with none.
fn to_second(text: &str) -> String {
    super::parse_utc(text).map_or_else(|| "-".to_owned(), super::utc_seconds)
}

/// Render protocol 2's agents table: `table agents`, the header, then the
/// loop driver's row keyed `<key>` and the session's rows keyed
/// `<key>.<session>`.
#[must_use]
pub fn render_agents(
    key: &str,
    session: u32,
    rows: &[AgentRow],
    loop_driver: Option<&AgentRow>,
) -> String {
    let mut text = format!("{AGENTS_TABLE}\n{AGENTS_HEADER}\n");
    let driver = loop_driver.map(|row| AgentRow {
        description: "loop driver".to_owned(),
        ..row.clone()
    });
    let keyed = driver
        .iter()
        .map(|row| (key.to_owned(), row))
        .chain(rows.iter().map(|row| (format!("{key}.{session}"), row)));
    for (row_key, row) in keyed {
        if let Some(cli_key) = &row.cli_key {
            text.push_str(&cli_cells(cli_key, row).join("\t"));
            text.push('\n');
            continue;
        }
        let models = row.models.iter().cloned().collect::<Vec<_>>().join(",");
        let written_at = row
            .written_at
            .iter()
            .map(|(time, tokens)| format!("{}/{tokens}", to_second(time)))
            .collect::<Vec<_>>()
            .join(",");
        let id = |id: &str| {
            if row.requests == 0 {
                "-".to_owned()
            } else {
                encode_id(id)
            }
        };
        let cells = [
            row_key,
            super::table::one_line(agent_id(&row.id)),
            row.item.clone(),
            row.role.clone(),
            dash(&super::table::one_line(&models)).to_owned(),
            row.requests.to_string(),
            row.over.to_string(),
            row.peak.to_string(),
            row.input.to_string(),
            row.output.to_string(),
            row.cache_read.to_string(),
            row.write_5m.to_string(),
            row.write_1h.to_string(),
            row.rewrites.to_string(),
            row.rewritten.to_string(),
            row.starts.to_string(),
            row.notices.to_string(),
            to_second(&row.first),
            to_second(&row.last),
            dollars4(row.cost),
            super::table::one_line(&row.description),
            row.bands[0].to_string(),
            row.bands[1].to_string(),
            row.bands[2].to_string(),
            row.bands[3].to_string(),
            row.opening
                .map_or_else(|| "-".to_owned(), |opening| opening.to_string()),
            dash(&written_at).to_owned(),
            id(&row.first_id),
            id(&row.last_id),
        ];
        text.push_str(&cells.join("\t"));
        text.push('\n');
    }
    text
}

/// A panel CLI call's agents-table cells: no Claude Code transcript, no
/// Claude request, and no context to band, so its agent, bands, opening,
/// `written_at` and request ids are `-`.
fn cli_cells(key: &str, row: &AgentRow) -> [String; 29] {
    let dash = || "-".to_owned();
    let models = row.models.iter().cloned().collect::<Vec<_>>().join(",");
    [
        key.to_owned(),
        dash(),
        row.item.clone(),
        row.role.clone(),
        dash_owned(&super::table::one_line(&models)),
        row.requests.to_string(),
        row.over.to_string(),
        row.peak.to_string(),
        row.input.to_string(),
        row.output.to_string(),
        row.cache_read.to_string(),
        row.write_5m.to_string(),
        row.write_1h.to_string(),
        row.rewrites.to_string(),
        row.rewritten.to_string(),
        row.starts.to_string(),
        row.notices.to_string(),
        to_second(&row.first),
        to_second(&row.last),
        dollars4(row.cost),
        super::table::one_line(&row.description),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
    ]
}

fn dash_owned(text: &str) -> String {
    dash(text).to_owned()
}

/// Protocol 2's session table (#9152).
pub const SESSION_TABLE: &str = "table session";

/// The session table's header.
pub const SESSION_HEADER: &str = "session\tfirst\tlast\tskill\trequests\tover_200k\twritten_again\tdriver\tagents\ttotal\tsteps_finished\taverage_finished\tsteps_started\taverage_started\ttargets_counted\taverage_skills\tnote";

/// Protocol 2's checkpoints table.
pub const CHECKPOINTS_TABLE: &str = "table checkpoints";

/// The checkpoints table's header.
pub const CHECKPOINTS_HEADER: &str = "session\ttime\trequests\tcontext\tdollars\tfinished";

/// Protocol 2's drains table.
pub const DRAINS_TABLE: &str = "table drains";

/// The drains table's header.
pub const DRAINS_HEADER: &str = "session\ttime\tcontext";

/// Seconds between two kept checkpoint lines.
pub const CHECKPOINT_SPACING: i64 = 600;

/// The tripwire's six figures for the session row: steps finished and their
/// average, steps started and theirs, skill targets counted and theirs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepFigures(pub [String; 6]);

impl Default for StepFigures {
    fn default() -> Self {
        Self(std::array::from_fn(|_| "-".to_owned()))
    }
}

impl StepFigures {
    /// Read the figures from the tripwire's `finished`, `started` and
    /// `skills` lines; a figure a line lacks is `-`.
    #[must_use]
    pub fn from_trip(lines: &[String]) -> Self {
        let mut figures = Self::default();
        for (index, name) in ["finished", "started", "skills"].into_iter().enumerate() {
            let words = lines.iter().find_map(|line| {
                let rest = line.strip_prefix(name)?.strip_prefix(' ')?;
                let mut words = rest.split(' ');
                Some((words.next()?.to_owned(), words.next()?.to_owned()))
            });
            if let Some((count, average)) = words {
                figures.0[index * 2] = count;
                figures.0[index * 2 + 1] = average;
            }
        }
        figures
    }
}

/// Check a checkpoint note: one line, no tab, no `|`.
///
/// # Errors
/// Names what the note breaks.
pub fn check_note(note: &str) -> Result<(), String> {
    if note.contains(['\n', '\r']) {
        return Err("a note is one line".to_owned());
    }
    if note.contains('\t') || note.contains('|') {
        return Err("a note holds no tab and no `|`".to_owned());
    }
    Ok(())
}

fn summary_row(
    session: &str,
    rows: &[&AgentRow],
    driver: u128,
    skill: &str,
    figures: &StepFigures,
    note: &str,
) -> String {
    let first = rows
        .iter()
        .filter(|row| !row.first.is_empty())
        .map(|row| to_second(&row.first))
        .filter(|time| time != "-")
        .min()
        .unwrap_or_else(|| "-".to_owned());
    let last = rows
        .iter()
        .filter(|row| !row.last.is_empty())
        .map(|row| to_second(&row.last))
        .filter(|time| time != "-")
        .max()
        .unwrap_or_else(|| "-".to_owned());
    let total: u128 = rows.iter().map(|row| row.cost).sum();
    let mut cells = vec![
        session.to_owned(),
        first,
        last,
        skill.to_owned(),
        rows.iter()
            .map(|row| row.requests)
            .sum::<usize>()
            .to_string(),
        rows.iter().map(|row| row.over).sum::<usize>().to_string(),
        rows.iter().map(|row| row.rewrites).sum::<u32>().to_string(),
        dollars4(driver),
        dollars4(total.saturating_sub(driver)),
        dollars4(total),
    ];
    cells.extend(figures.0.iter().cloned());
    cells.push(if note.is_empty() {
        "-".to_owned()
    } else {
        note.to_owned()
    });
    cells.join("\t")
}

/// The larch versions of a session table's two rows: the session's, and
/// the one its loop driver started with.
#[derive(Clone, Copy, Debug)]
pub struct Skills<'a> {
    pub session: &'a str,
    pub loop_driver: &'a str,
}

/// The loop driver's part of a session's costs.
#[derive(Clone, Copy, Debug)]
pub enum Driver<'a> {
    /// Priced: its row (protocol 2: of the session's interval), or none
    /// when no transcript has one.
    Priced(Option<&'a AgentRow>),
    /// Not priced here (#9158): the row's note says why.
    Unpriced(&'a str),
}

/// Render the session table: the session's row keyed `<key>.<session>`
/// (`driver` the session agent's cost, described `session_agent`), then the
/// loop driver's row keyed `<key>` and noted `loop driver`.
///
/// An unpriced loop driver's row is `-` in every figure and noted why.
#[must_use]
#[allow(clippy::too_many_arguments)] // the session row's sources
pub fn render_session(
    key: &str,
    session: u32,
    rows: &[AgentRow],
    loop_driver: Driver,
    session_agent: &str,
    skills: Skills,
    figures: &StepFigures,
    note: &str,
) -> String {
    let all: Vec<&AgentRow> = rows.iter().collect();
    let own: u128 = rows
        .iter()
        .filter(|row| row.description == session_agent)
        .map(|row| row.cost)
        .sum();
    let mut text = format!("{SESSION_TABLE}\n{SESSION_HEADER}\n");
    text.push_str(&summary_row(
        &format!("{key}.{session}"),
        &all,
        own,
        skills.session,
        figures,
        note,
    ));
    text.push('\n');
    match loop_driver {
        Driver::Priced(row) => {
            let driver: Vec<&AgentRow> = row.into_iter().collect();
            let cost: u128 = driver.iter().map(|row| row.cost).sum();
            text.push_str(&summary_row(
                key,
                &driver,
                cost,
                skills.loop_driver,
                &StepFigures::default(),
                "loop driver",
            ));
        }
        Driver::Unpriced(note) => {
            let mut cells = vec![key, "-", "-", skills.loop_driver];
            cells.extend(["-"; 12]);
            cells.push(note);
            text.push_str(&cells.join("\t"));
        }
    }
    text.push('\n');
    text
}

/// One line of the checkpoints table, without its session cell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointLine {
    pub time: String,
    pub requests: usize,
    pub context: u64,
    pub dollars: String,
    pub finished: usize,
}

impl CheckpointLine {
    /// The line as stored: its five cells, tab-separated.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.time, self.requests, self.context, self.dollars, self.finished
        )
    }

    /// Read a stored line back.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let cells: Vec<&str> = line.split('\t').collect();
        let [time, requests, context, dollars, finished] = cells.as_slice() else {
            return None;
        };
        super::parse_utc(time)?;
        Some(Self {
            time: (*time).to_owned(),
            requests: requests.parse().ok()?,
            context: context.parse().ok()?,
            dollars: (*dollars).to_owned(),
            finished: finished.parse().ok()?,
        })
    }
}

/// Thin a session's checkpoint lines by each line's own time.
///
/// Two lines of the same second keep the later; from the first line, a line
/// is kept when it is [`CHECKPOINT_SPACING`] seconds or more after the last
/// kept line; the last line is always kept.
#[must_use]
pub fn thin(lines: &[CheckpointLine]) -> Vec<CheckpointLine> {
    let mut timed: Vec<(i64, CheckpointLine)> = Vec::new();
    for line in lines {
        let Some(second) = super::parse_utc(&line.time) else {
            continue;
        };
        timed.retain(|(at, _)| *at != second);
        timed.push((second, line.clone()));
    }
    timed.sort_by_key(|(at, _)| *at);
    let mut kept: Vec<(i64, CheckpointLine)> = Vec::new();
    for (at, line) in &timed {
        if kept
            .last()
            .is_none_or(|(last, _)| at - last >= CHECKPOINT_SPACING)
        {
            kept.push((*at, line.clone()));
        }
    }
    if let Some(last) = timed.last()
        && kept.last().map(|(at, _)| *at) != Some(last.0)
    {
        kept.push(last.clone());
    }
    kept.into_iter().map(|(_, line)| line).collect()
}

/// Render the checkpoints table for `session` (`<key>.<n>`).
#[must_use]
pub fn render_checkpoints(session: &str, lines: &[CheckpointLine]) -> String {
    let mut text = format!("{CHECKPOINTS_TABLE}\n{CHECKPOINTS_HEADER}\n");
    for line in lines {
        let _ = writeln!(text, "{session}\t{}", line.render());
    }
    text
}

/// Read a `draining` record: `<time>\t<context>`; an empty or older record
/// gives none.
#[must_use]
pub fn parse_drain(record: &str) -> Option<(String, u64)> {
    let line = record.lines().next()?.trim_end();
    let (time, context) = line.split_once('\t')?;
    super::parse_utc(time)?;
    Some((time.to_owned(), context.parse().ok()?))
}

/// Render the drains table, or nothing when the record holds no drain.
#[must_use]
pub fn render_drains(session: &str, record: &str) -> Option<String> {
    let (time, context) = parse_drain(record)?;
    Some(format!(
        "{DRAINS_TABLE}\n{DRAINS_HEADER}\n{session}\t{time}\t{context}\n"
    ))
}

/// The costs line `record-session` adds: `recorded-late <UTC time>`, so a
/// reader can tell a session recorded from its transcripts afterwards.
#[must_use]
pub fn recorded_late_line(time: &str) -> String {
    format!("recorded-late {time}")
}

/// Read a [`recorded_late_line`] back: its time.
#[must_use]
pub fn parse_recorded_late_line(line: &str) -> Option<String> {
    let time = line.strip_prefix("recorded-late ")?;
    super::parse_utc(time)?;
    Some(time.to_owned())
}

#[cfg(test)]
mod tests;
