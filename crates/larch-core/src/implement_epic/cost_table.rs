//! The per-step cost table (#9156).
//!
//! Each step's PRs, risk, lines changed, dollars in all and by role, review
//! figures and the owner's context, then the shared costs no step owns,
//! then means, medians and dollars per 1,000 lines changed.
//!
//! Pure: the caller reads the state, the costs and timeline comments, the
//! session priced now, and each PR's size, and hands them in. Every figure
//! is exact until it is printed, rounded half up.

use super::cost::{
    Amount,
    cli::KEY_PREFIX,
    driver::ROLE as LOOP_ROLE,
    once::{Seen, count_once},
};
use super::records::CostRow;
use super::table::StepState;
use std::collections::BTreeSet;

/// The table's columns, in order.
pub const COLUMNS: [&str; 22] = [
    "Step",
    "Issue",
    "PRs",
    "Kind",
    "Lines",
    "Dollars",
    "Own",
    "Fix",
    "Review-opus",
    "Discuss-opus",
    "Other",
    "Rounds/3",
    "Blocking",
    "Not blocking",
    "Capped",
    "Alone",
    "Peak k",
    "Over 150k",
    "Over 200k",
    "Fixer rounds",
    "Codex k in/cached/out",
    "Cursor k in/cached/out",
];

/// The `Lines` column; the summary rows cover it through `Fixer rounds`.
const LINES: usize = 4;
/// The `Dollars` column, where every shared and `shared in` row puts its figure.
const DOLLARS: usize = 5;
/// The `Fixer rounds` column.
const FIXER: usize = 19;
/// Ten-thousandths of a dollar in a dollar.
const DOLLAR: u128 = 10_000;

/// The line a table that can't be made prints instead (`loop-end` at done).
#[must_use]
pub fn none_line(why: &str) -> String {
    format!("Each step's cost: none, {}", super::table::one_line(why))
}

/// A step of the state, as the table shows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepInput {
    pub name: String,
    pub state: StepState,
    pub issue: Option<String>,
    pub prs: Vec<String>,
    /// The level of the step's last `risk` line, its kind for a step that is
    /// no issue step, or `-`.
    pub kind: String,
    /// Additions plus deletions over its PRs; `None` with no PR, or when the
    /// forge gives no size for one of them.
    pub lines: Option<u64>,
    /// The state's `rounds`, `blocking`, `other`, `capped` and
    /// `decided_alone`; `None` is `-`.
    pub counts: [Option<u32>; 5],
}

/// One session's agent rows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Charged {
    pub key: String,
    pub rows: Vec<CostRow>,
    /// When its costs comment ends before the last line of its timeline: the
    /// time the comment ends at (`YYYY-MM-DDTHH:MM:SSZ`).
    pub floor: Option<String>,
    /// Its loop row prices the loop driver's whole transcript, as version
    /// 58's and protocol 1's do, not its own interval (a comment with no
    /// `driver-interval` line). The newest row of each transcript counts.
    pub whole_loop: bool,
    /// What its costs lack that may belong to any step (#9526).
    pub missing: Vec<String>,
}

impl Charged {
    /// Whether its rows may leave out some of any step's cost.
    const fn is_short(&self) -> bool {
        self.floor.is_some() || !self.missing.is_empty()
    }
}

/// What the table is made from.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Inputs {
    /// Every session of the epic, not the run's own alone.
    pub all: bool,
    /// The run's own session's key.
    pub own: String,
    /// With `all`, every session's key, oldest first.
    pub keys: Vec<String>,
    /// The sessions whose rows count.
    pub sessions: Vec<Charged>,
    /// The steps the run's own session started.
    pub started: Vec<String>,
    /// A limited run's table (#9161): the key of its first session; `keys`
    /// are the sessions from it on.
    pub since: Option<String>,
    /// With `since`, the steps the limited run counted, shown with those its
    /// sessions charged.
    pub counted: Vec<String>,
    /// The run's own session can't be priced now and has no costs comment.
    pub own_unpriced: bool,
    /// The date of the prices, `YYYY-MM-DD`.
    pub prices_read: Option<String>,
    /// The state's steps, in its order.
    pub steps: Vec<StepInput>,
}

