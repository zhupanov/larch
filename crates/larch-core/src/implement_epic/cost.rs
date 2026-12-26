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
//!
//! An amount carries whether it is known (#9526, [`amount`]): what a
//! transcript, a file or a membership leaves out is a gap that is named, and
//! every total over it says so.

pub mod amount;
pub mod cli;
pub mod driver;
pub mod once;
pub mod prices;

use super::{
    settings::ContextTiers,
    timeline::{Context, Tier},
};
pub use amount::Amount;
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
    /// Whether how its cache write splits is unread: the whole write is in
    /// `write_5m`, and costs the cheaper of the two rates.
    pub split_unread: bool,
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
        let shorter = if self.split_unread {
            price.write_5m.min(write_1h)
        } else {
            price.write_5m
        };
        let part = |tokens: u64, rate: u64| u128::from(tokens) * u128::from(rate);
        Ok(part(self.input, price.input)
            + part(self.output, price.output)
            + part(self.cache_read, price.cache_read)
            + part(self.write_5m, shorter)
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
    /// What it holds of usage that can't be read.
    pub gaps: Vec<Gap>,
    /// Why it can't be priced: a non-standard tier or speed.
    pub fault: Option<String>,
}

/// Something of a transcript's usage that can't be read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Gap {
    /// What is unread; `None` for a line that is malformed whole.
    pub what: Option<String>,
    /// The counted request it is of.
    pub request: Option<String>,
    /// The times it lies between, both its own when it has one (Unix
    /// milliseconds); `None` for a side no timed line bounds.
    pub between: (Option<i64>, Option<i64>),
}

impl Transcript {
    /// What its gaps say, the malformed lines counted in one.
    fn gap_texts(&self) -> Vec<String> {
        let mut texts: Vec<String> = self
            .gaps
            .iter()
            .filter_map(|gap| gap.what.clone())
            .collect();
        let malformed = self.gaps.len() - texts.len();
        if malformed > 0 {
            texts.push(format!("{malformed} lines of its transcript are malformed"));
        }
        texts
    }
}

/// Parse one transcript by protocol 1's rules. Lines that are not JSON are
/// skipped.
///
/// # Errors
/// Fails on a non-standard tier or speed.
pub fn parse_transcript(text: &str) -> Result<Transcript, String> {
    parse_transcript_as(text, 1)
}

/// Parse one transcript by `protocol`'s rules. A line that is not JSON (a
/// half-written last one too) is skipped and is a gap.
///
/// # Errors
/// Fails on a non-standard tier or speed.
pub fn parse_transcript_as(text: &str, protocol: u8) -> Result<Transcript, String> {
    let mut transcript = read_transcript(text, protocol);
    transcript.fault.take().map_or(Ok(transcript), Err)
}

/// [`parse_transcript_as`], a non-standard tier or speed kept as its fault.
fn read_transcript(text: &str, protocol: u8) -> Transcript {
    let mut transcript = Transcript::default();
    let mut read = Read::default();
    let two = protocol == 2;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry = serde_json::from_str::<Value>(line).ok();
        read.times.push(
            entry
                .as_ref()
                .and_then(|entry| driver::millis(entry.get("timestamp").and_then(Value::as_str)?)),
        );
        let Some(entry) = entry else {
            read.gap(None, None);
            continue;
        };
        if two && waiting_notices(&entry).next().is_some() {
            transcript.notices += 1;
        }
        match entry.get("type").and_then(Value::as_str) {
            Some("assistant") => read_assistant(&entry, &mut transcript, &mut read, two),
            Some("user") if two => read_user_v2(&entry, &mut transcript),
            Some("user") => read_user(&entry, &mut transcript),
            Some("attachment") if !two => read_attachment(&entry, &mut transcript),
            _ => {}
        }
    }
    transcript.gaps = read.gaps();
    transcript
}

/// What reading a transcript keeps from line to line.
#[derive(Default)]
struct Read {
    /// The ids of the requests counted.
    seen: BTreeSet<String>,
    /// Each line's time.
    times: Vec<Option<i64>>,
    /// Each gap, and the line it is at.
    found: Vec<(usize, Gap)>,
    /// The first line of each request a line shows with no usage.
    bare: BTreeMap<String, usize>,
}

impl Read {
    /// Keep a gap at the line being read.
    fn gap(&mut self, what: Option<String>, request: Option<&str>) {
        let gap = Gap {
            what,
            request: request.map(str::to_owned),
            ..Gap::default()
        };
        self.found.push((self.times.len() - 1, gap));
    }

    /// The gaps, each with the times it lies between. A request no line gives
    /// the usage of is one.
    fn gaps(self) -> Vec<Gap> {
        let Self {
            seen,
            times,
            mut found,
            bare,
        } = self;
        for (id, line) in bare.into_iter().filter(|(id, _)| !seen.contains(id)) {
            let gap = Gap {
                what: Some(format!("request {} has no usage", encode_id(&id))),
                ..Gap::default()
            };
            found.push((line, gap));
        }
        found
            .into_iter()
            .map(|(line, gap)| Gap {
                between: times[line].map_or_else(
                    || {
                        (
                            times[..line].iter().rev().find_map(|time| *time),
                            times[line..].iter().find_map(|time| *time),
                        )
                    },
                    |time| (Some(time), Some(time)),
                ),
                ..gap
            })
            .collect()
    }
}

fn read_assistant(entry: &Value, transcript: &mut Transcript, read: &mut Read, two: bool) {
    let message = entry.get("message").unwrap_or(&Value::Null);
    transcript.started.extend(agent_calls(message));
    let usage = message.get("usage").unwrap_or(&Value::Null);
    let model = message.get("model").and_then(Value::as_str);
    if usage.is_null() {
        if model.is_some_and(|model| model != SYNTHETIC)
            && let Some(id) = request_id(entry, two)
        {
            let line = read.times.len() - 1;
            read.bare.entry(id.to_owned()).or_insert(line);
        }
        return;
    }
    let Some(request) = read_request(entry, two) else {
        if model != Some(SYNTHETIC) {
            read.gap(Some("usage with no request id".to_owned()), None);
        }
        return;
    };
    let id = &request.id;
    if !read.seen.insert(id.clone()) {
        return;
    }
    if let Some(key) = unread_usage(usage) {
        read.gap(
            Some(format!("request {}'s `{key}` is unread", encode_id(id))),
            Some(id),
        );
    }
    for (key, standard) in [("service_tier", "standard"), ("speed", "standard")] {
        if let Some(value) = usage.get(key).and_then(Value::as_str)
            && value != standard
        {
            transcript
                .fault
                .get_or_insert_with(|| format!("request {id} has {key} `{value}`"));
        }
    }
    transcript.requests.push(request);
}

