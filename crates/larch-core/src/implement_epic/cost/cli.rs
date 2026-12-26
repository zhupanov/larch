//! The panel's command-line calls in the costs under protocol 2 (#9183).
//!
//! Every reviewer call that ran a CLI leaves one row in its step's
//! `cli-usage.tsv`, and each row becomes one `cli:` row of the session's
//! agents table, priced at its model's row for the call's billing mode. A
//! Codex call that resumes a thread reports the thread's running total, so
//! each Codex call keeps that total in a file of its own (posted on the
//! step's PR), and a resumed call counts only what it added to the highest
//! total kept for its thread.
//!
//! On disk, in both files, a Codex `input` holds the cache writes too, as
//! larch 58.1.2 and older wrote it (#9455). Reading takes them off, so files
//! of every version price and resume alike.
//!
//! Every function here is pure; the CLI owns the files and the forge.

use super::{AgentRow, Amount, TEN_THOUSANDTH, prices::Billing, prices::PriceTable};
use crate::implement_epic::{
    is_token,
    panel_pins::{Cli, Role},
    records::CostRow,
};
use crate::reviewer_panel::PanelUsage;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// A step's usage rows, one per call that ran a CLI.
pub const USAGE_FILE: &str = "cli-usage.tsv";

/// The usage file's header.
pub const USAGE_HEADER: &str = "step\trole\tround\treviewer\tattempt\tmodel\tinput\tcache_read\tcache_write\toutput\treasoning\tseconds\tstart\tend\tstatus\tcache_write_1h\tbilling";

/// The header of a usage file written before a row carried its billing
/// mode.
const OLD_HEADER: &str = "step\trole\tround\treviewer\tattempt\tmodel\tinput\tcache_read\tcache_write\toutput\treasoning\tseconds\tstart\tend\tstatus\tcache_write_1h";

/// The statuses a call ends with.
pub const STATUSES: [&str; 6] = ["ok", "failed", "late", "kept", "stopped", LOST];

/// The status of a call whose process ended without saying how the call did,
/// or whether its CLI ran (#9794).
pub const LOST: &str = "lost";

/// What a token cell of a call whose charge is incomplete begins with: the
/// call used at least that many.
const AT_LEAST: &str = "≥";

/// What a gap in the charges of the panel's calls begins with, so that it is
/// told from every other gap of a session (#9794).
pub const CALLS_GAP: &str = "the panel's calls";

/// The prefix of a CLI call's key in the agents table.
pub const KEY_PREFIX: &str = "cli:";

/// One row of a step's `cli-usage.tsv`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsageRow {
    pub step: String,
    pub role: Role,
    pub round: String,
    pub reviewer: Cli,
    pub attempt: String,
    pub model: String,
    pub usage: PanelUsage,
    /// Whether `usage` is all the call spent.
    pub whole: bool,
    pub start: String,
    pub end: String,
    pub status: String,
    pub billing: Billing,
}

impl UsageRow {
    /// The row's key: `cli:<step>:<role>:<round>:<reviewer>:<attempt>:<status>`.
    #[must_use]
    pub fn key(&self) -> String {
        format!(
            "{KEY_PREFIX}{}:{}:{}:{}:{}:{}",
            self.step,
            self.role.as_str(),
            self.round,
            self.reviewer.as_str(),
            self.attempt,
            self.status
        )
    }

    /// The cost row's role: `<role>-<reviewer>`.
    #[must_use]
    pub fn cost_role(&self) -> String {
        cli_role(self.role, self.reviewer)
    }

    /// `<step> <role> [<k>] <reviewer>`: `<k>` a vote's discussion round, or
    /// a check's or a later review's round; none for the first review.
    #[must_use]
    pub fn description(&self) -> String {
        let k = match self.role {
            Role::Discuss => self.round.split_once('-').map(|(_, k)| k.to_owned()),
            Role::Review if self.round == "1" => None,
            Role::Review | Role::Check => Some(self.round.clone()),
        };
        let mut words = vec![self.step.clone(), self.role.as_str().to_owned()];
        words.extend(k);
        words.push(self.reviewer.as_str().to_owned());
        words.join(" ")
    }
}

/// Whether `text` names a step, or a work outside steps (#9184), whose rows
/// are kept under its key, `@<qref>`.
fn is_step(text: &str) -> bool {
    is_token(text) || crate::implement_epic::work::is_key(text)
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether `text` is a round, `<n>` or `<n>-<k>`.
fn is_round(text: &str) -> bool {
    text.split('-').count() <= 2 && text.split('-').all(is_number)
}

/// What a key as [`UsageRow::key`] writes it says of its call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallKey<'a> {
    pub step: &'a str,
    pub role: Role,
    pub round: &'a str,
    pub reviewer: Cli,
    /// One of [`STATUSES`].
    pub status: &'a str,
}