/// A step's dollars.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Dollars {
    Unknown,
    Known,
    /// At least those shown: a session that charged it missed its last checkpoint.
    Floor,
}

/// What the rows charged to one step add up to.
#[derive(Clone, Debug, Default)]
struct Figures {
    rows: usize,
    /// Ten-thousandths of a dollar: in all, `own`, `fix`, `review-opus`,
    /// `discuss-opus`, any other.
    dollars: [Amount; 6],
    owners: usize,
    peak: u64,
    over_150k: u64,
    unbanded: bool,
    over_200k: u64,
    fix_rounds: BTreeSet<u32>,
    codex: Option<[u64; 3]>,
    cursor: Option<[u64; 3]>,
}

fn number(row: &CostRow, column: &str) -> Option<u64> {
    row.column(column).parse().ok()
}

impl Figures {
    const fn state(&self) -> Dollars {
        if self.dollars[0].is_known() {
            Dollars::Known
        } else {
            Dollars::Floor
        }
    }

    /// Any of its dollars may be short.
    fn lack(&mut self) {
        self.dollars = self.dollars.map(Amount::lacking);
    }

    fn add(&mut self, row: &CostRow, floor: bool) {
        self.rows += 1;
        let slot = match row.role.as_str() {
            "own" => 1,
            "fix" => 2,
            "review-opus" => 3,
            "discuss-opus" => 4,
            _ => 5,
        };
        for slot in [0, slot] {
            self.dollars[slot] = self.dollars[slot].plus(row.cost);
        }
        if floor {
            self.lack();
        }
        if row.role == "own" {
            self.owners += 1;
            self.peak = self.peak.max(number(row, "peak").unwrap_or(0));
            self.over_200k += number(row, "over_200k").unwrap_or(0);
            match ["to_200k", "to_250k", "past_250k"]
                .iter()
                .map(|band| number(row, band))
                .sum::<Option<u64>>()
            {
                Some(over) => self.over_150k += over,
                None => self.unbanded = true,
            }
        }
        if row.role == "fix"
            && let [_, "fix", round] = row.description.split(' ').collect::<Vec<_>>().as_slice()
            && let Ok(round) = round.parse()
        {
            self.fix_rounds.insert(round);
        }
        let tokens =
            ["input", "cache_read", "output"].map(|column| number(row, column).unwrap_or(0));
        let cli = if row.role.ends_with("-codex") {
            Some(&mut self.codex)
        } else if row.role.ends_with("-cursor") {
            Some(&mut self.cursor)
        } else {
            None
        };
        if let Some(cli) = cli {
            let sum = cli.get_or_insert([0; 3]);
            for (total, add) in sum.iter_mut().zip(tokens) {
                *total += add;
            }
        }
    }
}

/// The loop driver's row: keyed by the bare session key.
fn is_loop(row: &CostRow) -> bool {
    !row.key.starts_with(KEY_PREFIX) && !row.key.contains('.')
}

/// A session agent's own row.
fn is_session(row: &CostRow) -> bool {
    !is_loop(row) && row.role == "session"
}

/// Thousands of tokens, rounded half up.
const fn thousands(tokens: u64) -> u64 {
    tokens.saturating_add(500) / 1000
}

/// `num / den` with `decimals` places, rounded half up.
fn ratio(num: u128, den: u128, decimals: u32) -> String {
    let scale = 10u128.pow(decimals);
    let rounded = (num * scale * 2 + den) / (2 * den);
    if decimals == 0 {
        return rounded.to_string();
    }
    format!(
        "{}.{:0width$}",
        rounded / scale,
        rounded % scale,
        width = decimals as usize
    )
}

