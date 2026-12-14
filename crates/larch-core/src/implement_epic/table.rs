//! The run's tables (section 4.2): `state.tsv`, `waiting.tsv`, `found.tsv`,
//! `moved.tsv`, and the plain step lists.
//!
//! Every table is tab-separated with a header line and `-` for an empty
//! field. A change is validated before it is kept: [`StateTable::validate`]
//! refuses a blocker that is no step and any cycle, so a caller that edits a
//! copy and validates it never leaves a broken table behind.

use super::is_token;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The state table's columns, in order.
pub const STATE_COLUMNS: [&str; 15] = [
    "step",
    "kind",
    "issue",
    "blocked_by",
    "merge_after",
    "state",
    "mr",
    "head",
    "review",
    "rounds",
    "blocking",
    "other",
    "capped",
    "red_after",
    "note",
];

/// The waiting list's columns.
pub const WAITING_COLUMNS: [&str; 5] = ["kind", "ref", "holds", "since", "why"];
/// The found list's columns.
pub const FOUND_COLUMNS: [&str; 3] = ["issue", "step", "bug_of"];
/// The moved list's columns.
pub const MOVED_COLUMNS: [&str; 2] = ["issue", "to"];

/// One declared column of a table read by name (protocol 2): its name, its
/// older names, and the value a table that lacks it reads as.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Column {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub default: Option<&'static str>,
}

/// Declare `names` as columns with no alias and no default.
const fn declare<const N: usize>(names: [&'static str; N]) -> [Column; N] {
    let mut columns = [Column {
        name: "",
        aliases: &[],
        default: None,
    }; N];
    let mut index = 0;
    while index < N {
        columns[index].name = names[index];
        index += 1;
    }
    columns
}

/// The state table's declaration under protocol 2. A later change adds
/// columns, aliases and defaults here, not to the reader; protocol 1 keeps
/// [`STATE_COLUMNS`] as its fixed header.
pub const STATE_TABLE: [Column; 15] = declare(STATE_COLUMNS);
/// The waiting list's declaration under protocol 2.
pub const WAITING_TABLE: [Column; 5] = declare(WAITING_COLUMNS);
/// The found list's declaration under protocol 2.
pub const FOUND_TABLE: [Column; 3] = declare(FOUND_COLUMNS);
/// The moved list's declaration under protocol 2.
pub const MOVED_TABLE: [Column; 2] = declare(MOVED_COLUMNS);

macro_rules! word_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub enum $name { $($variant),+ }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }

            #[must_use]
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

word_enum!(
    /// A step's kind (section 5.2).
    StepKind {
        Issue => "issue",
        Skill => "skill",
        Person => "person",
        Chore => "chore",
        Reformat => "reformat",
    }
);

word_enum!(
    /// A step's state.
    StepState {
        Todo => "todo",
        Doing => "doing",
        Review => "review",
        Agreed => "agreed",
        Merged => "merged",
        Done => "done",
        Dropped => "dropped",
    }
);

impl StepState {
    /// Merged or done: what a blocker must be before its dependents start.
    #[must_use]
    pub const fn is_landed(self) -> bool {
        matches!(self, Self::Merged | Self::Done)
    }

    /// Done or dropped: the step needs nothing more.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Dropped)
    }
}

word_enum!(
    /// A step's review column.
    Review {
        None => "-",
        Agreed => "agreed",
        Disputed => "disputed",
    }
);

word_enum!(
    /// A waiting row's kind.
    WaitingKind {
        Approval => "approval",
        Decision => "decision",
        Person => "person",
        Question => "question",
    }
);

/// One row of the state table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    pub name: String,
    pub kind: StepKind,
    pub issue: Option<String>,
    pub blocked_by: Vec<String>,
    pub merge_after: Vec<String>,
    pub state: StepState,
    pub mr: Vec<String>,
    pub head: Vec<String>,
    pub review: Review,
    pub rounds: u32,
    pub blocking: u32,
    pub other: u32,
    pub capped: u32,
    pub red_after: u32,
    pub note: String,
}