/// The first token count of `usage` that is missing or no whole number. A
/// cache count may be absent: a request that used no cache.
fn unread_usage(usage: &Value) -> Option<&'static str> {
    let bad = |at: &str, required: bool| match usage.pointer(at) {
        None | Some(Value::Null) => required,
        Some(count) => count.as_u64().is_none(),
    };
    [
        ("/input_tokens", true),
        ("/output_tokens", true),
        ("/cache_read_input_tokens", false),
        ("/cache_creation_input_tokens", false),
        ("/cache_creation/ephemeral_5m_input_tokens", false),
        ("/cache_creation/ephemeral_1h_input_tokens", false),
    ]
    .into_iter()
    .find(|(at, required)| bad(at, *required))
    .and_then(|(at, _)| at.rsplit('/').next())
    .or_else(|| {
        usage
            .get("cache_creation")
            .is_some_and(|split| !split.is_null() && !split.is_object())
            .then_some("cache_creation")
    })
    .or_else(|| split_unread(usage).then_some("ephemeral_5m_input_tokens"))
}

/// Whether what `usage` wrote to the cache can't be split between its two
/// lifetimes (protocol 2): the 5-minute count can't be read, or there is none
/// and no 1-hour count either. A usage with no split at all is 5-minute.
fn split_unread(usage: &Value) -> bool {
    let written = usage.get("cache_creation_input_tokens");
    let split = usage.get("cache_creation").unwrap_or(&Value::Null);
    let one_hour = split
        .get("ephemeral_1h_input_tokens")
        .and_then(Value::as_u64);
    let five_minute = split.get("ephemeral_5m_input_tokens");
    written.and_then(Value::as_u64).is_some_and(|sum| sum > 0)
        && !split.is_null()
        && five_minute.map_or(one_hour, Value::as_u64).is_none()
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
    let split_unread = two && split_unread(usage);
    let (five_minute, one_hour) = match creation {
        Some(_) if split_unread => (written, 0),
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
        split_unread,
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
    /// The id of the agent that started it, as its metadata names it.
    pub parent: Option<String>,
    pub transcript: String,
    /// What of its files can't be read.
    pub gaps: Vec<String>,
    /// Its metadata can't be read, so whose agent it is is unknown.
    pub unattributed: bool,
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
    pub cost: Amount,
    /// What its cost lacks.
    pub gaps: Vec<String>,
    /// Why it can't be priced, which stops the session it belongs to.
    pub fault: Option<String>,
    /// Its metadata can't be read, so whose agent it is is unknown.
    pub unattributed: bool,
    /// Its metadata names a starter, by its call or its id, that no file has.
    pub unlinked: bool,
    /// Each request and its cost, to count an observation once.
    pub events: Vec<(Request, u128)>,
    /// What of its requests' cost counts elsewhere: another agent holds them too.
    pub taken: u128,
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
    /// The ids of the first and last request its cost holds, when requests
    /// that count elsewhere left it; else those are the two above.
    pub held: Option<[String; 2]>,
    /// A panel CLI call's `cli:` key; such a row has no transcript, so its
    /// agent, context bands, opening and request ids are `-`.
    pub cli_key: Option<String>,
    /// How a panel CLI's call was billed, `None` where it isn't recorded.
    pub billing: Option<prices::Billing>,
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
    let rows = read_agents_in(files, pricing, steps);
    check_priced(&rows)?;
    Ok(rows)
}

/// Refuse rows of which one can't be priced.
///
/// # Errors
/// Gives the first fault.
pub fn check_priced(rows: &[AgentRow]) -> Result<(), String> {
    rows.iter()
        .find_map(|row| row.fault.clone())
        .map_or(Ok(()), Err)
}

/// [`price_agents_in`], an agent that can't be priced kept with its fault: the
/// caller first settles whose agents it asks about, then
/// [`check_priced`] refuses theirs alone (#9526).
#[must_use]
pub fn read_agents_in(files: &[AgentFile], pricing: &Pricing, steps: &[String]) -> Vec<AgentRow> {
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
        let transcript = read_transcript(&file.transcript, protocol);
        for tool_use in &transcript.started {
            starter_of.insert(tool_use.clone(), file.id.clone());
        }
        rows.push(row(file, &transcript, pricing, steps));
    }
    for row in &mut rows {
        let file = files.iter().find(|file| file.id == row.id);
        let parent = file.and_then(|file| {
            let starter = file.tool_use.as_ref().and_then(|id| starter_of.get(id));
            let named = || {
                let parent = agent_id(file.parent.as_ref()?);
                let known = files.iter().find(|other| agent_id(&other.id) == parent);
                Some(known.map_or_else(|| parent.to_owned(), |other| other.id.clone()))
            };
            starter.cloned().or_else(named)
        });
        row.unlinked = parent.as_ref().map_or_else(
            || file.is_some_and(|file| file.tool_use.is_some()),
            |parent| parent != LOOP_AGENT && !files.iter().any(|other| other.id == *parent),
        );
        row.parent = parent;
    }
    charge_sub_agents(&mut rows);
    rows
}

fn row(file: &AgentFile, transcript: &Transcript, pricing: &Pricing, steps: &[String]) -> AgentRow {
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
        gaps: file
            .gaps
            .iter()
            .cloned()
            .chain(transcript.gap_texts())
            .collect(),
        fault: transcript.fault.clone(),
        unattributed: file.unattributed,
        ..AgentRow::default()
    };
    let mut previous: Option<u64> = None;
    for request in &transcript.requests {
        if previous.is_some_and(|previous| request.is_rewrite(previous)) {
            let written = request.written();
            row.rewrites += 1;
            row.rewritten += written;
            row.written_at.push((request.time.clone(), written));
        }
        previous = Some(request.context());
        match request.priced(pricing) {
            Ok(cost) => {
                row.cost = row.cost.plus(cost.into());
                row.events.push((request.clone(), cost));
            }
            Err(why) => {
                row.fault.get_or_insert(why);
            }
        }
        tally(&mut row, request, two);
    }
    if row.fault.is_some() || !row.gaps.is_empty() {
        row.cost = row.cost.lacking();
    }
    row
}