fn dollars(amount: u128) -> String {
    ratio(amount, DOLLAR, 2)
}

/// A figure as an exact fraction.
#[derive(Clone, Copy, Debug)]
struct Fraction {
    num: u128,
    den: u128,
}

/// The shared costs a step, and what is known of them all: a figure that adds
/// them in is of the same kind.
#[derive(Clone, Copy, Debug)]
struct Share {
    part: Fraction,
    whole: Amount,
}

impl Share {
    fn show(self, figure: Fraction) -> String {
        self.whole.show(|_| figure.show(2))
    }
}

impl Fraction {
    const fn plus(self, other: Self) -> Self {
        Self {
            num: self.num * other.den + other.num * self.den,
            den: self.den * other.den,
        }
    }

    fn show(self, decimals: u32) -> String {
        ratio(self.num, self.den, decimals)
    }
}

/// Mean and median of `values` over `scale`, or `None` with none.
fn mean_median(values: &mut [u128], scale: u128) -> Option<(Fraction, Fraction)> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let count = values.len() as u128;
    let mean = Fraction {
        num: values.iter().sum(),
        den: count * scale,
    };
    let middle = values.len() / 2;
    let median = if values.len().is_multiple_of(2) {
        Fraction {
            num: values[middle - 1] + values[middle],
            den: 2 * scale,
        }
    } else {
        Fraction {
            num: values[middle],
            den: scale,
        }
    };
    Some((mean, median))
}

/// A summary row's cells: its label in `Step`, `cells` from `Lines` on.
fn labelled(label: &str, cells: impl IntoIterator<Item = (usize, String)>) -> Vec<String> {
    let mut row = vec![String::new(); COLUMNS.len()];
    label.clone_into(&mut row[0]);
    for (index, cell) in cells {
        row[index] = cell;
    }
    row
}

/// The project's last path part and the number: `widgets#12`, `widgets!3`.
#[must_use]
pub fn short_reference(reference: &str) -> String {
    reference.rfind(['#', '!']).map_or_else(
        || reference.to_owned(),
        |at| {
            let project = &reference[..at];
            let last = project.rsplit('/').next().unwrap_or(project);
            format!("{last}{}", &reference[at..])
        },
    )
}

/// Which steps the table shows: with `since`, each step its sessions charged
/// or the limited run counted; with `all`, every step but one that is `todo`
/// or `dropped` and that no session charged; else each step the session
/// charged or started. In the state's order.
fn shown<'a>(inputs: &'a Inputs, charged: &BTreeSet<&str>) -> Vec<&'a StepInput> {
    inputs
        .steps
        .iter()
        .filter(|step| {
            let name = step.name.as_str();
            if inputs.since.is_some() {
                charged.contains(name) || inputs.counted.iter().any(|counted| counted == name)
            } else if inputs.all {
                charged.contains(name)
                    || !matches!(step.state, StepState::Todo | StepState::Dropped)
            } else {
                charged.contains(name) || inputs.started.iter().any(|started| started == name)
            }
        })
        .collect()
}

/// What each session's costs lack (#9526).
fn lacking_clauses(inputs: &Inputs) -> Vec<String> {
    let mut clauses = Vec::new();
    for session in &inputs.sessions {
        if !session.missing.is_empty() {
            clauses.push(format!(
                "session {} lacks {}",
                session.key,
                session.missing.join(", ")
            ));
        }
        for row in session.rows.iter().filter(|row| !row.cost.is_known()) {
            clauses.push(format!(
                "session {} lacks some of the cost of {}",
                session.key, row.description
            ));
        }
    }
    clauses
}