impl Step {
    /// A new todo row with zero counters.
    #[must_use]
    pub fn new(name: &str, kind: StepKind, issue: Option<&str>) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            issue: issue.map(str::to_owned),
            blocked_by: Vec::new(),
            merge_after: Vec::new(),
            state: StepState::Todo,
            mr: Vec::new(),
            head: Vec::new(),
            review: Review::None,
            rounds: 0,
            blocking: 0,
            other: 0,
            capped: 0,
            red_after: 0,
            note: String::new(),
        }
    }

    /// The note's leading `skill: <name> [<args>]`, if any.
    #[must_use]
    pub fn skill_note(&self) -> Option<&str> {
        self.note.strip_prefix("skill:").map(str::trim)
    }

    /// Whether the note asks to keep commits (`never rebased` or `commits kept`).
    #[must_use]
    pub fn keeps_commits(&self) -> bool {
        let note = self.note.to_ascii_lowercase();
        note.contains("never rebased") || note.contains("commits kept")
    }

    fn cells(&self) -> [String; 15] {
        [
            self.name.clone(),
            self.kind.as_str().to_owned(),
            cell(self.issue.as_deref().unwrap_or("")),
            list_cell(&self.blocked_by),
            list_cell(&self.merge_after),
            self.state.as_str().to_owned(),
            list_cell(&self.mr),
            list_cell(&self.head),
            self.review.as_str().to_owned(),
            self.rounds.to_string(),
            self.blocking.to_string(),
            self.other.to_string(),
            self.capped.to_string(),
            self.red_after.to_string(),
            cell(&self.note),
        ]
    }

    fn from_cells(cells: &[&str]) -> Result<Self, String> {
        let [
            name,
            kind,
            issue,
            blocked_by,
            merge_after,
            state,
            mr,
            head,
            review,
            rounds,
            blocking,
            other,
            capped,
            red_after,
            note,
        ] = cells
        else {
            return Err(format!("a state row has {} fields, not 15", cells.len()));
        };
        let enum_cell = |text: &str, column: &str| format!("unknown {column} `{text}`");
        Ok(Self {
            name: (*name).to_owned(),
            kind: StepKind::parse(kind).ok_or_else(|| enum_cell(kind, "kind"))?,
            issue: optional(issue),
            blocked_by: list(blocked_by),
            merge_after: list(merge_after),
            state: StepState::parse(state).ok_or_else(|| enum_cell(state, "state"))?,
            mr: list(mr),
            head: list(head),
            review: Review::parse(review).ok_or_else(|| enum_cell(review, "review"))?,
            rounds: count(rounds, "rounds")?,
            blocking: count(blocking, "blocking")?,
            other: count(other, "other")?,
            capped: count(capped, "capped")?,
            red_after: count(red_after, "red_after")?,
            note: optional(note).unwrap_or_default(),
        })
    }
}

fn cell(text: &str) -> String {
    if text.is_empty() {
        "-".to_owned()
    } else {
        text.to_owned()
    }
}

fn list_cell(items: &[String]) -> String {
    cell(&items.join(","))
}

fn optional(text: &str) -> Option<String> {
    (text != "-" && !text.is_empty()).then(|| text.to_owned())
}