/// Count a request's tokens and context into `row`, its cost apart.
fn tally(row: &mut AgentRow, request: &Request, two: bool) {
    let context = request.context();
    row.requests += 1;
    row.over += usize::from(context > OVER);
    row.peak = row.peak.max(context);
    row.input += request.input;
    row.output += request.output;
    row.cache_read += request.cache_read;
    row.write_5m += request.write_5m;
    row.write_1h += request.write_1h;
    row.bands[band(context)] += 1;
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

/// Take a request that counts elsewhere, and its `cost`, out of `row`.
fn untally(row: &mut AgentRow, request: &Request, cost: u128) {
    let context = request.context();
    row.requests -= 1;
    row.over -= usize::from(context > OVER);
    row.input -= request.input;
    row.output -= request.output;
    row.cache_read -= request.cache_read;
    row.write_5m -= request.write_5m;
    row.write_1h -= request.write_1h;
    row.bands[band(context)] -= 1;
    row.cost = row.cost.map(|sum| sum - cost);
    row.taken += cost;
}

/// Name the first and last of the requests still in `row`, once some left it.
fn name_held(row: &mut AgentRow) {
    if let (Some((first, _)), Some((last, _))) = (row.events.first(), row.events.last()) {
        row.held = Some([first.id.clone(), last.id.clone()]);
    }
}

fn band(context: u64) -> usize {
    BANDS.iter().take_while(|bound| context >= **bound).count()
}

/// What names a request once across transcripts: an API message's id, which
/// is unique; any other id only with its time.
fn event(request: &Request) -> String {
    if request.id.starts_with("msg_") {
        request.id.clone()
    } else {
        format!("{}@{}", request.id, request.time)
    }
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
    session_members(rows, session, &[]).rows
}

/// A session's agents, and what may be missing among them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Members {
    pub rows: Vec<AgentRow>,
    /// What can't be charged to any one step.
    pub gaps: Vec<String>,
}

/// The session's agents: its newest `session <n>` agent and everything under
/// it, chosen before any price matters (#9526).
///
/// `recorded` are the agents an earlier checkpoint found: they show that the
/// session started, and stand in for the links a missing or unreadable root
/// no longer gives. An agent that may be the session's is a gap, never a
/// charge. A session with no root and nothing recorded has not started.
#[must_use]
pub fn session_members(rows: &[AgentRow], session: u32, recorded: &[String]) -> Members {
    let described = format!("session {session}");
    // No agent of its own: what [`count_once`] set apart.
    let recorded: Vec<&String> = recorded
        .iter()
        .filter(|id| agent_id(id) != SHARED_AGENT)
        .collect();
    let known = |id: &str| recorded.iter().any(|known| agent_id(known) == agent_id(id));
    let mut gaps = Vec::new();
    let mut root = session_root(rows, session);
    let roots = || rows.iter().filter(|row| row.description == described);
    if roots().count() > 1 && roots().any(|row| row.first.is_empty()) {
        let mut found = roots().filter(|row| known(&row.id));
        root = found.next().filter(|_| found.next().is_none());
        if root.is_none() {
            gaps.push(format!("several agents are described `{described}`"));
        }
    } else if root.is_none() && !recorded.is_empty() {
        gaps.push(format!("the agent `{described}` has no files"));
    }
    if root.is_none() && recorded.is_empty() && gaps.is_empty() {
        return Members::default();
    }
    let mut members: BTreeSet<String> = root.iter().map(|row| row.id.clone()).collect();
    let broken = root.is_none_or(|row| !row.gaps.is_empty());
    if broken {
        members.extend(recorded.iter().map(|id| (*id).clone()));
        members.extend(
            rows.iter()
                .filter(|row| known(&row.id))
                .map(|row| row.id.clone()),
        );
    }
    // An agent an earlier checkpoint found is the session's still when what
    // links it is lost.
    let lost = |row: &&AgentRow| {
        let linked = !row.unattributed && !row.unlinked && row.parent.is_some();
        !linked && row.role != "session" && row.id != LOOP_AGENT && known(&row.id)
    };
    members.extend(rows.iter().filter(lost).map(|row| row.id.clone()));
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
    for id in &recorded {
        if !rows.iter().any(|row| agent_id(&row.id) == agent_id(id)) {
            gaps.push(no_files(id));
        }
    }
    let short = broken
        || rows
            .iter()
            .any(|row| members.contains(&row.id) && !row.gaps.is_empty());
    let begun = root.map_or("", |row| row.first.as_str());
    for row in rows.iter().filter(|row| !members.contains(&row.id)) {
        let earlier = !begun.is_empty() && !row.last.is_empty() && row.last.as_str() < begun;
        let orphan = row.role != "session"
            && row.id != LOOP_AGENT
            && (row.unlinked || (row.parent.is_none() && short));
        if !earlier && (row.unattributed || orphan) {
            gaps.push(format!("agent {} may be the session's", agent_id(&row.id)));
        }
    }
    let mut found: Vec<AgentRow> = rows
        .iter()
        .filter(|row| members.contains(&row.id))
        .cloned()
        .collect();
    count_once(&mut found);
    for row in found.iter().filter(|row| row.unattributed) {
        gaps.push(format!("agent {}'s step is unread", agent_id(&row.id)));
    }
    Members { rows: found, gaps }
}

fn no_files(id: &str) -> String {
    format!("agent {} has no files", agent_id(id))
}

/// The agent id of a row that holds what agents of two steps hold, or what an
/// agent charged to two steps cost ([`once`]).
pub const SHARED_AGENT: &str = "shared";

/// Count a request two of the session's transcripts hold once, tokens and
/// all: with the first of them when both are of one item. Of two items, whose
/// it is can't be told, so neither's cost holds it: a row of no item does.
fn count_once(rows: &mut Vec<AgentRow>) {
    let mut held: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        for (request, _) in &row.events {
            held.entry(event(request)).or_default().push(index);
        }
    }
    let mut shared = AgentRow {
        id: SHARED_AGENT.to_owned(),
        description: "requests that agents of two steps hold".to_owned(),
        item: "-".to_owned(),
        role: "other".to_owned(),
        ..AgentRow::default()
    };
    let mut disputed = Vec::new();
    for index in 0..rows.len() {
        let mut doubt = false;
        let mut counted = Vec::new();
        let events = std::mem::take(&mut rows[index].events);
        let had = events.len();
        for (request, cost) in events {
            let holders = &held[&event(&request)];
            let first = holders[0] == index;
            if holders
                .iter()
                .any(|holder| rows[*holder].item != rows[index].item)
            {
                doubt = true;
                if first {
                    disputed.push((request.clone(), cost));
                }
            } else if first {
                counted.push((request, cost));
                continue;
            }
            untally(&mut rows[index], &request, cost);
        }
        let row = &mut rows[index];
        row.events = counted;
        if row.events.len() < had {
            name_held(row);
        }
        if doubt {
            row.gaps
                .push("another step's agent holds some of its requests".to_owned());
        }
        if doubt || !row.cost.is_known() {
            row.cost = row.cost.lacking();
        }
    }
    // By time, so the row's first and last request bound the others.
    disputed.sort_by(|(one, _), (other, _)| one.time.cmp(&other.time));
    for (request, cost) in &disputed {
        tally(&mut shared, request, true);
        shared.cost = shared.cost.plus((*cost).into());
    }
    shared.events = disputed;
    if shared.requests > 0 {
        rows.push(shared);
    }
}