/// The sessions with what two of them recorded in the newer alone, at what is
/// known of it (#9526).
fn counted_once(sessions: &[Charged]) -> Vec<Charged> {
    let rows = || {
        sessions
            .iter()
            .flat_map(|session| session.rows.iter().map(move |row| (session, row)))
    };
    let seen: Vec<Seen<'_>> = rows()
        .map(|(session, row)| Seen {
            session: session.key.clone(),
            key: &row.key,
            agent: row.column("agent"),
            item: &row.item,
            role: if is_loop(row) { LOOP_ROLE } else { &row.role },
            first: &row.first,
            last: &row.last,
            first_id: row.column("first_id").to_owned(),
            last_id: row.column("last_id").to_owned(),
            cost: row.cost,
        })
        .collect();
    let counted = count_once(&seen, 0);
    let mut costs = counted.rows.into_iter().enumerate();
    sessions
        .iter()
        .map(|session| {
            let mut rows = Vec::new();
            for (row, (index, cost)) in session.rows.iter().zip(costs.by_ref()) {
                rows.extend(cost.map(|cost| CostRow {
                    cost,
                    ..row.clone()
                }));
                // What two steps are charged is shared by them.
                let apart = counted.apart.iter().filter(|(at, _)| *at == index);
                rows.extend(apart.map(|(_, cost)| CostRow {
                    item: "-".to_owned(),
                    role: "other".to_owned(),
                    cost: *cost,
                    ..row.clone()
                }));
            }
            Charged {
                rows,
                ..session.clone()
            }
        })
        .collect()
}

/// Render the table: its first line, then the table in a code fence.
#[must_use]
pub fn render(inputs: &Inputs) -> Vec<String> {
    let inputs = &Inputs {
        sessions: counted_once(&inputs.sessions),
        ..inputs.clone()
    };
    let names: BTreeSet<&str> = inputs.steps.iter().map(|step| step.name.as_str()).collect();
    let step_rows =
        |row: &&CostRow| !is_loop(row) && !is_session(row) && names.contains(row.item.as_str());
    let charged: BTreeSet<&str> = inputs
        .sessions
        .iter()
        .flat_map(|session| session.rows.iter().filter(step_rows))
        .map(|row| row.item.as_str())
        .collect();
    let steps = shown(inputs, &charged);
    let mut clauses = Vec::new();
    if inputs.own_unpriced {
        clauses.push(format!(
            "session {} unpriced (the dollars of the steps it started -)",
            inputs.own
        ));
    }
    let mut table = vec![COLUMNS.map(str::to_owned).to_vec()];
    let mut figures_by_step = Vec::new();
    let mut no_cost = Vec::new();
    for &step in &steps {
        let mut figures = Figures::default();
        for session in &inputs.sessions {
            for row in session.rows.iter().filter(step_rows) {
                if row.item == step.name {
                    figures.add(row, session.is_short());
                }
            }
        }
        let unpriced = inputs.own_unpriced && inputs.started.contains(&step.name);
        // A session that charged it nothing may still lack some of its cost.
        if lacks_some(inputs) {
            figures.lack();
        }
        let state = if unpriced || figures.rows == 0 {
            Dollars::Unknown
        } else {
            figures.state()
        };
        if figures.rows == 0 && !unpriced {
            no_cost.push(format!(
                "no cost recorded for step {} (its dollars -)",
                step.name
            ));
        }
        table.push(step_cells(step, &figures, state));
        figures_by_step.push((step, figures, state));
    }
    for session in &inputs.sessions {
        let Some(time) = &session.floor else { continue };
        let floored: Vec<&str> = steps
            .iter()
            .filter(|step| {
                session
                    .rows
                    .iter()
                    .filter(step_rows)
                    .any(|row| row.item == step.name)
            })
            .map(|step| step.name.as_str())
            .collect();
        if !floored.is_empty() {
            clauses.push(format!(
                "session {} to its last checkpoint ({time}): the dollars of steps {} at least those shown (≥)",
                session.key,
                floored.join(", ")
            ));
        }
    }
    clauses.extend(lacking_clauses(inputs));
    work_rows(inputs, &mut table);
    let (loop_spend, loop_clauses) = loop_spend(inputs);
    clauses.extend(loop_clauses);
    clauses.extend(no_cost);
    let shared = shared_rows(inputs, &names, steps.len(), loop_spend, &mut table);
    summary_rows(&figures_by_step, shared, &mut table);
    let which = match (&inputs.since, inputs.all) {
        (Some(since), _) => format!(
            "the limited run's sessions from {since}, {}",
            inputs.keys.join(", ")
        ),
        (None, true) => format!("every session of the epic, {}", inputs.keys.join(", ")),
        (None, false) => format!("session {}", inputs.own),
    };
    let mut lines = vec![format!(
        "Each step's cost, over {which}{} (dollars at list prices read {}; k: thousands of tokens):",
        clauses.iter().fold(String::new(), |mut text, clause| {
            text.push_str("; ");
            text.push_str(clause);
            text
        }),
        inputs.prices_read.as_deref().unwrap_or("-")
    )];
    lines.push("```".to_owned());
    lines.extend(align(&table));
    lines.push("```".to_owned());
    lines
}