/// Split a comma list cell; `-` is the empty list.
#[must_use]
pub fn list(text: &str) -> Vec<String> {
    if text == "-" || text.trim().is_empty() {
        return Vec::new();
    }
    text.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn count(text: &str, column: &str) -> Result<u32, String> {
    text.parse::<u32>()
        .map_err(|_| format!("{column} `{text}` is not a count"))
}

/// Whether `text` is an issue reference: `<project path>#<n>`.
#[must_use]
pub fn is_issue_ref(text: &str) -> bool {
    reference_parts(text, '#').is_some()
}

/// Whether `text` is a change-request reference: `<project path>#<n>` on
/// GitHub or `<project path>!<n>` on GitLab.
#[must_use]
pub fn is_change_ref(text: &str) -> bool {
    reference_parts(text, '#').is_some() || reference_parts(text, '!').is_some()
}

/// Split `<project>#<n>` (or with `!`) into its project path and number.
#[must_use]
pub fn reference_parts(text: &str, separator: char) -> Option<(&str, u64)> {
    let (project, number) = text.rsplit_once(separator)?;
    let number = number.parse::<u64>().ok().filter(|number| *number > 0)?;
    let segments: Vec<&str> = project.split('/').collect();
    let valid = segments.len() >= 2 && segments.iter().all(|segment| is_token(segment));
    valid.then_some((project, number))
}

/// The project path of an issue or change reference.
#[must_use]
pub fn project_of(reference: &str) -> Option<&str> {
    reference_parts(reference, '#')
        .or_else(|| reference_parts(reference, '!'))
        .map(|(project, _)| project)
}

fn check_text(column: &str, text: &str) -> Result<(), String> {
    if text.contains(['\t', '\n', '\r']) {
        return Err(format!("{column} holds a tab or a line break"));
    }
    Ok(())
}

/// The state table: every step in table order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StateTable {
    pub steps: Vec<Step>,
}