impl<'a> CallKey<'a> {
    /// Read a key; `None` for a text [`UsageRow::key`] doesn't write.
    #[must_use]
    pub fn parse(text: &'a str) -> Option<Self> {
        let words: Vec<&str> = text.strip_prefix(KEY_PREFIX)?.split(':').collect();
        let [step, role, round, reviewer, attempt, status] = *words.as_slice() else {
            return None;
        };
        let key = Self {
            step,
            role: Role::parse(role)?,
            round,
            reviewer: Cli::parse(reviewer)?,
            status,
        };
        (is_step(step) && is_round(round) && is_number(attempt) && STATUSES.contains(&status))
            .then_some(key)
    }
}

/// Whether `text` is a key as [`UsageRow::key`] writes it.
#[must_use]
pub fn is_cli_key(text: &str) -> bool {
    CallKey::parse(text).is_some()
}

/// A CLI call's cost role: `review-codex`, `discuss-cursor`, `check-opus`.
#[must_use]
pub fn cli_role(role: Role, cli: Cli) -> String {
    format!("{}-{}", role.as_str(), cli.as_str())
}

/// Whether `role` is a CLI call's cost role.
#[must_use]
pub fn is_cli_role(role: &str) -> bool {
    role.split_once('-')
        .is_some_and(|(role, cli)| Role::parse(role).is_some() && Cli::parse(cli).is_some())
}

/// The `input` cell a usage row of `cli` holds: Codex's with its cache
/// writes, any other's as counted.
#[must_use]
pub const fn input_cell(cli: Cli, usage: &PanelUsage) -> u64 {
    match cli {
        Cli::Codex => codex_input_on_disk(usage),
        Cli::Cursor | Cli::Opus | Cli::Fable => usage.input,
    }
}

/// A usage row's six token cells, `input` to `reasoning` and then
/// `cache_write_1h`; each begins `≥` unless `whole`.
#[must_use]
pub fn token_cells(cli: Cli, usage: &PanelUsage, whole: bool) -> [String; 6] {
    [
        input_cell(cli, usage),
        usage.cache_read,
        usage.cache_write,
        usage.output,
        usage.reasoning,
        usage.cache_write_1h,
    ]
    .map(|count| format!("{}{count}", if whole { "" } else { AT_LEAST }))
}

const fn codex_input_on_disk(usage: &PanelUsage) -> u64 {
    usage.input.saturating_add(usage.cache_write)
}

/// Read a step's `cli-usage.tsv` by column name. `name` says which file it
/// is in a fault.
///
/// # Errors
/// Names the file and line of a first line that is no known header, a row
/// it cannot read, and a `cache_write_1h` above its `cache_write`.
pub fn parse_usage(name: &str, text: &str) -> Result<Vec<UsageRow>, String> {
    let (rows, faults) = read_usage(name, text);
    faults.into_iter().next().map_or(Ok(rows), Err)
}

/// The rows of a step's `cli-usage.tsv` that can be read, and each fault
/// [`parse_usage`] names.
#[must_use]
pub fn read_usage(name: &str, text: &str) -> (Vec<UsageRow>, Vec<String>) {
    let mut lines = text.lines().enumerate();
    let header = lines.next().map_or("", |(_, line)| line);
    if header != USAGE_HEADER && header != OLD_HEADER {
        let fault = format!(
            "{name} line 1: no usage header (`{}`)",
            header.chars().take(80).collect::<String>()
        );
        return (Vec::new(), vec![fault]);
    }
    let columns: Vec<&str> = header.split('\t').collect();
    let (mut rows, mut faults) = (Vec::new(), Vec::new());
    for (index, line) in lines {
        match parse_row(&columns, line) {
            Ok(row) => rows.push(row),
            Err(why) => faults.push(format!("{name} line {}: {why}", index + 1)),
        }
    }
    (rows, faults)
}

/// Read one row as [`USAGE_HEADER`] names its cells.
///
/// # Errors
/// As [`parse_usage`].
pub fn parse_usage_row(line: &str) -> Result<UsageRow, String> {
    parse_row(&USAGE_HEADER.split('\t').collect::<Vec<_>>(), line)
}