/// [`session_members`] with what `earlier` still tells.
///
/// Those are the rows last recorded of the session. They tell what an agent
/// whose metadata is lost was, that its agents are the session's, and that
/// each cost at least what it had (#9526).
///
/// With `calls`, the panel's `cli:` rows are kept too, for a caller that can't
/// read them again.
#[must_use]
pub fn session_kept(
    rows: &[AgentRow],
    session: u32,
    recorded: &[String],
    earlier: &[super::records::CostRow],
    calls: bool,
) -> Members {
    let (earlier_calls, earlier): (Vec<_>, Vec<_>) = earlier
        .iter()
        .filter_map(cli::recorded_row)
        .partition(|row| row.cli_key.is_some());
    let same = |one: &AgentRow, other: &AgentRow| agent_id(&one.id) == agent_id(&other.id);
    let mut all = rows.to_vec();
    for row in all.iter_mut().filter(|row| row.item == "-") {
        if let Some(old) = earlier
            .iter()
            .find(|old| same(row, old) && old.item != "-" && old.id != SHARED_AGENT)
        {
            row.item.clone_from(&old.item);
            row.role.clone_from(&old.role);
            row.description.clone_from(&old.description);
            row.unattributed = false;
        }
    }
    let mut known = recorded.to_vec();
    known.extend(earlier.iter().map(|row| row.id.clone()));
    known.sort_by(|a, b| agent_id(a).cmp(agent_id(b)));
    known.dedup_by(|a, b| agent_id(a) == agent_id(b));
    let mut members = session_members(&all, session, &known);
    let lost: Vec<bool> = earlier
        .iter()
        .map(|old| is_lost(old, &members.rows, &all))
        .collect();
    for (old, _) in earlier.iter().zip(&lost).filter(|(_, lost)| **lost) {
        take_out(&mut members.rows, old, &earlier);
    }
    for (mut old, lost) in earlier.into_iter().zip(lost) {
        let live = members.rows.iter_mut().find(|row| same(row, &old));
        if let Some(row) = live {
            // Shared requests may be counted with their one step now.
            if lost || old.id != SHARED_AGENT {
                keep_more(row, old);
            }
        } else if lost {
            members.gaps.retain(|gap| *gap != no_files(&old.id));
            old.cost = old.cost.lacking();
            old.gaps
                .push("its files are gone, its cost as last recorded".to_owned());
            members.rows.push(old);
        }
    }
    if calls {
        members.rows.extend(earlier_calls);
    }
    members
}

/// Whether `rows`, the session's now, hold less than all of what `old` was
/// recorded for. `all` are the transcripts' rows as read.
fn is_lost(old: &AgentRow, rows: &[AgentRow], all: &[AgentRow]) -> bool {
    let same = |row: &&AgentRow| agent_id(&row.id) == agent_id(&old.id);
    if old.id != SHARED_AGENT {
        // With no row now, its files may link it to another session.
        return rows.iter().find(same).map_or_else(
            || !all.iter().any(|row| same(&row)),
            |row| {
                let whole = row.cost.plus(row.taken.into());
                whole.or_more(old.cost, TEN_THOUSANDTH / 2) != whole
            },
        );
    }
    // Two agents still hold each request, of two steps or by now of one; one
    // holder alone doesn't show whose it is.
    let mut held: BTreeMap<String, Vec<&Request>> = BTreeMap::new();
    for row in all
        .iter()
        .filter(|row| rows.iter().any(|one| one.id == row.id))
    {
        for (request, _) in row.events.iter().filter(|(one, _)| may_hold(old, one)) {
            held.entry(event(request)).or_default().push(request);
        }
    }
    let twice: Vec<&Request> = held
        .into_values()
        .filter(|holders| holders.len() > 1)
        .map(|holders| holders[0])
        .collect();
    // Another request they hold twice doesn't stand in for one it names.
    twice.len() < old.requests.max(1)
        || held_ids(old)
            .iter()
            .any(|id| !id.is_empty() && !twice.iter().any(|request| request.id == **id))
}

/// The ids of the first and last request `row`'s cost holds.
fn held_ids(row: &AgentRow) -> [&String; 2] {
    row.held
        .as_ref()
        .map_or([&row.first_id, &row.last_id], |[first, last]| [first, last])
}

/// Whether `request` may be one `old` was recorded for. A record names the
/// first and last request it holds: all of them when they are one or two, and
/// only then no time tells of another.
fn may_hold(old: &AgentRow, request: &Request) -> bool {
    let named_all = old.requests <= 2 && held_ids(old).iter().all(|id| !id.is_empty());
    old.requests > 0 && (is_named(old, request) || (!named_all && in_time(old, request)))
}

/// Whether `old` names `request`: by its id, which is unique only in an API
/// message ([`event`]), so any other id only with its time.
fn is_named(old: &AgentRow, request: &Request) -> bool {
    old.requests > 0
        && held_ids(old).contains(&&request.id)
        && (request.id.starts_with("msg_") || in_time(old, request))
}

/// Whether `request` may be of `old`'s time.
fn in_time(old: &AgentRow, request: &Request) -> bool {
    let time = to_second(&request.time);
    time == "-" || (to_second(&old.first)..=to_second(&old.last)).contains(&time)
}

/// Take out of `rows` what `old` may have been recorded for, since its cost is
/// kept as it was recorded and would count twice. Only a row that holds more
/// than it had when `earlier` was recorded, or one of the two requests `old`
/// names, can have taken any over.
fn take_out(rows: &mut [AgentRow], old: &AgentRow, earlier: &[AgentRow]) {
    let recorded = earlier.iter().map(|row| to_second(&row.last)).max();
    let recorded = recorded.unwrap_or_default();
    let same = |one: &AgentRow, other: &AgentRow| agent_id(&one.id) == agent_id(&other.id);
    for row in rows.iter_mut().filter(|row| !same(row, old)) {
        let had = earlier
            .iter()
            .find(|other| same(row, other))
            .and_then(|other| other.cost.floor())
            .unwrap_or(0);
        let by_then: u128 = row
            .events
            .iter()
            .filter(|(request, _)| to_second(&request.time) <= recorded)
            .map(|(_, cost)| cost)
            .sum();
        if by_then <= had + TEN_THOUSANDTH / 2
            && !row.events.iter().any(|(request, _)| is_named(old, request))
        {
            continue;
        }
        let taken = row.taken;
        let (out, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut row.events)
            .into_iter()
            .partition(|(request, _)| may_hold(old, request));
        row.events = kept;
        if out.is_empty() {
            continue;
        }
        for (request, cost) in &out {
            untally(row, request, *cost);
        }
        name_held(row);
        // Unlike what another row counts now, this isn't known to be its own.
        row.taken = taken;
        row.cost = row.cost.lacking();
        row.gaps
            .push("it may hold requests recorded with another agent".to_owned());
    }
}