impl StateTable {
    /// Parse `state.tsv`.
    ///
    /// # Errors
    /// Refuses a wrong header, a malformed row, or an invalid table.
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::parse_for(text, 1)
    }

    /// Parse `state.tsv` as a reader of `protocol` reads it: protocol 2 by
    /// column name, protocol 1 by today's fixed header.
    ///
    /// # Errors
    /// Refuses a wrong header, a malformed row, or an invalid table.
    pub fn parse_for(text: &str, protocol: u8) -> Result<Self, String> {
        let rows = rows_for(text, &STATE_COLUMNS, &STATE_TABLE, protocol)?;
        let steps = rows
            .iter()
            .map(|cells| {
                let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
                Step::from_cells(&cells)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let table = Self { steps };
        table.validate()?;
        Ok(table)
    }

    /// Render `state.tsv`.
    #[must_use]
    pub fn render(&self) -> String {
        render_rows(
            &STATE_COLUMNS,
            self.steps.iter().map(|step| step.cells().to_vec()),
        )
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Step> {
        self.steps.iter().find(|step| step.name == name)
    }

    /// # Errors
    /// Names a missing step.
    pub fn get_mut(&mut self, name: &str) -> Result<&mut Step, String> {
        self.steps
            .iter_mut()
            .find(|step| step.name == name)
            .ok_or_else(|| format!("no step `{name}`"))
    }

    /// Every step that works `issue`, in table order.
    #[must_use]
    pub fn sharing(&self, issue: &str) -> Vec<&Step> {
        self.steps
            .iter()
            .filter(|step| step.issue.as_deref() == Some(issue))
            .collect()
    }

    /// Check names, references, blockers, and cycles.
    ///
    /// # Errors
    /// Names the first fault.
    pub fn validate(&self) -> Result<(), String> {
        let mut names = BTreeSet::new();
        for step in &self.steps {
            if !is_token(&step.name) {
                return Err(format!("step name `{}` is not a token", step.name));
            }
            if !names.insert(step.name.as_str()) {
                return Err(format!("step `{}` is listed twice", step.name));
            }
            validate_row(step)?;
        }
        for step in &self.steps {
            for blocker in step.blocked_by.iter().chain(&step.merge_after) {
                if blocker == &step.name {
                    return Err(format!("step `{}` blocks itself", step.name));
                }
                if !names.contains(blocker.as_str()) {
                    return Err(format!(
                        "step `{}` names `{blocker}`, which is no step",
                        step.name
                    ));
                }
            }
        }
        self.find_cycle().map_or(Ok(()), |cycle| {
            Err(format!("cycle: {}", cycle.join(" -> ")))
        })
    }

    /// Return one cycle over `blocked_by` and `merge_after`, if any.
    fn find_cycle(&self) -> Option<Vec<String>> {
        let edges: BTreeMap<&str, Vec<&str>> = self
            .steps
            .iter()
            .map(|step| {
                let targets = step
                    .blocked_by
                    .iter()
                    .chain(&step.merge_after)
                    .map(String::as_str)
                    .collect();
                (step.name.as_str(), targets)
            })
            .collect();
        let mut done = BTreeSet::new();
        for step in &self.steps {
            let mut path = Vec::new();
            if let Some(cycle) = visit(step.name.as_str(), &edges, &mut path, &mut done) {
                return Some(cycle);
            }
        }
        None
    }
}

fn visit<'a>(
    node: &'a str,
    edges: &BTreeMap<&'a str, Vec<&'a str>>,
    path: &mut Vec<&'a str>,
    done: &mut BTreeSet<&'a str>,
) -> Option<Vec<String>> {
    if let Some(position) = path.iter().position(|seen| *seen == node) {
        let mut cycle: Vec<String> = path[position..].iter().map(|s| (*s).to_owned()).collect();
        cycle.push(node.to_owned());
        return Some(cycle);
    }
    if done.contains(node) {
        return None;
    }
    path.push(node);
    for next in edges.get(node).into_iter().flatten() {
        if let Some(cycle) = visit(next, edges, path, done) {
            return Some(cycle);
        }
    }
    path.pop();
    done.insert(node);
    None
}

fn validate_row(step: &Step) -> Result<(), String> {
    if let Some(issue) = &step.issue
        && !is_issue_ref(issue)
    {
        return Err(format!(
            "step `{}`: `{issue}` is no issue reference",
            step.name
        ));
    }
    if let Some(pr) = step.mr.iter().find(|pr| !is_change_ref(pr)) {
        return Err(format!("step `{}`: `{pr}` is no PR reference", step.name));
    }
    if !step.head.is_empty() && step.head.len() != step.mr.len() {
        return Err(format!("step `{}`: one head per PR", step.name));
    }
    if let Some(head) = step.head.iter().find(|head| !is_sha(head)) {
        return Err(format!("step `{}`: `{head}` is no commit SHA", step.name));
    }
    if step.note.contains('|') {
        return Err(format!("step `{}`: the note holds a `|`", step.name));
    }
    check_text("note", &step.note)
}

/// Whether `text` is a hexadecimal commit SHA of 7 to 64 characters.
#[must_use]
pub fn is_sha(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// One waiting row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaitingRow {
    pub kind: WaitingKind,
    pub reference: String,
    pub holds: Vec<String>,
    pub since: String,
    pub why: String,
}

/// One found row: an issue the run filed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FoundRow {
    pub issue: String,
    pub step: String,
    pub bug_of: Option<String>,
}

/// One moved row: an issue moved out of the run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MovedRow {
    pub issue: String,
    pub to: Option<String>,
}

/// Parse `waiting.tsv`.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_waiting(text: &str) -> Result<Vec<WaitingRow>, String> {
    parse_waiting_for(text, 1)
}

/// Parse `waiting.tsv` as a reader of `protocol` reads it.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_waiting_for(text: &str, protocol: u8) -> Result<Vec<WaitingRow>, String> {
    rows_for(text, &WAITING_COLUMNS, &WAITING_TABLE, protocol)?
        .into_iter()
        .map(|cells| {
            let kind = WaitingKind::parse(&cells[0])
                .ok_or_else(|| format!("unknown waiting kind `{}`", cells[0]))?;
            Ok(WaitingRow {
                kind,
                reference: cells[1].clone(),
                holds: list(&cells[2]),
                since: cells[3].clone(),
                why: optional(&cells[4]).unwrap_or_default(),
            })
        })
        .collect()
}