fn parse_row(columns: &[&str], line: &str) -> Result<UsageRow, String> {
    let cells: Vec<&str> = line.split('\t').collect();
    if cells.len() != columns.len() {
        return Err(format!(
            "{} fields where the header has {}",
            cells.len(),
            columns.len()
        ));
    }
    let cell: BTreeMap<&str, &str> = columns.iter().copied().zip(cells).collect();
    let get = |name: &str| cell.get(name).copied().unwrap_or("");
    let number = |name: &str| {
        get(name)
            .trim_start_matches(AT_LEAST)
            .parse::<u64>()
            .map_err(|_| format!("{name} `{}` is no whole number", get(name)))
    };
    let step = get("step");
    if !is_step(step) {
        return Err(format!("step `{step}` is no step name"));
    }
    let role = Role::parse(get("role"))
        .ok_or_else(|| format!("role `{}` is none of review, discuss, check", get("role")))?;
    let reviewer = Cli::parse(get("reviewer")).ok_or_else(|| {
        format!(
            "reviewer `{}` is none of codex, cursor, opus, fable",
            get("reviewer")
        )
    })?;
    let round = get("round");
    if !is_round(round) {
        return Err(format!("round `{round}` is no round"));
    }
    let attempt = get("attempt");
    if !is_number(attempt) {
        return Err(format!("attempt `{attempt}` is no whole number"));
    }
    let model = get("model");
    if model.is_empty() || model.contains(' ') {
        return Err(format!("model `{model}` is no model"));
    }
    let status = get("status");
    if !STATUSES.contains(&status) {
        return Err(format!(
            "status `{status}` is none of {}",
            STATUSES.join(", ")
        ));
    }
    let billing = match cell.get("billing") {
        Some(text) => Billing::parse(text)
            .ok_or_else(|| format!("billing `{text}` is neither subscription nor metered"))?,
        None => reviewer.billing(crate::accounts::AccountRoute::Login),
    };
    let input = number("input")?;
    let cache_write = number("cache_write")?;
    let usage = PanelUsage {
        input: match reviewer {
            Cli::Codex => input.saturating_sub(cache_write),
            Cli::Cursor | Cli::Opus | Cli::Fable => input,
        },
        cache_read: number("cache_read")?,
        cache_write,
        cache_write_1h: number("cache_write_1h")?,
        output: number("output")?,
        reasoning: number("reasoning")?,
    };
    number("seconds")?;
    if usage.cache_write_1h > usage.cache_write {
        return Err(format!(
            "cache_write_1h {} is above cache_write {}",
            usage.cache_write_1h, usage.cache_write
        ));
    }
    Ok(UsageRow {
        step: step.to_owned(),
        role,
        round: round.to_owned(),
        reviewer,
        attempt: attempt.to_owned(),
        model: model.to_owned(),
        usage,
        whole: !["input", "cache_read", "cache_write", "output"]
            .iter()
            .any(|name| get(name).starts_with(AT_LEAST)),
        start: get("start").to_owned(),
        end: get("end").to_owned(),
        status: status.to_owned(),
        billing,
    })
}

/// Price each usage row as one `cli:` row of the agents table, at its
/// model's row for its billing mode.
///
/// # Errors
/// `model <model> (<mode>): add its row to prices.tsv` for a row whose model
/// and mode have no row in `table`.
pub fn price_usage(rows: &[UsageRow], table: &PriceTable) -> Result<Vec<AgentRow>, String> {
    rows.iter().map(|row| price_row(row, table)).collect()
}

fn price_row(row: &UsageRow, table: &PriceTable) -> Result<AgentRow, String> {
    let usage = &row.usage;
    let request = super::Request {
        id: String::new(),
        model: row.model.clone(),
        time: row.start.clone(),
        input: usage.input,
        output: usage.output,
        cache_read: usage.cache_read,
        write_5m: usage.cache_write - usage.cache_write_1h,
        write_1h: usage.cache_write_1h,
        split_unread: false,
    };
    let cost = Amount::from(table.lookup(&row.model, row.billing)?.cost(&request));
    Ok(AgentRow {
        id: "-".to_owned(),
        cli_key: Some(row.key()),
        billing: Some(row.billing),
        description: row.description(),
        item: row.step.clone(),
        role: row.cost_role(),
        requests: 1,
        peak: usage.input + usage.cache_read + usage.cache_write,
        input: usage.input,
        output: usage.output,
        cache_read: usage.cache_read,
        write_5m: request.write_5m,
        write_1h: request.write_1h,
        starts: 1,
        first: row.start.clone(),
        last: row.end.clone(),
        // A subscription's call adds nothing to the run, whatever it used.
        cost: if row.whole || row.billing == Billing::Subscription {
            cost
        } else {
            cost.lacking()
        },
        models: BTreeSet::from([row.model.clone()]),
        ..AgentRow::default()
    })
}