/// Keep what `old`, an earlier reading of `row`, has more of.
fn keep_more(row: &mut AgentRow, old: AgentRow) {
    let whole = row.cost.plus(row.taken.into());
    let more = whole.or_more(old.cost, TEN_THOUSANDTH / 2);
    if more == whole {
        return;
    }
    let taken = row.taken;
    row.cost = more.map(|sum| sum - taken);
    row.gaps
        .push("an earlier reading of it cost more".to_owned());
    if taken == 0 {
        let live = std::mem::take(row);
        *row = AgentRow {
            id: live.id,
            description: live.description,
            item: live.item,
            role: live.role,
            parent: live.parent,
            cost: live.cost,
            gaps: live.gaps,
            fault: live.fault,
            events: live.events,
            last_context: live.last_context,
            ..old
        };
    } else {
        // Its cost holds what `old` was recorded for, so a later reading must
        // find those requests by this row.
        row.held = Some(held_ids(&old).map(Clone::clone));
        row.requests = row.requests.max(old.requests);
        row.last = std::mem::take(&mut row.last).max(old.last);
    }
}

/// What the session's own agent cost, of the rows `is_own` picks: lacking when
/// there is none and the session is not `whole`, since its own row may be
/// what is missing.
#[must_use]
pub fn session_spent(rows: &[AgentRow], is_own: impl Fn(&AgentRow) -> bool, whole: bool) -> Amount {
    let own: Vec<Amount> = rows
        .iter()
        .filter(|row| is_own(row))
        .map(|row| row.cost)
        .collect();
    let lost = own.is_empty() && !whole;
    let sum: Amount = own.into_iter().sum();
    if lost { sum.lacking() } else { sum }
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
    let units = to_units(picodollars);
    format!("{}.{:04}", units / 10_000, units % 10_000)
}

/// Picodollars as ten-thousandths of a dollar, rounded half up.
const fn to_units(picodollars: u128) -> u128 {
    (picodollars + TEN_THOUSANDTH / 2) / TEN_THOUSANDTH
}

/// An amount of picodollars, 4 decimals.
#[must_use]
pub fn show4(amount: Amount) -> String {
    amount.show(dollars4)
}

/// An amount of picodollars, to the cent.
#[must_use]
pub fn show_cents(amount: Amount) -> String {
    amount.show(|cost| super::settings::dollars(cents(cost)))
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
    /// What is missing that may belong to any step.
    pub missing: Vec<String>,
    /// What the loop driver's row lacks, which is no step's.
    pub loop_missing: Vec<String>,
}

impl TripInputs {
    /// The `missing` lines of `rows`, the session's gaps and the loop's.
    fn missing_lines(&self, rows: &[AgentRow]) -> Vec<String> {
        let mut lines = missing_lines(rows, &self.missing);
        lines.extend(loop_missing_line(&self.loop_missing));
        lines
    }
}

/// The line naming what the loop driver's row lacks, when it lacks any.
#[must_use]
pub fn loop_missing_line(gaps: &[String]) -> Option<String> {
    (!gaps.is_empty()).then(|| missing_line(driver::ROLE, &gaps.join(", ")))
}

/// The tripwire's figures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trip {
    pub lines: Vec<String>,
    pub tripped: bool,
}

/// The three averages of a session's rows, in picodollars, and their lines.
struct Averages {
    lines: Vec<String>,
    finished: Amount,
    started: Amount,
    skills: Amount,
}

fn averages(rows: &[AgentRow], inputs: &TripInputs, minimum: u64) -> Averages {
    let sum = |counted: &dyn Fn(&AgentRow) -> bool| -> Amount {
        let cost = rows.iter().filter(|row| counted(row)).map(|row| row.cost);
        let cost: Amount = cost.sum();
        if inputs.missing.is_empty() {
            cost
        } else {
            cost.lacking()
        }
    };
    let is_skill = |row: &AgentRow| is_skill_role(&row.role);
    let counted = |step: &String| !inputs.excluded.contains(step);
    let finished: Vec<&String> = inputs
        .finished
        .iter()
        .filter(|step| counted(step))
        .collect();
    let started = inputs.started.iter().filter(|step| counted(step)).count() as u64;
    let average =
        |cost: Amount, count: u64| cost.map(|cost| cost / u128::from(count.max(minimum).max(1)));
    let enough = finished.len() as u64 >= minimum;
    let finished_average = average(
        sum(&|row| finished.iter().any(|step| **step == row.item)),
        finished.len() as u64,
    );
    let started_average = average(
        sum(&|row| !is_skill(row) && !inputs.excluded.contains(&row.item)),
        started,
    );
    // With no target and no skill step there is nothing to miss.
    let skills_average = if inputs.skill_targets == 0 && !rows.iter().any(is_skill) {
        Amount::ZERO
    } else {
        average(sum(&is_skill), inputs.skill_targets)
    };
    let lines = vec![
        format!("spend {}", show_cents(sum(&|_| true))),
        format!(
            "finished {} {}",
            finished.len(),
            if enough {
                show_cents(finished_average)
            } else {
                "-".to_owned()
            }
        ),
        format!("started {started} {}", show_cents(started_average)),
        format!(
            "skills {} {}",
            inputs.skill_targets,
            show_cents(skills_average)
        ),
    ];
    Averages {
        lines,
        finished: if enough {
            finished_average
        } else {
            Amount::ZERO
        },
        started: started_average,
        skills: skills_average,
    }
}

fn is_skill_role(role: &str) -> bool {
    role == "skill" || role == "skill/sub"
}

/// An amount's reliable part in cents; 0 with none, which trips nothing.
fn floor_cents(amount: Amount) -> u64 {
    amount.floor().map_or(0, cents)
}

/// A line naming what the figures lack: `missing <item> <what>`, `-` for
/// what may belong to any step.
#[must_use]
pub fn missing_line(item: &str, what: &str) -> String {
    format!("missing {item} {}", super::table::one_line(what))
}

/// Read a [`missing_line`] back: the item and what is missing.
#[must_use]
pub fn parse_missing_line(line: &str) -> Option<(String, String)> {
    let (item, what) = line.strip_prefix("missing ")?.split_once(' ')?;
    (!item.is_empty() && !what.is_empty()).then(|| (item.to_owned(), what.to_owned()))
}