/// Render `waiting.tsv`.
#[must_use]
pub fn render_waiting(rows: &[WaitingRow]) -> String {
    render_rows(
        &WAITING_COLUMNS,
        rows.iter().map(|row| {
            vec![
                row.kind.as_str().to_owned(),
                row.reference.clone(),
                list_cell(&row.holds),
                cell(&row.since),
                cell(&one_line(&row.why)),
            ]
        }),
    )
}

/// Parse `found.tsv`.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_found(text: &str) -> Result<Vec<FoundRow>, String> {
    parse_found_for(text, 1)
}

/// Parse `found.tsv` as a reader of `protocol` reads it.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_found_for(text: &str, protocol: u8) -> Result<Vec<FoundRow>, String> {
    Ok(rows_for(text, &FOUND_COLUMNS, &FOUND_TABLE, protocol)?
        .into_iter()
        .map(|cells| FoundRow {
            issue: cells[0].clone(),
            step: cells[1].clone(),
            bug_of: optional(&cells[2]),
        })
        .collect())
}

/// Render `found.tsv`.
#[must_use]
pub fn render_found(rows: &[FoundRow]) -> String {
    render_rows(
        &FOUND_COLUMNS,
        rows.iter().map(|row| {
            vec![
                row.issue.clone(),
                row.step.clone(),
                cell(row.bug_of.as_deref().unwrap_or("")),
            ]
        }),
    )
}

/// Parse `moved.tsv`.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_moved(text: &str) -> Result<Vec<MovedRow>, String> {
    parse_moved_for(text, 1)
}

/// Parse `moved.tsv` as a reader of `protocol` reads it.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_moved_for(text: &str, protocol: u8) -> Result<Vec<MovedRow>, String> {
    Ok(rows_for(text, &MOVED_COLUMNS, &MOVED_TABLE, protocol)?
        .into_iter()
        .map(|cells| MovedRow {
            issue: cells[0].clone(),
            to: optional(&cells[1]),
        })
        .collect())
}

/// Render `moved.tsv`.
#[must_use]
pub fn render_moved(rows: &[MovedRow]) -> String {
    render_rows(
        &MOVED_COLUMNS,
        rows.iter()
            .map(|row| vec![row.issue.clone(), cell(row.to.as_deref().unwrap_or(""))]),
    )
}

/// Parse a plain step list: one token per line, blanks ignored.
#[must_use]
pub fn parse_list(text: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !items.iter().any(|item| item == line) {
            items.push(line.to_owned());
        }
    }
    items
}

/// Render a plain step list.
#[must_use]
pub fn render_list(items: &[String]) -> String {
    items.iter().fold(String::new(), |mut text, item| {
        text.push_str(item);
        text.push('\n');
        text
    })
}