fn step_cells(step: &StepInput, figures: &Figures, state: Dollars) -> Vec<String> {
    let dash = || "-".to_owned();
    let mut cells = vec![
        step.name.clone(),
        step.issue.as_deref().map_or_else(dash, short_reference),
        if step.prs.is_empty() {
            dash()
        } else {
            step.prs
                .iter()
                .map(|pr| short_reference(pr))
                .collect::<Vec<_>>()
                .join(",")
        },
        step.kind.clone(),
        step.lines.map_or_else(dash, |lines| lines.to_string()),
    ];
    for amount in figures.dollars {
        cells.push(if state == Dollars::Unknown {
            dash()
        } else {
            amount.show(dollars)
        });
    }
    cells.extend(
        step.counts
            .map(|count| count.map_or_else(dash, |count| count.to_string())),
    );
    let owned = figures.owners > 0;
    cells.push(if owned {
        thousands(figures.peak).to_string()
    } else {
        dash()
    });
    cells.push(if owned && !figures.unbanded {
        figures.over_150k.to_string()
    } else {
        dash()
    });
    cells.push(if owned {
        figures.over_200k.to_string()
    } else {
        dash()
    });
    cells.push(if figures.rows == 0 {
        dash()
    } else {
        figures.fix_rounds.len().to_string()
    });
    for cli in [figures.codex, figures.cursor] {
        cells.push(cli.map_or_else(dash, |tokens| {
            tokens.map(|count| thousands(count).to_string()).join("/")
        }));
    }
    cells
}

/// Whether a session lacks what may be any step's or work's.
fn lacks_some(inputs: &Inputs) -> bool {
    inputs.sessions.iter().any(|one| !one.missing.is_empty())
}

/// A row for each work outside steps a session charged (#9184), its item
/// `@<qref>` and kind `work`, after the steps: no step's, and in no mean,
/// median or shared row.
fn work_rows(inputs: &Inputs, table: &mut Vec<Vec<String>>) {
    let items: BTreeSet<&str> = inputs
        .sessions
        .iter()
        .flat_map(|session| &session.rows)
        .filter(|row| !is_loop(row) && super::work::is_key(&row.item))
        .map(|row| row.item.as_str())
        .collect();
    for item in items {
        let mut figures = Figures::default();
        for session in &inputs.sessions {
            for row in session.rows.iter().filter(|row| !is_loop(row)) {
                if row.item == item {
                    figures.add(row, session.is_short());
                }
            }
        }
        if lacks_some(inputs) || inputs.own_unpriced {
            figures.lack();
        }
        let state = figures.state();
        let work = StepInput {
            name: item.to_owned(),
            state: StepState::Doing,
            issue: None,
            prs: Vec::new(),
            kind: "work".to_owned(),
            lines: None,
            counts: [None; 5],
        };
        table.push(step_cells(&work, &figures, state));
    }
}