/// The lines naming what the session's figures lack, each once.
#[must_use]
pub fn missing_lines(rows: &[AgentRow], gaps: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = gaps.iter().map(|what| missing_line("-", what)).collect();
    for row in rows.iter().filter(|row| !row.cost.is_known()) {
        let who = super::table::one_line(&row.description);
        let what = if row.gaps.is_empty() {
            "its cost".to_owned()
        } else {
            row.gaps.join(", ")
        };
        lines.push(missing_line(&row.item, &format!("{who}: {what}")));
    }
    let mut seen = BTreeSet::new();
    lines.retain(|line| seen.insert(line.clone()));
    lines
}

/// The gaps the verdict names; the `missing` lines hold them all.
const MISSING_SHOWN: usize = 3;

/// The verdict line: the first of `over` past `limit` cents, else `can't
/// tell` with what `missing` lines name, else `ok`.
fn verdict(over: Option<(&str, u64)>, limit: u64, missing: &[String]) -> String {
    let dollars = super::settings::dollars;
    let limit = dollars(limit);
    if let Some((which, figure)) = over {
        return format!("tripwire {limit} tripped {which} {}", dollars(figure));
    }
    if missing.is_empty() {
        return format!("tripwire {limit} ok");
    }
    format!("tripwire {limit} can't tell: {}", shown_missing(missing))
}

/// The first gaps the `missing` lines name, and how many more there are.
pub(super) fn shown_missing(missing: &[String]) -> String {
    let shown: Vec<String> = missing
        .iter()
        .take(MISSING_SHOWN)
        .map(|line| parse_missing_line(line).map_or_else(|| line.clone(), |(_, what)| what))
        .collect();
    let more = match missing.len().saturating_sub(MISSING_SHOWN) {
        0 => String::new(),
        more => format!("; {more} more"),
    };
    format!("{}{more}", shown.join("; "))
}

/// Compute the three averages and check them against `limit` cents.
#[must_use]
pub fn tripwire(rows: &[AgentRow], inputs: &TripInputs, limit: u64, minimum: u64) -> Trip {
    let figures = averages(rows, inputs, minimum);
    let mut lines = figures.lines;
    let over = [
        ("finished", floor_cents(figures.finished)),
        ("started", floor_cents(figures.started)),
        ("skills", floor_cents(figures.skills)),
    ]
    .into_iter()
    .find(|(_, figure)| *figure > limit);
    let missing = inputs.missing_lines(rows);
    lines.extend(missing.iter().cloned());
    lines.push(verdict(over, limit, &missing));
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
    /// The ids of its first and last request, encoded; `-` when unknown.
    pub first_id: String,
    pub last_id: String,
    /// Picodollars.
    pub cost: Amount,
}

impl CarriedRow {
    /// The row as [`once`] compares it; the `index`th of the carried ones. An
    /// agent's key names its session; a call's doesn't.
    fn seen(&self, index: usize) -> once::Seen<'_> {
        once::Seen {
            session: if self.key.starts_with(cli::KEY_PREFIX) {
                format!("#{index}")
            } else {
                self.key.clone()
            },
            key: &self.key,
            agent: &self.agent,
            item: &self.item,
            role: &self.role,
            first: &self.first,
            last: &self.last,
            first_id: self.first_id.clone(),
            last_id: self.last_id.clone(),
            cost: self.cost,
        }
    }
}

/// A row of this session as [`once`] compares it with the carried ones.
fn seen_live(row: &AgentRow) -> once::Seen<'_> {
    let id = |id: &str| {
        if id.is_empty() {
            "-".to_owned()
        } else {
            encode_id(id)
        }
    };
    once::Seen {
        session: String::new(),
        key: row.cli_key.as_deref().unwrap_or_default(),
        agent: agent_id(&row.id),
        item: &row.item,
        role: &row.role,
        first: &row.first,
        last: &row.last,
        first_id: id(&row.first_id),
        last_id: id(&row.last_id),
        cost: row.cost,
    }
}

/// A panel CLI call's identity: its `cli:` key names its step, role, round,
/// reviewer, attempt and status but not the reviewer it stood in for, so
/// a reviewer's own call and its substitute call in one round share it; its
/// start and end to the second tell them apart (#9354).
fn cli_identity(key: &str, first: &str, last: &str) -> String {
    format!("{key}@{}/{}", to_second(first), to_second(last))
}

/// The header of the run's carried rows file.
pub const CARRIED_HEADER: &str = "key\tagent\titem\trole\tfirst\tlast\tcost\tfirst_id\tlast_id";

/// The header an earlier version of larch wrote, with no request ids.
const CARRIED_HEADER_OLD: &str = "key\tagent\titem\trole\tfirst\tlast\tcost";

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

/// Render carried rows, the oldest session's first, as the run's file, what
/// two sessions recorded once ([`once`]).
#[must_use]
pub fn render_carried(rows: &[CarriedRow]) -> String {
    let seen: Vec<_> = (0..)
        .zip(rows)
        .map(|(index, row)| row.seen(index))
        .collect();
    let mut text = format!("{CARRIED_HEADER}\n");
    for (row, cost) in rows.iter().zip(once::count_once(&seen, 0).rows) {
        let Some(cost) = cost else { continue };
        let cells = [
            super::table::one_line(&row.key),
            super::table::one_line(&row.agent),
            super::table::one_line(&row.item),
            super::table::one_line(&row.role),
            to_second(&row.first),
            to_second(&row.last),
            show4(cost),
            super::table::one_line(&row.first_id),
            super::table::one_line(&row.last_id),
        ];
        text.push_str(&cells.join("\t"));
        text.push('\n');
    }
    text
}