/// Collapse tabs and line breaks into single spaces.
#[must_use]
pub fn one_line(text: &str) -> String {
    text.split(['\t', '\n', '\r'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_rows(text: &str, columns: &[&str]) -> Result<Vec<Vec<String>>, String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let Some(header) = lines.next() else {
        return Ok(Vec::new());
    };
    if header.split('\t').collect::<Vec<_>>() != columns {
        return Err(format!("the header is not `{}`", columns.join(" ")));
    }
    lines
        .map(|line| {
            let cells: Vec<String> = line.split('\t').map(str::to_owned).collect();
            if cells.len() == columns.len() {
                Ok(cells)
            } else {
                Err(format!(
                    "a row has {} fields, not {}: `{line}`",
                    cells.len(),
                    columns.len()
                ))
            }
        })
        .collect()
}

/// The rows of a table as a reader of `protocol` reads it, cells in
/// declared order: protocol 2 by column name, protocol 1 by `fixed`.
fn rows_for(
    text: &str,
    fixed: &[&str],
    declared: &[Column],
    protocol: u8,
) -> Result<Vec<Vec<String>>, String> {
    if protocol == 2 {
        parse_rows_by_name(text, declared)
    } else {
        parse_rows(text, fixed)
    }
}

/// Read a table by column name: the header's names (aliases included) map to
/// `declared` in any order; a declared column the header lacks reads as its
/// default. The cells come back in declared order.
///
/// # Errors
/// Refuses a column named twice, an unknown column, a missing column with no
/// default, or a row with another number of cells than the header.
pub fn parse_rows_by_name(text: &str, declared: &[Column]) -> Result<Vec<Vec<String>>, String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let Some(header) = lines.next() else {
        return Ok(Vec::new());
    };
    let names: Vec<&str> = header.split('\t').collect();
    let mut position: Vec<Option<usize>> = vec![None; declared.len()];
    for (at, name) in names.iter().enumerate() {
        let index = declared
            .iter()
            .position(|column| column.name == *name || column.aliases.contains(name))
            .ok_or_else(|| format!("the header names an unknown column `{name}`"))?;
        if position[index].replace(at).is_some() {
            return Err(format!(
                "the header names column `{}` twice",
                declared[index].name
            ));
        }
    }
    for (column, at) in declared.iter().zip(&position) {
        if at.is_none() && column.default.is_none() {
            return Err(format!("the header lacks column `{}`", column.name));
        }
    }
    lines
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            if cells.len() != names.len() {
                return Err(format!(
                    "a row has {} fields, not {}: `{line}`",
                    cells.len(),
                    names.len()
                ));
            }
            Ok(declared
                .iter()
                .zip(&position)
                .map(|(column, at)| {
                    at.map_or_else(
                        || column.default.unwrap_or_default().to_owned(),
                        |at| cells[at].to_owned(),
                    )
                })
                .collect())
        })
        .collect()
}