/// The loop driver's spend: the sum of the loop rows that price their own
/// interval, plus, for each transcript that loop rows price whole, its
/// newest row counted once, since it holds every earlier row of that
/// transcript. Rows of different transcripts all count: a resumed loop in
/// a new conversation prices only its own transcript. A clause for each
/// transcript with two or more such rows.
fn loop_spend(inputs: &Inputs) -> (Amount, Vec<String>) {
    let mut sum = Amount::ZERO;
    let mut transcripts: Vec<Vec<(&str, &CostRow)>> = Vec::new();
    for session in &inputs.sessions {
        for row in session.rows.iter().filter(|row| is_loop(row)) {
            if !session.whole_loop {
                sum = sum.plus(row.cost);
                continue;
            }
            let found = transcripts
                .iter_mut()
                .find(|rows| rows.iter().all(|(_, other)| same_transcript(row, other)));
            match found {
                Some(rows) => rows.push((&session.key, row)),
                None => transcripts.push(vec![(&session.key, row)]),
            }
        }
    }
    let mut clauses = Vec::new();
    for rows in &transcripts {
        // The newest by its last request; on a tie, the later session.
        let Some((key, row)) = rows
            .iter()
            .max_by_key(|(_, row)| super::parse_utc(&row.last))
        else {
            continue;
        };
        sum = sum.plus(row.cost);
        if rows.len() > 1 {
            let keys: Vec<&str> = rows.iter().map(|(key, _)| *key).collect();
            clauses.push(format!(
                "the loop driver of the version-58 sessions {} from its newest row (session {key}'s)",
                keys.join(", ")
            ));
        }
    }
    (sum, clauses)
}

/// Whether two whole-transcript loop rows price one transcript: the same
/// first request time, and the same first request id when both have one.
fn same_transcript(one: &CostRow, other: &CostRow) -> bool {
    let first = super::parse_utc(&one.first);
    let ids = [one.column("first_id"), other.column("first_id")];
    first.is_some()
        && first == super::parse_utc(&other.first)
        && (ids.contains(&"-") || ids[0] == ids[1])
}

/// The shared rows, the loop driver's spend given; gives `shared, a step`
/// as a fraction of a dollar, if any.
fn shared_rows(
    inputs: &Inputs,
    names: &BTreeSet<&str>,
    steps: usize,
    loop_spend: Amount,
    table: &mut Vec<Vec<String>>,
) -> Option<Share> {
    let mut sums = [Amount::ZERO, loop_spend, Amount::ZERO];
    for row in inputs.sessions.iter().flat_map(|session| &session.rows) {
        let slot = if is_loop(row) {
            continue;
        } else if is_session(row) {
            0
        } else if super::work::is_key(&row.item) {
            continue;
        } else if row.item == "-" || !names.contains(row.item.as_str()) {
            2
        } else {
            continue;
        };
        sums[slot] = sums[slot].plus(row.cost);
    }
    if inputs.own_unpriced || inputs.sessions.iter().any(Charged::is_short) {
        sums = sums.map(Amount::lacking);
    }
    let total: Amount = sums.into_iter().sum();
    for (label, amount) in [
        ("shared: the session agents", sums[0]),
        ("shared: the loop driver", sums[1]),
        ("shared: charged to no step", sums[2]),
        ("shared, in all", total),
    ] {
        table.push(labelled(label, [(DOLLARS, amount.show(dollars))]));
    }
    let per_step = (steps > 0).then(|| Share {
        part: Fraction {
            num: total.floor().unwrap_or(0),
            den: steps as u128 * DOLLAR,
        },
        whole: total,
    });
    table.push(labelled(
        "shared, a step",
        [(
            DOLLARS,
            per_step.map_or_else(|| "-".to_owned(), |share| share.show(share.part)),
        )],
    ));
    per_step
}