/// Read the run's carried rows file; `None` for a line that is no row, or
/// for a first line that is no header.
#[must_use]
pub fn parse_carried(text: &str) -> Vec<Option<CarriedRow>> {
    let mut lines = text.lines();
    match lines.next() {
        None => return Vec::new(),
        Some(CARRIED_HEADER | CARRIED_HEADER_OLD) => {}
        Some(_) => return vec![None],
    }
    lines
        .map(
            |line| match line.split('\t').collect::<Vec<_>>().as_slice() {
                [key, agent, item, role, first, last, cost, ids @ ..]
                    if matches!(ids.len(), 0 | 2) =>
                {
                    Some(CarriedRow {
                        key: (*key).to_owned(),
                        agent: (*agent).to_owned(),
                        item: (*item).to_owned(),
                        role: (*role).to_owned(),
                        first: (*first).to_owned(),
                        last: (*last).to_owned(),
                        first_id: (*ids.first().unwrap_or(&"-")).to_owned(),
                        last_id: (*ids.last().unwrap_or(&"-")).to_owned(),
                        cost: Amount::parse(cost, parse_dollars4)?
                            .map(|cost| cost * TEN_THOUSANDTH),
                    })
                }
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
            && (self.steps.iter().any(|s| s == item) || super::work::is_item(item))
    }
}

/// Each limited step's and work's own cost: its rows in this session and
/// the carried rows of earlier ones, what two of them recorded once
/// ([`once`]).
#[must_use]
pub fn step_totals(rows: &[AgentRow], inputs: &StepInputs) -> BTreeMap<String, Amount> {
    let carried = (0..).zip(&inputs.carried);
    let seen: Vec<_> = carried
        .map(|(index, row)| row.seen(index))
        .chain(rows.iter().map(seen_live))
        .collect();
    let mut totals: BTreeMap<String, Amount> = BTreeMap::new();
    for (row, cost) in seen
        .iter()
        .zip(once::count_once(&seen, TEN_THOUSANDTH / 2).rows)
    {
        if let Some(cost) = cost
            && inputs.counts(row.item, row.role)
        {
            let total = totals.entry(row.item.to_owned()).or_default();
            *total = total.plus(cost);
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
/// skills average, each by the part of it that is reliable. Under the limit
/// with something missing, it can't tell (#9526).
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
    let session = session_spent(rows, |row| row.role == "session", inputs.missing.is_empty());
    let live: BTreeSet<&str> = rows
        .iter()
        .filter(|row| steps.counts(&row.item, &row.role))
        .map(|row| row.item.as_str())
        .collect();
    let mut costliest: Option<(&str, Amount)> = None;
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
            && costliest.is_none_or(|(_, top)| cost.floor() > top.floor())
        {
            costliest = Some((step, *cost));
        }
    }
    let mut missing = inputs.missing_lines(rows);
    for (step, _) in totals
        .iter()
        .filter(|(step, cost)| live.contains(step.as_str()) && !cost.is_known())
    {
        if !missing
            .iter()
            .any(|line| parse_missing_line(line).is_some_and(|(item, _)| item == *step))
        {
            missing.push(missing_line(
                step,
                &format!("{step}: part of its earlier cost"),
            ));
        }
    }
    if steps.partial {
        missing.push(missing_line(CARRIED, PARTIAL));
    }
    if !inputs.missing.is_empty() || steps.partial {
        costliest = costliest.map(|(step, cost)| (step, cost.lacking()));
    }
    let mut lines = figures.lines;
    lines.insert(1, format!("session {}", show_cents(session)));
    let partial = if steps.partial { " partial" } else { "" };
    lines.push(costliest.map_or_else(
        || format!("steps 0 - -{partial}"),
        |(step, cost)| format!("steps {} {step} {}{partial}", live.len(), show_cents(cost)),
    ));
    let over = costliest
        .into_iter()
        .map(|(step, cost)| (step, floor_cents(cost)))
        .chain([("skills", floor_cents(figures.skills))])
        .find(|(_, figure)| *figure > limit);
    lines.extend(missing.iter().cloned());
    lines.push(verdict(over, limit, &missing));
    Trip {
        lines,
        tripped: over.is_some(),
    }
}

/// The item of the carry's gap: no spending of the session's own, so no later
/// carry and no table takes it for one.
const CARRIED: &str = "carried";

/// What a run that carried earlier sessions' rows only in part lacks.
const PARTIAL: &str = "costs of earlier sessions, carried only in part";

/// Protocol 2's `loop <dollars>` line, put after `spend`: the loop
/// driver's row counts in no average and not in `spend`.
pub fn add_loop_line(lines: &mut Vec<String>, cost: Amount) {
    let at = lines
        .iter()
        .position(|line| line.starts_with("spend "))
        .map_or(0, |index| index + 1);
    lines.insert(at, format!("loop {}", show_cents(cost)));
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

/// A [`kept_trip_record`]'s second line when its pricing lacked nothing.
pub const KEPT_WHOLE: &str = "whole";

/// The words before the cause's kind in a [`kept_trip_record`]'s second line.
pub const KEPT_KIND: &str = "kind ";

/// What passed the limit in the figures `lines`, whose [`kept_trip_line`] is
/// `kept`: a `step`, a `work`, the `skills` average, or an earlier release's
/// other `average`. A step may be named as an average is, so the `steps` line
/// tells them apart as the judging did: the costliest step comes first.
fn trip_kind(lines: &[String], kept: &str) -> Option<&'static str> {
    let [limit, which, _] = kept_trip(kept)?;
    if super::work::is_item(which) {
        return Some("work");
    }
    let Some(steps) = lines.iter().find(|line| line.starts_with("steps ")) else {
        return Some(if which == "skills" {
            "skills"
        } else {
            "average"
        });
    };
    let dollars = super::settings::parse_dollars;
    let words = figure_words(steps);
    let over = || {
        let floor = Amount::parse(words.get(3)?, dollars)?.floor()?;
        Some(u64::try_from(floor).ok()? > dollars(limit)?)
    };
    if words.get(2).is_some_and(|step| step == which) && over() == Some(true) {
        return Some("step");
    }
    (which == "skills").then_some("skills")
}

/// The kept trip whole.
///
/// It is its [`kept_trip_line`], the cause's kind after [`KEPT_KIND`], then what the pricing that tripped lacked, a
/// [`missing_line`] each, or [`KEPT_WHOLE`]. A record of an earlier release
/// holds the first line alone (#9795).
#[must_use]
pub fn kept_trip_record(lines: &[String]) -> Option<String> {
    let first = kept_trip_line(lines)?;
    let kind = trip_kind(lines, &first).map(|kind| format!("{KEPT_KIND}{kind}"));
    let mut lacked: Vec<String> = lines
        .iter()
        .filter(|line| parse_missing_line(line).is_some())
        .cloned()
        .collect();
    if lacked.is_empty() {
        lacked.push(KEPT_WHOLE.to_owned());
    }
    let record: Vec<String> = std::iter::once(first).chain(kind).chain(lacked).collect();
    Some(record.join("\n"))
}

/// The limit, the cause and the figure of a [`kept_trip_line`]; `None` for a
/// session that could not be priced, and for a line that shows no trip: the
/// figure must be above a positive limit.
#[must_use]
pub fn kept_trip(line: &str) -> Option<[&str; 3]> {
    let words: Vec<&str> = line.split(' ').collect();
    let &["tripped", limit, which, figure] = words.as_slice() else {
        return None;
    };
    let limit_cents = super::settings::parse_dollars(limit).filter(|cents| *cents > 0)?;
    let above = super::settings::parse_dollars(figure)? > limit_cents;
    (above && !which.is_empty()).then_some([limit, which, figure])
}

/// The figure in cents a [`kept_trip_line`] names; `None` for a session that
/// could not be priced.
#[must_use]
pub fn kept_trip_figure(line: &str) -> Option<u64> {
    match line.split(' ').collect::<Vec<_>>().as_slice() {
        ["tripped", _, _, figure] => super::settings::parse_dollars(figure),
        _ => None,
    }
}

/// The kept trip's line for a session that could not be priced.
#[must_use]
pub fn unpriced_trip_line(why: &str) -> String {
    format!("tripped - unpriced: {}", why.lines().next().unwrap_or(""))
}

/// A figures line's words, an amount one word: `≥ 12.30` holds a space.
pub(crate) fn figure_words(line: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in line.split(' ') {
        match words.last_mut() {
            Some(last) if last == "≥" => *last = format!("≥ {word}"),
            _ => words.push(word.to_owned()),
        }
    }
    words
}

/// The tripwire's lines judged again at `limit` cents from their own
/// figures, pricing nothing.
///
/// Every line but the verdict is kept, the verdict rewritten. Lines with a
/// `steps` line are protocol 2's (#9354), judged by the costliest step and the skills average; older lines by their three
/// averages. What the lines lack stays lacking: under the limit the verdict
/// is then `can't tell`. `None` when the lines hold no figures.
#[must_use]
pub fn rejudge(lines: &[String], limit: u64) -> Option<Trip> {
    let words = |name: &str| {
        lines.iter().find_map(|line| {
            let words = figure_words(line);
            (words[0] == name).then(|| words[1..].to_vec())
        })
    };
    let amount = |text: &str| Amount::parse(text, super::settings::parse_dollars);
    let floor = |amount: Amount| {
        amount
            .floor()
            .map_or(0, |cents| u64::try_from(cents).unwrap_or(u64::MAX))
    };
    let figure = |name: &str| {
        words(name)
            .and_then(|words| words.get(1).cloned())
            .map(|text| amount(&text).map(floor))
    };
    let skills = figure("skills")??;
    let mut missing: Vec<String> = lines
        .iter()
        .filter(|line| parse_missing_line(line).is_some())
        .cloned()
        .collect();
    let partial = words("steps").is_some_and(|words| words.last().is_some_and(|w| w == "partial"));
    if missing.is_empty() && partial {
        missing.push(missing_line(CARRIED, PARTIAL));
    }
    let short = |line: &String| {
        let words = figure_words(line);
        words[1..].iter().any(|w| w == "?" || w.starts_with('≥'))
    };
    if missing.is_empty()
        && lines
            .iter()
            .any(|l| !l.starts_with("tripwire ") && short(l))
    {
        missing.push(missing_line("-", "part of its figures"));
    }
    let over = if let Some(mut step_words) = words("steps") {
        if step_words.len() == 4 && partial {
            step_words.pop();
        }
        let step = match step_words.as_slice() {
            [_, step, cost] if step != "-" => Some((step.clone(), floor(amount(cost)?))),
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
        &missing,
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
    /// Under the limit with something missing: what.
    CantTell {
        missing: String,
    },
}

/// Read the verdict line [`tripwire`] writes:
/// `tripwire <limit> ok`, `tripwire <limit> tripped <which> <figure>`, or
/// `tripwire <limit> can't tell: <what is missing>`.
#[must_use]
pub fn parse_trip_line(line: &str) -> Option<TripLine> {
    if let Some((_, missing)) = line
        .strip_prefix("tripwire ")
        .and_then(|rest| rest.split_once(' '))
        .and_then(|(_, rest)| rest.split_once("can't tell: "))
        .filter(|(before, _)| before.is_empty())
    {
        return Some(TripLine::CantTell {
            missing: missing.to_owned(),
        });
    }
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
            show_cents(row.cost),
            super::table::one_line(&row.description),
        );
    }
    text
}

const fn dash(text: &str) -> &str {
    if text.is_empty() { "-" } else { text }
}

/// Protocol 2's agents table header (#9151).
pub const AGENTS_HEADER: &str = "key\tagent\titem\trole\tmodel\trequests\tover_200k\tpeak\tinput\toutput\tcache_read\twrite_5m\twrite_1h\trewrites\trewritten\tstarts\tnotices\tfirst\tlast\tcost\tdescription\tto_150k\tto_200k\tto_250k\tpast_250k\topening\twritten_at\tfirst_id\tlast_id\theld_ids\tbilling";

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
            show4(row.cost),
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
            row.held.as_ref().filter(|_| row.requests > 0).map_or_else(
                || "-".to_owned(),
                |held| held.each_ref().map(|id| encode_id(id)).join(","),
            ),
            "-".to_owned(),
        ];
        text.push_str(&cells.join("\t"));
        text.push('\n');
    }
    text
}