fn render_rows(columns: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
    let mut text = columns.join("\t");
    text.push('\n');
    for row in rows {
        text.push_str(&row.join("\t"));
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(&str, &str)]) -> StateTable {
        StateTable {
            steps: rows
                .iter()
                .map(|(name, blockers)| {
                    let mut step = Step::new(name, StepKind::Issue, Some("o/r#1"));
                    step.blocked_by = list(blockers);
                    step
                })
                .collect(),
        }
    }

    #[test]
    fn a_table_round_trips_through_tsv() {
        let mut table = table(&[("1", "-"), ("2", "1")]);
        let step = table.get_mut("2").expect("step");
        step.state = StepState::Review;
        step.mr = vec!["o/r#5".to_owned(), "g/p!6".to_owned()];
        step.head = vec!["abcdef1".to_owned(), "1234567".to_owned()];
        step.review = Review::Disputed;
        step.note = "commits kept".to_owned();
        step.rounds = 2;
        let text = table.render();
        assert!(text.starts_with("step\tkind\tissue\t"));
        assert_eq!(StateTable::parse(&text), Ok(table.clone()));
        assert!(table.get("2").expect("step").keeps_commits());
        assert_eq!(table.sharing("o/r#1").len(), 2);
        assert_eq!(StateTable::parse(""), Ok(StateTable::default()));
    }

    #[test]
    fn validation_refuses_unknown_blockers_and_cycles() {
        assert!(
            table(&[("1", "2")])
                .validate()
                .unwrap_err()
                .contains("no step")
        );
        assert!(
            table(&[("1", "1")])
                .validate()
                .unwrap_err()
                .contains("itself")
        );
        let cycle = table(&[("a", "c"), ("b", "a"), ("c", "b")]).validate();
        assert!(cycle.unwrap_err().starts_with("cycle: a -> c -> b -> a"));
        let mut merge_cycle = table(&[("a", "-"), ("b", "a")]);
        merge_cycle.get_mut("a").expect("a").merge_after = vec!["b".to_owned()];
        assert!(merge_cycle.validate().is_err());
        assert!(table(&[("a", "-"), ("a", "-")]).validate().is_err());
        assert!(table(&[("a b", "-")]).validate().is_err());
        table(&[("1", "-"), ("2", "1"), ("3", "1"), ("4", "2,3")])
            .validate()
            .expect("a diamond is valid");
    }

    #[test]
    fn row_faults_are_refused() {
        let mut bad = table(&[("1", "-")]);
        bad.steps[0].issue = Some("nope".to_owned());
        assert!(bad.validate().is_err());
        let mut bad = table(&[("1", "-")]);
        bad.steps[0].mr = vec!["o/r#2".to_owned()];
        bad.steps[0].head = vec!["abcdef1".to_owned(), "abcdef2".to_owned()];
        assert!(bad.validate().is_err());
        bad.steps[0].head = vec!["xyz".to_owned()];
        assert!(bad.validate().is_err());
        let mut bad = table(&[("1", "-")]);
        bad.steps[0].note = "a | b".to_owned();
        assert!(bad.validate().is_err());
        bad.steps[0].note = "a\tb".to_owned();
        assert!(bad.validate().is_err());
        bad.steps[0].mr = vec!["bad".to_owned()];
        bad.steps[0].note = String::new();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn malformed_text_is_refused() {
        assert!(StateTable::parse("x\ty\n").is_err());
        let header = STATE_COLUMNS.join("\t");
        assert!(StateTable::parse(&format!("{header}\n1\tissue\n")).is_err());
        let row = "1\tnope\t-\t-\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-";
        assert!(StateTable::parse(&format!("{header}\n{row}\n")).is_err());
        let row = "1\tissue\t-\t-\t-\ttodo\t-\t-\t-\tx\t0\t0\t0\t0\t-";
        assert!(StateTable::parse(&format!("{header}\n{row}\n")).is_err());
        let row = "1\tissue\t-\t-\t-\tbogus\t-\t-\t-\t0\t0\t0\t0\t0\t-";
        assert!(StateTable::parse(&format!("{header}\n{row}\n")).is_err());
        let row = "1\tissue\t-\t-\t-\ttodo\t-\t-\t?\t0\t0\t0\t0\t0\t-";
        assert!(StateTable::parse(&format!("{header}\n{row}\n")).is_err());
    }

    #[test]
    fn companion_tables_round_trip() {
        let waiting = vec![WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: vec!["2".to_owned()],
            since: "2026-01-01T00:00:00Z".to_owned(),
            why: "which\tway".to_owned(),
        }];
        let parsed = parse_waiting(&render_waiting(&waiting)).expect("waiting");
        assert_eq!(parsed[0].why, "which way");
        assert!(parse_waiting("kind\tref\tholds\tsince\twhy\nbogus\tq\t-\t-\t-\n").is_err());
        let found = vec![FoundRow {
            issue: "o/r#9".to_owned(),
            step: "2".to_owned(),
            bug_of: Some("1".to_owned()),
        }];
        assert_eq!(parse_found(&render_found(&found)), Ok(found));
        let moved = vec![MovedRow {
            issue: "o/r#8".to_owned(),
            to: None,
        }];
        assert_eq!(parse_moved(&render_moved(&moved)), Ok(moved));
        assert_eq!(parse_list("a\n\nb\na\n"), ["a", "b"]);
        assert_eq!(render_list(&["a".to_owned()]), "a\n");
    }

    #[test]
    fn references_parse() {
        assert_eq!(reference_parts("o/r#3", '#'), Some(("o/r", 3)));
        assert_eq!(project_of("g/sub/p!4"), Some("g/sub/p"));
        assert!(!is_issue_ref("r#3"));
        assert!(!is_issue_ref("o/r#0"));
        assert!(is_change_ref("g/p!1"));
        assert!(is_sha("abcdef0"));
        assert!(!is_sha("abc"));
        assert_eq!(StepKind::ALL.len(), 5);
        assert_eq!(StepState::Merged.to_string(), "merged");
        assert!(StepState::Done.is_landed() && StepState::Dropped.is_finished());
        let mut step = Step::new("s", StepKind::Skill, None);
        step.note = "skill: release v2".to_owned();
        assert_eq!(step.skill_note(), Some("release v2"));
    }

    #[test]
    fn protocol_two_reads_tables_by_column_name() {
        let mut table = table(&[("1", "-"), ("2", "1")]);
        table.get_mut("2").expect("step").note = "commits kept".to_owned();
        let text = table.render();
        // A writer under protocol 2 writes the declared names in declared order.
        let declared: Vec<&str> = STATE_TABLE.iter().map(|column| column.name).collect();
        assert_eq!(declared, STATE_COLUMNS);
        assert_eq!(StateTable::parse_for(&text, 2), Ok(table.clone()));

        // Columns in another order read to the same steps.
        let swap = |line: &str| {
            let mut cells: Vec<&str> = line.split('\t').collect();
            cells.reverse();
            cells.join("\t")
        };
        let reversed: String = text.lines().map(|line| swap(line) + "\n").collect();
        assert_eq!(StateTable::parse_for(&reversed, 2), Ok(table.clone()));
        assert!(
            StateTable::parse_for(&reversed, 1).is_err(),
            "protocol 1 keeps the fixed header"
        );

        let header = STATE_COLUMNS.join("\t");
        let row = text.lines().nth(1).expect("row");
        for (bad, why) in [
            (
                format!("{header}\tstep\n{row}\t1\n"),
                "the header names column `step` twice",
            ),
            (
                format!("{header}\tbogus\n{row}\tx\n"),
                "the header names an unknown column `bogus`",
            ),
            (
                format!("{header}\n{}\n", row.rsplit_once('\t').expect("cells").0),
                "a row has 14 fields, not 15",
            ),
            (
                format!("{}\n", header.rsplit_once('\t').expect("names").0),
                "the header lacks column `note`",
            ),
        ] {
            let error = StateTable::parse_for(&bad, 2).expect_err(&bad);
            assert!(error.starts_with(why), "{error}");
        }

        let waiting = "why\tkind\tref\tholds\tsince\nwait\tquestion\tq1\t-\t-\n";
        assert_eq!(
            parse_waiting_for(waiting, 2).expect("waiting")[0].reference,
            "q1"
        );
        assert_eq!(
            parse_found_for("step\tissue\tbug_of\ns1\to/r#2\t-\n", 2).expect("found")[0].issue,
            "o/r#2"
        );
        assert_eq!(
            parse_moved_for("to\tissue\n-\to/r#3\n", 2).expect("moved")[0].issue,
            "o/r#3"
        );
    }

    #[test]
    fn a_declared_alias_is_read_and_a_default_filled() {
        const DECLARED: [Column; 3] = [
            Column {
                name: "issue",
                aliases: &[],
                default: None,
            },
            Column {
                name: "owner",
                aliases: &["author"],
                default: None,
            },
            Column {
                name: "decided_alone",
                aliases: &[],
                default: Some("-"),
            },
        ];
        assert_eq!(
            parse_rows_by_name("author\tissue\nme\to/r#1\n", &DECLARED),
            Ok(vec![vec![
                "o/r#1".to_owned(),
                "me".to_owned(),
                "-".to_owned()
            ]])
        );
        assert_eq!(
            parse_rows_by_name("owner\tauthor\tissue\n", &DECLARED),
            Err("the header names column `owner` twice".to_owned())
        );
        assert_eq!(
            parse_rows_by_name("decided_alone\tissue\n", &DECLARED),
            Err("the header lacks column `owner`".to_owned())
        );
    }
}