/// A `cli:` row of an earlier costs comment as the agents row it was
/// written from.
///
/// So a costs comment rewritten without the run's usage files keeps it, cost
/// and all; an agent's row that names its agent likewise
/// (#9526). `None` for any other row.
#[must_use]
pub fn recorded_row(row: &CostRow) -> Option<AgentRow> {
    fn number<T: std::str::FromStr + Default>(row: &CostRow, name: &str) -> T {
        row.column(name).parse().unwrap_or_default()
    }
    let call = row.key.starts_with(KEY_PREFIX);
    let agent = row.column("agent");
    if !call && (agent == "-" || row.role == super::driver::ROLE) {
        return None;
    }
    let id = |name: &str| super::driver::decode_id(row.column(name)).unwrap_or_default();
    let models = match row.column("model") {
        "-" => BTreeSet::new(),
        models => models.split(',').map(str::to_owned).collect(),
    };
    Some(AgentRow {
        id: agent.to_owned(),
        cli_key: call.then(|| row.key.clone()),
        billing: Billing::parse(row.column("billing")),
        bands: ["to_150k", "to_200k", "to_250k", "past_250k"].map(|band| number(row, band)),
        opening: row.column("opening").parse().ok(),
        first_id: id("first_id"),
        last_id: id("last_id"),
        held: row
            .column("held_ids")
            .split_once(',')
            .and_then(|(first, last)| {
                let decode = super::driver::decode_id;
                Some([decode(first)?, decode(last)?])
            }),
        description: row.description.clone(),
        item: row.item.clone(),
        role: row.role.clone(),
        requests: number(row, "requests"),
        over: number(row, "over_200k"),
        peak: number(row, "peak"),
        input: number(row, "input"),
        output: number(row, "output"),
        cache_read: number(row, "cache_read"),
        write_5m: number(row, "write_5m"),
        write_1h: number(row, "write_1h"),
        rewrites: number(row, "rewrites"),
        rewritten: number(row, "rewritten"),
        starts: number(row, "starts"),
        notices: number(row, "notices"),
        first: row.first.clone(),
        last: row.last.clone(),
        cost: row.cost.map(|cost| cost * TEN_THOUSANDTH),
        models,
        ..AgentRow::default()
    })
}

/// The one line of a Codex thread's total: `<thread id>` and its input (its
/// cache writes included), cache read, cache write, output and reasoning
/// totals, tab-separated.
#[must_use]
pub fn total_line(thread: &str, total: &PanelUsage) -> String {
    format!(
        "{thread}\t{}\t{}\t{}\t{}\t{}",
        codex_input_on_disk(total),
        total.cache_read,
        total.cache_write,
        total.output,
        total.reasoning
    )
}

/// Read a total file back: its thread and totals. `None` for any other
/// text.
#[must_use]
pub fn parse_total(text: &str) -> Option<(String, PanelUsage)> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let fields: Vec<&str> = line.split('\t').collect();
    let [thread, input, cache_read, cache_write, output, reasoning] = fields.as_slice() else {
        return None;
    };
    if !is_token(thread) {
        return None;
    }
    let cache_write = cache_write.parse().ok()?;
    Some((
        (*thread).to_owned(),
        PanelUsage {
            input: input.parse::<u64>().ok()?.saturating_sub(cache_write),
            cache_read: cache_read.parse().ok()?,
            cache_write,
            cache_write_1h: 0,
            output: output.parse().ok()?,
            reasoning: reasoning.parse().ok()?,
        },
    ))
}

/// A total file's name:
/// `usage-<role>-<round>-codex-<attempt>[-for-<reviewer>]-<digest>.md`,
/// `<digest>` the first 12 hex digits of the line's SHA-256, so two calls
/// of one round and attempt keep two files.
#[must_use]
pub fn total_file_name(
    role: Role,
    round: &str,
    attempt: u8,
    for_reviewer: Option<Cli>,
    line: &str,
) -> String {
    let digest = crate::hex_lower(&Sha256::digest(line.as_bytes()));
    let substitute = for_reviewer.map_or_else(String::new, |cli| format!("-for-{}", cli.as_str()));
    format!(
        "usage-{}-{round}-codex-{attempt}{substitute}-{}.md",
        role.as_str(),
        &digest[..12]
    )
}

/// A resumed call's baseline: field by field, the highest total kept for
/// `thread` among `texts`, the total files' texts. Any other text is
/// passed over.
#[must_use]
pub fn baseline<'a>(thread: &str, texts: impl IntoIterator<Item = &'a str>) -> PanelUsage {
    let mut highest = PanelUsage::default();
    for (id, total) in texts.into_iter().filter_map(parse_total) {
        if id != thread {
            continue;
        }
        highest.input = highest.input.max(total.input);
        highest.cache_read = highest.cache_read.max(total.cache_read);
        highest.cache_write = highest.cache_write.max(total.cache_write);
        highest.output = highest.output.max(total.output);
        highest.reasoning = highest.reasoning.max(total.reasoning);
    }
    highest
}

#[cfg(test)]
mod tests;