/// A panel CLI call's agents-table cells: no Claude Code transcript, no
/// Claude request, and no context to band, so its agent, bands, opening,
/// `written_at` and request ids are `-`.
fn cli_cells(key: &str, row: &AgentRow) -> [String; 31] {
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
        show4(row.cost),
        super::table::one_line(&row.description),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        dash(),
        row.billing
            .map_or_else(dash, |billing| billing.as_str().to_owned()),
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
                let words = figure_words(line);
                (words[0] == name)
                    .then(|| Some((words.get(1)?.clone(), words.get(2)?.clone())))
                    .flatten()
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
    driver: Amount,
    agents: Amount,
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
        show4(driver),
        show4(agents),
        show4(driver.plus(agents)),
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
/// Not `whole`, the session has agents whose cost no row holds.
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
    whole: bool,
) -> String {
    let all: Vec<&AgentRow> = rows.iter().collect();
    let own = session_spent(rows, |row| row.description == session_agent, whole);
    let agents: Amount = rows
        .iter()
        .filter(|row| row.description != session_agent)
        .map(|row| row.cost)
        .sum();
    let agents = if whole { agents } else { agents.lacking() };
    let mut text = format!("{SESSION_TABLE}\n{SESSION_HEADER}\n");
    text.push_str(&summary_row(
        &format!("{key}.{session}"),
        &all,
        own,
        agents,
        skills.session,
        figures,
        note,
    ));
    text.push('\n');
    match loop_driver {
        Driver::Priced(row) => {
            let driver: Vec<&AgentRow> = row.into_iter().collect();
            let cost: Amount = driver.iter().map(|row| row.cost).sum();
            text.push_str(&summary_row(
                key,
                &driver,
                cost,
                Amount::ZERO,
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
