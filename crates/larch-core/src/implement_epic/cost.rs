//! Context measurement (section 15), pricing, and the tripwire (section 16).
//!
//! Pricing reads Claude Code transcripts: one `.jsonl` per agent plus its
//! `.meta.json` (description and the tool-use id that started it). Each
//! request counts once, priced by its own model at list price, with 5-minute
//! and 1-hour cache writes priced apart. An unpriced model, or a non-standard
//! tier or speed, fails: nothing unpriced counts as free.
//!
//! Protocol 1 prices from the compiled-in [`PRICES`]; protocol 2 from the
//! dated [`prices::PriceTable`], each transcript request at its model's
//! `metered` row.

pub mod prices;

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
pub const PRICES: [(&str, Price); 4] = [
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

/// The roles cost accounting knows.
pub const ROLES: [&str; 6] = ["own", "implement", "review", "fix", "check", "skill"];

/// A request whose context passes this many tokens is "over 200k".
const OVER: u64 = 200_000;
/// A cache rewrite writes at least this many tokens.
const REWRITE_TOKENS: u64 = 20_000;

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

/// Parse one transcript. Lines that are not JSON are skipped.
///
/// # Errors
/// Fails on a non-standard tier or speed.
pub fn parse_transcript(text: &str) -> Result<Transcript, String> {
    let mut transcript = Transcript::default();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match entry.get("type").and_then(Value::as_str) {
            Some("assistant") => read_assistant(&entry, &mut transcript, &mut seen)?,
            Some("user") => read_user(&entry, &mut transcript),
            Some("attachment") => read_attachment(&entry, &mut transcript),
            _ => {}
        }
    }
    Ok(transcript)
}

fn read_assistant(
    entry: &Value,
    transcript: &mut Transcript,
    seen: &mut BTreeSet<String>,
) -> Result<(), String> {
    let message = entry.get("message").unwrap_or(&Value::Null);
    if let Some(content) = message.get("content").and_then(Value::as_array) {
        for block in content {
            let is_agent = block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("name").and_then(Value::as_str) == Some("Agent");
            if let (true, Some(id)) = (is_agent, block.get("id").and_then(Value::as_str)) {
                transcript.started.insert(id.to_owned());
            }
        }
    }
    let Some(usage) = message.get("usage") else {
        return Ok(());
    };
    let id = message
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| entry.get("requestId").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    if id.is_empty() || !seen.insert(id.clone()) {
        return Ok(());
    }
    for (key, standard) in [("service_tier", "standard"), ("speed", "standard")] {
        if let Some(value) = usage.get(key).and_then(Value::as_str)
            && value != standard
        {
            return Err(format!("request {id} has {key} `{value}`"));
        }
    }
    transcript.requests.push(request(id, message, entry, usage));
    Ok(())
}

fn request(id: String, message: &Value, entry: &Value, usage: &Value) -> Request {
    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    let creation = usage.get("cache_creation");
    let (five_minute, one_hour) = creation.map_or_else(
        || (number(usage, "cache_creation_input_tokens"), 0),
        |creation| {
            (
                number(creation, "ephemeral_5m_input_tokens"),
                number(creation, "ephemeral_1h_input_tokens"),
            )
        },
    );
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
}

/// Price every agent and charge each to its item and role.
///
/// # Errors
/// Fails on an unpriced model or a non-standard tier.
pub fn price_agents(files: &[AgentFile], pricing: &Pricing) -> Result<Vec<AgentRow>, String> {
    let mut rows = Vec::new();
    let mut starter_of = BTreeMap::new();
    for file in files {
        let transcript = parse_transcript(&file.transcript)?;
        for tool_use in &transcript.started {
            starter_of.insert(tool_use.clone(), file.id.clone());
        }
        rows.push(row(file, &transcript, pricing)?);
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

fn row(file: &AgentFile, transcript: &Transcript, pricing: &Pricing) -> Result<AgentRow, String> {
    let (item, role) = classify(&file.description);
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
        let written = request.write_5m + request.write_1h;
        if let Some(previous) = previous
            && written >= REWRITE_TOKENS
            && request.cache_read.saturating_mul(2) < previous
        {
            row.rewrites += 1;
        }
        previous = Some(context);
        row.cost += request.priced(pricing)?;
        if row.first.is_empty() {
            row.first.clone_from(&request.time);
        }
        row.last.clone_from(&request.time);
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
            if ROLES.contains(&role.as_str()) || hops > 64 {
                row.item.clone_from(item);
                row.role = format!("{role}/sub");
                break;
            }
            parent.clone_from(next);
        }
    }
}

/// The session's agents: the newest `session <n>` agent and everything under
/// it.
#[must_use]
pub fn session_rows(rows: &[AgentRow], session: u32) -> Vec<AgentRow> {
    let wanted = session.to_string();
    let Some(root) = rows
        .iter()
        .filter(|row| row.role == "session" && row.item == wanted)
        .max_by(|a, b| a.first.cmp(&b.first))
    else {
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

/// Compute the three averages and check them against `limit` cents.
#[must_use]
pub fn tripwire(rows: &[AgentRow], inputs: &TripInputs, limit: u64, minimum: u64) -> Trip {
    let total: u128 = rows.iter().map(|row| row.cost).sum();
    let is_skill = |row: &AgentRow| row.role == "skill" || row.role == "skill/sub";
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
    let mut lines = vec![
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
    let over = [
        ("finished", finished_average.unwrap_or(0)),
        ("started", started_average),
        ("skills", skills_average),
    ]
    .into_iter()
    .find(|(_, figure)| *figure > limit);
    let limit_text = dollars(limit);
    lines.push(over.map_or_else(
        || format!("tripwire {limit_text} ok"),
        |(which, figure)| format!("tripwire {limit_text} tripped {which} {}", dollars(figure)),
    ));
    Trip {
        lines,
        tripped: over.is_some(),
    }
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

#[cfg(test)]
mod tests;