/// A step's figure in one summary column, as a whole number over the
/// column's scale; `None` when it has none.
fn figure(step: &StepInput, figures: &Figures, state: Dollars, column: usize) -> Option<u128> {
    let owned = figures.owners > 0;
    if (DOLLARS..=10).contains(&column) {
        return match (state, figures.dollars[column - DOLLARS]) {
            (Dollars::Known, Amount::Known(sum)) => Some(sum),
            _ => None,
        };
    }
    let value = match column {
        LINES => step.lines?,
        11..=15 => u64::from(step.counts[column - 11]?),
        16 => owned.then_some(figures.peak)?,
        17 => (owned && !figures.unbanded).then_some(figures.over_150k)?,
        18 => owned.then_some(figures.over_200k)?,
        _ => (figures.rows > 0).then_some(figures.fix_rounds.len() as u64)?,
    };
    Some(u128::from(value))
}

/// The `mean`, `median` and `per 1,000 lines` rows, each `shared in` row after its own.
fn summary_rows(
    steps: &[(&StepInput, Figures, Dollars)],
    shared: Option<Share>,
    table: &mut Vec<Vec<String>>,
) {
    let mut means = Vec::new();
    let mut medians = Vec::new();
    let mut dollars_mean = None;
    for column in LINES..=FIXER {
        let (scale, decimals) = match column {
            5..=10 => (DOLLAR, 2),
            16 => (1000, 1),
            _ => (1, 1),
        };
        let mut values: Vec<u128> = steps
            .iter()
            .filter_map(|(step, figures, state)| figure(step, figures, *state, column))
            .collect();
        let found = mean_median(&mut values, scale);
        if column == DOLLARS {
            dollars_mean = found;
        }
        let show = |pick: fn((Fraction, Fraction)) -> Fraction| {
            found.map_or_else(|| "-".to_owned(), |pair| pick(pair).show(decimals))
        };
        means.push((column, show(|pair| pair.0)));
        medians.push((column, show(|pair| pair.1)));
    }
    let shared_in = |pick: fn((Fraction, Fraction)) -> Fraction| match (dollars_mean, shared) {
        (Some(pair), Some(share)) => share.show(pick(pair).plus(share.part)),
        _ => "-".to_owned(),
    };
    table.push(labelled("mean", means));
    table.push(labelled(
        "mean, the shared in",
        [(DOLLARS, shared_in(|pair| pair.0))],
    ));
    table.push(labelled("median", medians));
    table.push(labelled(
        "median, the shared in",
        [(DOLLARS, shared_in(|pair| pair.1))],
    ));
    let mut spent: u128 = 0;
    let mut lines: u128 = 0;
    let mut counted: u128 = 0;
    for (step, figures, state) in steps {
        if let (Some(changed), Dollars::Known, Amount::Known(cost)) =
            (step.lines, state, figures.dollars[0])
        {
            spent += cost;
            lines += u128::from(changed);
            counted += 1;
        }
    }
    let per_lines = (lines > 0).then(|| Fraction {
        num: 1000 * spent,
        den: lines * DOLLAR,
    });
    let with_shared = per_lines.zip(shared).map(|(per, share)| {
        share.show(per.plus(Fraction {
            num: 1000 * counted * share.part.num,
            den: lines * share.part.den,
        }))
    });
    for (label, value) in [
        ("per 1,000 lines", per_lines.map(|value| value.show(2))),
        ("per 1,000 lines, the shared in", with_shared),
    ] {
        table.push(labelled(
            label,
            [(DOLLARS, value.unwrap_or_else(|| "-".to_owned()))],
        ));
    }
}

/// Align a table: each cell padded to its column's widest cell plus two
/// spaces, the last column unpadded, trailing spaces removed.
fn align(table: &[Vec<String>]) -> Vec<String> {
    let mut widths = vec![0; COLUMNS.len()];
    for row in table {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    table
        .iter()
        .map(|row| {
            let mut line = String::new();
            for (index, cell) in row.iter().enumerate() {
                line.push_str(cell);
                if index + 1 < row.len() {
                    let pad = widths[index] + 2 - cell.chars().count();
                    line.push_str(&" ".repeat(pad));
                }
            }
            line.trim_end().to_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests;
