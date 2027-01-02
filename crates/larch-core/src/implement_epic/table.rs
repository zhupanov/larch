//! The run's tables (section 3, State table): `state.tsv`, `waiting.tsv`, `found.tsv`,
//! `moved.tsv`, and the plain step lists.
//!
//! Every table is tab-separated with a header line and `-` for an empty
//! field. A change is validated before it is kept: [`StateTable::validate`]
//! refuses a blocker that is no step and any cycle, so a caller that edits a
//! copy and validates it never leaves a broken table behind.
//!
//! Protocol 1 keeps version 58's fixed headers. Protocol 2 reads each table by
//! column name: `state.tsv` gains `decided_alone`, `found.tsv` becomes
//! `issue found_in against filed adopt`, `waiting.tsv` takes `author` rows,
//! and `blocked_by` and `merge_after` take `<step>:agreed` items.

use super::shared_notes::SharedNotes;
use super::{is_token, protocol};
use crate::review_engine::subject::Digest;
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

/// The state table's columns under protocol 2, in order.
pub const STATE_COLUMNS_V2: [&str; 16] = [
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
    "decided_alone",
];

/// The waiting list's columns.
pub const WAITING_COLUMNS: [&str; 5] = ["kind", "ref", "holds", "since", "why"];
/// The found list's columns under protocol 1.
pub const FOUND_COLUMNS: [&str; 3] = ["issue", "step", "bug_of"];
/// The found list's columns under protocol 2, in order.
pub const FOUND_COLUMNS_V2: [&str; 5] = ["issue", "found_in", "against", "filed", "adopt"];
/// A found row's `adopt` when the forge refused the child for its child limit.
pub const ADOPT_CHILD_LIMIT: &str = "no: child limit";
/// The suffix of a `blocked_by` or `merge_after` item that waits for a step's
/// agreement rather than its merge (protocol 2).
pub const AGREED_SUFFIX: &str = ":agreed";
/// What a skill step's `head` cell holds per PR under protocol 2, in its
/// `mr` order: the PR's state as last read, or `-` for not read yet.
pub const SKILL_PR_STATES: [&str; 4] = ["merged", "open", "closed", "-"];
/// The moved list's columns.
pub const MOVED_COLUMNS: [&str; 2] = ["issue", "to"];
/// The same with what its step repaired, once one of them repaired anything.
pub const MOVED_COLUMNS_V2: [&str; 3] = ["issue", "to", "repairs"];

/// One declared column of a table read by name (protocol 2): its name, its
/// older names, and the value a table that lacks it reads as.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Column {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub default: Option<&'static str>,
}

/// Declare `names` as columns with no alias and no default.
pub(super) const fn declare<const N: usize>(names: [&'static str; N]) -> [Column; N] {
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

/// The state table's declaration under protocol 2.
///
/// A later change adds columns, aliases and defaults here, not to the
/// reader; protocol 1 keeps [`STATE_COLUMNS`] as its fixed header. A
/// version-58 table lacks `decided_alone` and reads it as `-`, unknown.
pub const STATE_TABLE: [Column; 16] = {
    let mut columns = declare(STATE_COLUMNS_V2);
    columns[15].default = Some("-");
    columns
};
/// The waiting list's declaration under protocol 2.
pub const WAITING_TABLE: [Column; 5] = declare(WAITING_COLUMNS);
/// The found list's declaration under protocol 2: version 58's `step` reads
/// as `found_in` and its `bug_of` as `against`; a missing `filed` or `adopt`
/// reads as `-`.
pub const FOUND_TABLE: [Column; 5] = {
    let mut columns = declare(FOUND_COLUMNS_V2);
    columns[1].aliases = &["step"];
    columns[2].aliases = &["bug_of"];
    columns[3].default = Some("-");
    columns[4].default = Some("-");
    columns
};
/// The moved list's declaration under protocol 2.
pub const MOVED_TABLE: [Column; 3] = {
    let mut columns = declare(MOVED_COLUMNS_V2);
    columns[2].default = Some("-");
    columns
};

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
    /// A step's kind (section 3, Kinds).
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

    /// Agreed, merged or done: what frees a `<step>:agreed` item.
    #[must_use]
    pub const fn has_agreed(self) -> bool {
        matches!(self, Self::Agreed | Self::Merged | Self::Done)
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
        Author => "author",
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
    /// The step's whole note, its shared notes included.
    pub note: String,
    /// The shared notes in it, in order (#10051).
    pub shared: Vec<String>,
    /// Why its note can't be made whole: `note` is then the row's cell as it
    /// is, and the step is held.
    pub note_fault: Option<String>,
    /// Findings the owner settled alone after the review cap (protocol 2);
    /// `None` is `-`, unknown: a step version 58 worked.
    pub decided_alone: Option<u32>,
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
            shared: Vec::new(),
            note_fault: None,
            decided_alone: Some(0),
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

    /// The row's cells as a writer of `protocol` writes them.
    fn cells(&self, protocol: u8) -> Vec<String> {
        let mut cells = vec![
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
        ];
        if protocol::has_named_records(protocol) {
            cells.push(
                self.decided_alone
                    .map_or_else(|| "-".to_owned(), |n| n.to_string()),
            );
        }
        cells
    }

    /// A row from its cells: protocol 1's 15, or protocol 2's 16 with
    /// `decided_alone` last.
    fn from_cells(cells: &[&str]) -> Result<Self, String> {
        let (cells, decided_alone) = match cells {
            [fixed @ .., last] if cells.len() == 16 => (fixed, decided(last)?),
            _ => (cells, None),
        };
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
            shared: Vec::new(),
            note_fault: None,
            decided_alone,
        })
    }
}

/// A `decided_alone` cell: a count, or `-` for unknown.
fn decided(text: &str) -> Result<Option<u32>, String> {
    if text == "-" {
        Ok(None)
    } else {
        count(text, "decided_alone").map(Some)
    }
}

/// The step a `blocked_by` or `merge_after` item names, and whether it waits
/// for that step's agreement (`<step>:agreed`) rather than its merge.
#[must_use]
pub fn reference_step(item: &str) -> (&str, bool) {
    item.strip_suffix(AGREED_SUFFIX)
        .map_or((item, false), |step| (step, true))
}

pub(super) fn cell(text: &str) -> String {
    if text.is_empty() {
        "-".to_owned()
    } else {
        text.to_owned()
    }
}

pub(super) fn list_cell(items: &[String]) -> String {
    cell(&items.join(","))
}

pub(super) fn optional(text: &str) -> Option<String> {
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
    // As the forge's own parser takes them: one can begin with a dot, as `.github` does.
    let is_name = |it: &str| !matches!(it, "" | "." | "..") && is_token(&format!("0{it}"));
    let valid = project.contains('/') && project.split('/').all(is_name);
    valid.then_some((project, number))
}

/// `epic` as the people of `project` are told of it: by its name where it is of that
/// project. Those of another one may not know that it is there.
#[must_use]
pub fn epic_for(epic: &str, project: &str) -> String {
    // A later review of the epic has its number behind the name.
    if epic.split(',').next().and_then(project_of) == Some(project) {
        format!("epic {epic}")
    } else {
        "an epic".to_owned()
    }
}

/// `epic` as what only larch reads in `project`, a mark or a record, names it: by its name
/// where it is of that project, and elsewhere as [`epic_digest`] does.
#[must_use]
pub fn epic_mark(epic: &str, project: &str) -> String {
    let name = epic.split(',').next().unwrap_or_default();
    let is_own = project_of(name).is_some_and(|own| own.eq_ignore_ascii_case(project));
    if is_own || !names_work(name) {
        epic.to_owned()
    } else {
        format!("{}{}", epic_digest(name), &epic[name.len()..])
    }
}

/// Whether `name` is that of an issue, or of a group's epic.
fn names_work(name: &str) -> bool {
    is_issue_ref(name) || name.contains('&')
}

/// What tells `epic` from every other one and doesn't give its name. Who guesses the name can
/// confirm it.
#[must_use]
pub fn epic_digest(epic: &str) -> String {
    let digest = Digest::of(&epic.to_ascii_lowercase());
    format!("epic-{}", &digest.as_str()[..16])
}

/// The name of `epic` that `start-run` begins its run directories' names with.
#[must_use]
pub fn run_slug(epic: &str) -> String {
    epic.replace(['/', '#', '&', '!'], "-")
}

/// Whether the line `line` is the mark `mark`, whichever of the two names its epic as
/// [`epic_mark`] does: a mark from before that one has the name in every project.
#[must_use]
pub fn same_mark(line: &str, mark: &str) -> bool {
    let by_digest = |mark: &str| -> Vec<String> {
        let each = mark.split(' ').map(|word| {
            let name = word.trim_end_matches(',');
            if names_work(name) {
                word.replace(name, &epic_digest(name))
            } else {
                word.to_owned()
            }
        });
        each.collect()
    };
    line == mark || line.starts_with("<!-- ") && by_digest(line) == by_digest(mark)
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

/// The state table: every step in table order, and the protocol it is read,
/// validated and written under.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StateTable {
    pub steps: Vec<Step>,
    /// The protocol whose rules it follows.
    pub protocol: u8,
    /// The notes that several steps share (#10051); protocol 1 has none.
    pub shared: SharedNotes,
}

impl Default for StateTable {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl StateTable {
    /// Whether the table has a step `name` that is not finished.
    #[must_use]
    pub fn unfinished(&self, name: &str) -> bool {
        self.get(name).is_some_and(|step| !step.state.is_finished())
    }

    /// A protocol-1 table of `steps`.
    #[must_use]
    pub fn new(steps: Vec<Step>) -> Self {
        Self {
            steps,
            protocol: 1,
            shared: SharedNotes::default(),
        }
    }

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
        let table = Self::parse_rows_for(text, protocol)?;
        table.validate()?;
        Ok(table)
    }

    /// Parse `state.tsv` as [`Self::parse_for`] does, without validating the
    /// table as a whole: its names, references, blockers, and cycles.
    ///
    /// # Errors
    /// Refuses a wrong header or a malformed row.
    pub fn parse_rows_for(text: &str, protocol: u8) -> Result<Self, String> {
        let (shared, text) = if protocol::has_named_records(protocol) {
            SharedNotes::split(text)
        } else {
            (SharedNotes::default(), text)
        };
        let rows = rows_for(text, &STATE_COLUMNS, &STATE_TABLE, protocol)?;
        let mut steps = rows
            .iter()
            .map(|cells| {
                let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
                Step::from_cells(&cells)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if protocol::has_named_records(protocol) {
            for step in &mut steps {
                let cell = std::mem::take(&mut step.note);
                shared.open(step, cell);
            }
        }
        Ok(Self {
            steps,
            protocol,
            shared,
        })
    }

    /// Render `state.tsv` under the table's own protocol.
    #[must_use]
    pub fn render(&self) -> String {
        self.render_for(self.protocol)
    }

    /// Render `state.tsv` as a writer of `protocol` writes it.
    #[must_use]
    pub fn render_for(&self, protocol: u8) -> String {
        if !protocol::has_named_records(protocol) {
            return render_rows(
                &STATE_COLUMNS,
                self.steps.iter().map(|step| step.cells(protocol)),
            );
        }
        let rows = self.steps.iter().map(|step| {
            let mut kept = step.clone();
            kept.note = self.shared.cell(step);
            kept.cells(protocol)
        });
        self.shared.render() + &render_rows(&STATE_COLUMNS_V2, rows)
    }

    /// Whether one `blocked_by` or `merge_after` item is freed: a plain step
    /// once it is merged or done, a `<step>:agreed` once it is agreed, merged
    /// or done. A dropped or missing step frees nothing, nor under protocol 2
    /// one with a merge at another head still open ([`super::elsewhere`]).
    #[must_use]
    pub fn freed(&self, item: &str) -> bool {
        let (name, agreed) = reference_step(item);
        self.get(name).is_some_and(|step| {
            if protocol::waits_for_other_heads(self.protocol)
                && super::elsewhere::open(&step.note).is_some()
            {
                false
            } else if agreed {
                step.state.has_agreed()
            } else {
                step.state.is_landed()
            }
        })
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

    /// Check names, references, blockers, and cycles under the table's
    /// protocol.
    ///
    /// # Errors
    /// Names the first fault.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_for(self.protocol)
    }

    /// Check names, references, blockers, and cycles as `protocol` does.
    ///
    /// # Errors
    /// Names the first fault.
    pub fn validate_for(&self, protocol: u8) -> Result<(), String> {
        let mut names = BTreeSet::new();
        for step in &self.steps {
            if !is_token(&step.name) {
                return Err(format!("step name `{}` is not a token", step.name));
            }
            if !names.insert(step.name.as_str()) {
                return Err(format!("step `{}` is listed twice", step.name));
            }
            validate_row(step, protocol)?;
        }
        for step in &self.steps {
            if protocol::waits_by_event(protocol) {
                check_items(step, "is blocked by", &step.blocked_by, &names)?;
                check_items(step, "merges after", &step.merge_after, &names)?;
                continue;
            }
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
        if protocol::waits_by_event(protocol) {
            return self.find_event_cycle().map_or(Ok(()), |cycle| {
                Err(format!(
                    "its steps wait for each other in a circle: {}",
                    cycle.join(" -> ")
                ))
            });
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
        let order: Vec<&str> = self.steps.iter().map(|step| step.name.as_str()).collect();
        first_cycle(&order, &edges)
    }

    /// Return one cycle over the steps' events (protocol 2), if any. Each step
    /// has two: its agreement, written `<step>:agreed`, and its merge, written
    /// `<step>`, so an item's own text names the event it waits for. A step's
    /// agreement waits for its `blocked_by` items; its merge waits for its own
    /// agreement and its `merge_after` items.
    fn find_event_cycle(&self) -> Option<Vec<String>> {
        let agreements: Vec<String> = self
            .steps
            .iter()
            .map(|step| format!("{}{AGREED_SUFFIX}", step.name))
            .collect();
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut order = Vec::new();
        for (step, agreement) in self.steps.iter().zip(&agreements) {
            edges.insert(
                agreement.as_str(),
                step.blocked_by.iter().map(String::as_str).collect(),
            );
            let merge = std::iter::once(agreement.as_str())
                .chain(step.merge_after.iter().map(String::as_str))
                .collect();
            edges.insert(step.name.as_str(), merge);
            order.extend([agreement.as_str(), step.name.as_str()]);
        }
        first_cycle(&order, &edges)
    }
}

/// Check one step's `blocked_by` or `merge_after` items under protocol 2:
/// each a step of the table or `<step>:agreed`, never the step itself, and no
/// step named both plain and with `:agreed`.
fn check_items(
    step: &Step,
    relation: &str,
    items: &[String],
    names: &BTreeSet<&str>,
) -> Result<(), String> {
    let mut plain = BTreeSet::new();
    let mut agreed = BTreeSet::new();
    for item in items {
        let (name, waits_for_agreement) = match item.split_once(':') {
            Some((name, "agreed")) => (name, true),
            Some(_) => {
                return Err(format!(
                    "step `{}` {relation} `{item}`, which is neither a step nor `<step>:agreed`",
                    step.name
                ));
            }
            None => (item.as_str(), false),
        };
        if name == step.name {
            return Err(format!("step `{}` blocks itself", step.name));
        }
        if !names.contains(name) {
            return Err(format!(
                "step `{}` names `{name}`, which is no step",
                step.name
            ));
        }
        if waits_for_agreement {
            agreed.insert(name);
        } else {
            plain.insert(name);
        }
    }
    if let Some(both) = plain.intersection(&agreed).next() {
        return Err(format!(
            "step `{}` {relation} both `{both}` and `{both}{AGREED_SUFFIX}`; the plain one already implies the other",
            step.name
        ));
    }
    Ok(())
}

/// The first cycle reached from the nodes in `order`, if any.
fn first_cycle<'a>(
    order: &[&'a str],
    edges: &BTreeMap<&'a str, Vec<&'a str>>,
) -> Option<Vec<String>> {
    let mut done = BTreeSet::new();
    for node in order {
        let mut path = Vec::new();
        if let Some(cycle) = visit(node, edges, &mut path, &mut done) {
            return Some(cycle);
        }
    }
    None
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

fn validate_row(step: &Step, protocol: u8) -> Result<(), String> {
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
    if protocol::records_pr_states(protocol) && step.kind == StepKind::Skill {
        if let Some(head) = step
            .head
            .iter()
            .find(|head| !SKILL_PR_STATES.contains(&head.as_str()))
        {
            return Err(format!(
                "step `{}`: `{head}` is no PR state (`merged`, `open`, `closed` or `-`)",
                step.name
            ));
        }
    } else if let Some(head) = step.head.iter().find(|head| !is_sha(head)) {
        return Err(format!("step `{}`: `{head}` is no commit SHA", step.name));
    }
    if step.note_fault.is_none() && step.note.contains('|') {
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

impl WaitingRow {
    /// Whether the run's end waits for it. An approval that holds no step, as of the
    /// repair of a red default branch, is only asked for.
    #[must_use]
    pub fn is_open_work(&self) -> bool {
        self.kind != WaitingKind::Approval || !self.holds.is_empty()
    }
}

/// One found row: an issue the run filed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FoundRow {
    pub issue: String,
    /// The step it was found in (protocol 1's `step`); `-` for none.
    pub found_in: String,
    /// The merged step it is a bug of (protocol 1's `bug_of`): a step,
    /// `none` for a bug of no merged step, or `None` for `-`, unknown.
    pub against: Option<String>,
    /// The UTC date it was filed, `YYYY-MM-DD`; `None` for `-`, unknown.
    pub filed: Option<String>,
    /// `adopt` is [`ADOPT_CHILD_LIMIT`]: the forge refused to make the issue a
    /// child for its child limit, so the run stops retrying it.
    pub child_limit: bool,
}

impl FoundRow {
    /// A row of `issue` found in `found_in`, against `against`, with `filed`
    /// and `adopt` unknown.
    #[must_use]
    pub fn new(issue: &str, found_in: &str, against: Option<&str>) -> Self {
        Self {
            issue: issue.to_owned(),
            found_in: found_in.to_owned(),
            against: against.map(str::to_owned),
            filed: None,
            child_limit: false,
        }
    }

    /// Check the row's form as protocol 2 reads it.
    ///
    /// # Errors
    /// Names the first cell of the wrong form.
    fn check_form(&self) -> Result<(), String> {
        let issue = &self.issue;
        if self.found_in != "-" && !is_token(&self.found_in) {
            return Err(format!(
                "found row {issue}: found_in `{}` is neither `-` nor a step name",
                self.found_in
            ));
        }
        if let Some(against) = &self.against
            && against != "none"
            && !is_token(against)
        {
            return Err(format!(
                "found row {issue}: against `{against}` is neither `-`, `none` nor a step name"
            ));
        }
        if let Some(filed) = &self.filed
            && !is_date(filed)
        {
            return Err(format!(
                "found row {issue}: filed `{filed}` is neither `-` nor a YYYY-MM-DD date"
            ));
        }
        Ok(())
    }
}

/// Whether `text` is a `YYYY-MM-DD` date.
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(at, byte)| {
            if at == 4 || at == 7 {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
        && matches!(text[5..7].parse::<u8>(), Ok(1..=12))
        && matches!(text[8..10].parse::<u8>(), Ok(1..=31))
}

/// One moved row: an issue moved out of the run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MovedRow {
    pub issue: String,
    pub to: Option<String>,
    /// The entries of its step's note that name what the step repaired.
    pub repairs: Option<String>,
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
                .filter(|kind| {
                    protocol::has_named_records(protocol) || *kind != WaitingKind::Author
                })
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

/// Parse `found.tsv` as a reader of `protocol` reads it. Protocol 2 also
/// checks each row's form ([`FoundRow::check_form`]) and its `adopt`.
///
/// # Errors
/// Refuses a wrong header or a malformed row.
pub fn parse_found_for(text: &str, protocol: u8) -> Result<Vec<FoundRow>, String> {
    let rows = rows_for(text, &FOUND_COLUMNS, &FOUND_TABLE, protocol)?;
    if !protocol::has_named_records(protocol) {
        return Ok(rows
            .into_iter()
            .map(|cells| FoundRow::new(&cells[0], &cells[1], optional(&cells[2]).as_deref()))
            .collect());
    }
    rows.into_iter()
        .map(|cells| {
            let child_limit = match cells[4].as_str() {
                "-" => false,
                ADOPT_CHILD_LIMIT => true,
                other => {
                    return Err(format!(
                        "found row {}: adopt `{other}` is neither `-` nor `{ADOPT_CHILD_LIMIT}`",
                        cells[0]
                    ));
                }
            };
            let row = FoundRow {
                issue: cells[0].clone(),
                found_in: cells[1].clone(),
                against: optional(&cells[2]),
                filed: optional(&cells[3]),
                child_limit,
            };
            row.check_form()?;
            Ok(row)
        })
        .collect()
}

/// Render `found.tsv` under protocol 1.
#[must_use]
pub fn render_found(rows: &[FoundRow]) -> String {
    render_found_for(rows, 1)
}

/// Render `found.tsv` as a writer of `protocol` writes it.
#[must_use]
pub fn render_found_for(rows: &[FoundRow], protocol: u8) -> String {
    if !protocol::has_named_records(protocol) {
        return render_rows(
            &FOUND_COLUMNS,
            rows.iter().map(|row| {
                vec![
                    row.issue.clone(),
                    row.found_in.clone(),
                    cell(row.against.as_deref().unwrap_or("")),
                ]
            }),
        );
    }
    render_rows(
        &FOUND_COLUMNS_V2,
        rows.iter().map(|row| {
            vec![
                row.issue.clone(),
                cell(&row.found_in),
                cell(row.against.as_deref().unwrap_or("")),
                cell(row.filed.as_deref().unwrap_or("")),
                if row.child_limit {
                    ADOPT_CHILD_LIMIT.to_owned()
                } else {
                    "-".to_owned()
                },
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
            repairs: cells.get(2).and_then(|it| optional(it)),
        })
        .collect())
}

/// Render `moved.tsv`.
#[must_use]
pub fn render_moved(rows: &[MovedRow]) -> String {
    let own = |it: &Option<String>| cell(it.as_deref().unwrap_or(""));
    if rows.iter().all(|row| row.repairs.is_none()) {
        let cells = |row: &MovedRow| vec![row.issue.clone(), own(&row.to)];
        return render_rows(&MOVED_COLUMNS, rows.iter().map(cells));
    }
    let cells = |row: &MovedRow| vec![row.issue.clone(), own(&row.to), own(&row.repairs)];
    render_rows(&MOVED_COLUMNS_V2, rows.iter().map(cells))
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
    if protocol::has_named_records(protocol) {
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

/// The rows of a data file the skill ships (`prices.tsv`, `reviewers.tsv`).
///
/// Lines starting with `#` are comments, each passed to `comment`; blank lines
/// are skipped; the first other line must be exactly `header`. Each row comes
/// with its line number and without a trailing `\r`; the faults name a wrong
/// or missing header.
pub fn data_file_rows<'a>(
    text: &'a str,
    header: &str,
    mut comment: impl FnMut(&'a str),
) -> (Vec<(usize, &'a str)>, Vec<String>) {
    let shown = header.replace('\t', " ");
    let mut faults = Vec::new();
    let mut seen = false;
    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim_end_matches('\r');
        if line.starts_with('#') {
            comment(line);
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if seen {
            rows.push((number, line));
            continue;
        }
        seen = true;
        if line != header {
            faults.push(format!("line {number}: the header is not `{shown}`"));
        }
    }
    if !seen {
        faults.push(format!("no header: the file needs `{shown}`"));
    }
    (rows, faults)
}

pub(super) fn render_rows(columns: &[&str], rows: impl Iterator<Item = Vec<String>>) -> String {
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

    /// A repository's name can begin with a dot, as `.github` does.
    #[test]
    fn an_epic_of_any_repository_has_its_digest_elsewhere() {
        for epic in [
            "acme/.github#42",
            "acme/_docs#42",
            ".acme/app#42",
            "acme/app#42",
        ] {
            assert_eq!(epic_mark(epic, "acme/app2"), epic_digest(epic));
            assert_eq!(epic_mark(epic, project_of(epic).expect("project")), epic);
        }
        for none in ["acme/..#4", "../app#4", "acme/#4", "/app#4", "acme#4"] {
            assert!(!is_issue_ref(none), "{none}");
        }
    }

    fn table(rows: &[(&str, &str)]) -> StateTable {
        StateTable::new(
            rows.iter()
                .map(|(name, blockers)| {
                    let mut step = Step::new(name, StepKind::Issue, Some("o/r#1"));
                    step.blocked_by = list(blockers);
                    step
                })
                .collect(),
        )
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
        assert!(
            text.lines()
                .next()
                .is_some_and(|line| line.ends_with("\tnote"))
        );
        // Protocol 1 has no `decided_alone`: its rows read it as unknown.
        let read = StateTable::parse(&text).expect("read");
        assert!(read.steps.iter().all(|step| step.decided_alone.is_none()));
        for step in &mut table.steps {
            step.decided_alone = None;
        }
        assert_eq!(read, table);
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
        let found = vec![FoundRow::new("o/r#9", "2", Some("1"))];
        assert_eq!(parse_found(&render_found(&found)), Ok(found));
        let moved = vec![MovedRow {
            issue: "o/r#8".to_owned(),
            to: None,
            repairs: None,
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
        table.protocol = 2;
        table.get_mut("2").expect("step").note = "commits kept".to_owned();
        let text = table.render();
        // A writer under protocol 2 writes the declared names in declared order.
        let declared: Vec<&str> = STATE_TABLE.iter().map(|column| column.name).collect();
        assert_eq!(declared, STATE_COLUMNS_V2);
        assert_eq!(
            text.lines().next(),
            Some(STATE_COLUMNS_V2.join("\t").as_str())
        );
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

        let header = STATE_COLUMNS_V2.join("\t");
        let row = text.lines().nth(1).expect("row");
        let without_note: Vec<&str> = STATE_COLUMNS_V2
            .into_iter()
            .filter(|name| *name != "note")
            .collect();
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
                "a row has 15 fields, not 16",
            ),
            (
                format!("{}\n", without_note.join("\t")),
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

    /// A protocol-2 table of `(step, blocked_by, merge_after)` rows.
    fn table_two(rows: &[(&str, &str, &str)]) -> StateTable {
        let mut table = table(
            &rows
                .iter()
                .map(|(name, _, _)| (*name, "-"))
                .collect::<Vec<_>>(),
        );
        table.protocol = 2;
        for (step, (_, blocked, after)) in table.steps.iter_mut().zip(rows) {
            step.blocked_by = list(blocked);
            step.merge_after = list(after);
        }
        table
    }

    #[test]
    fn a_skill_steps_head_holds_pr_states_under_protocol_two() {
        let mut table = table_two(&[("k", "-", "-"), ("s", "-", "-")]);
        table.steps[0].kind = StepKind::Skill;
        table.steps[0].mr = list("acme/widgets#40,acme/gadgets#41");
        for head in ["merged,open", "closed,-", "-"] {
            table.steps[0].head = list(head);
            table.validate().expect(head);
            let text = table.render();
            assert_eq!(StateTable::parse_for(&text, 2), Ok(table.clone()), "{head}");
        }
        table.steps[0].head = list("merged,abcdef1");
        assert_eq!(
            table.validate(),
            Err(
                "step `k`: `abcdef1` is no PR state (`merged`, `open`, `closed` or `-`)".to_owned()
            )
        );
        table.steps[0].head = list("merged");
        assert_eq!(
            table.validate(),
            Err("step `k`: one head per PR".to_owned())
        );
        // An issue step's head, and protocol 1's, stay commit SHAs.
        table.steps[0].head = list("merged,open");
        assert_eq!(
            table.validate_for(1),
            Err("step `k`: `merged` is no commit SHA".to_owned())
        );
        table.steps[0].kind = StepKind::Issue;
        assert_eq!(
            table.validate(),
            Err("step `k`: `merged` is no commit SHA".to_owned())
        );
    }

    #[test]
    fn protocol_two_checks_agreed_references_over_two_events_per_step() {
        let circle = "its steps wait for each other in a circle: ";
        table_two(&[("A", "-", "B:agreed"), ("B", "-", "A")])
            .validate()
            .expect("A lands after B is agreed; B lands after A merges");
        table_two(&[
            ("A", "B:agreed", "-"),
            ("B", "-", "-"),
            ("C", "A:agreed", "B"),
        ])
        .validate()
        .expect("a chain of agreements");
        let both_blocked = table_two(&[("A", "B", "-"), ("B", "A", "-")]).validate();
        assert_eq!(
            both_blocked,
            Err(format!(
                "{circle}A:agreed -> B -> B:agreed -> A -> A:agreed"
            ))
        );
        let both_agreed = table_two(&[("A", "B:agreed", "-"), ("B", "A:agreed", "-")]).validate();
        assert_eq!(
            both_agreed,
            Err(format!("{circle}A:agreed -> B:agreed -> A:agreed"))
        );
        assert_eq!(
            table_two(&[("A", "B:merged", "-"), ("B", "-", "-")]).validate(),
            Err(
                "step `A` is blocked by `B:merged`, which is neither a step nor `<step>:agreed`"
                    .to_owned()
            )
        );
        assert_eq!(
            table_two(&[("A", "-", "B:x:agreed"), ("B", "-", "-")]).validate(),
            Err(
                "step `A` merges after `B:x:agreed`, which is neither a step nor `<step>:agreed`"
                    .to_owned()
            )
        );
        assert_eq!(
            table_two(&[("A", "A:agreed", "-")]).validate(),
            Err("step `A` blocks itself".to_owned())
        );
        assert_eq!(
            table_two(&[("A", "x:agreed", "-")]).validate(),
            Err("step `A` names `x`, which is no step".to_owned())
        );
        assert_eq!(
            table_two(&[("A", "B,B:agreed", "-"), ("B", "-", "-")]).validate(),
            Err("step `A` is blocked by both `B` and `B:agreed`; the plain one already implies the other".to_owned())
        );
        table_two(&[("A", "B", "B:agreed"), ("B", "-", "-")])
            .validate()
            .expect("one step in each column is no repeat");

        // Protocol 1 reads `:agreed` as today: no such step.
        let mut one = table_two(&[("A", "-", "B:agreed"), ("B", "-", "-")]);
        one.protocol = 1;
        assert_eq!(
            one.validate(),
            Err("step `A` names `B:agreed`, which is no step".to_owned())
        );
        let text = table_two(&[("A", "-", "B:agreed"), ("B", "-", "-")]).render();
        assert_eq!(
            StateTable::parse_for(&text, 2).map(|table| table.steps[0].merge_after.clone()),
            Ok(vec!["B:agreed".to_owned()])
        );
    }

    #[test]
    fn an_item_is_freed_by_the_event_it_names() {
        let mut table = table_two(&[("A", "-", "-"), ("C", "A:agreed", "A")]);
        for (state, agreed, merged) in [
            (StepState::Review, false, false),
            (StepState::Agreed, true, false),
            (StepState::Merged, true, true),
            (StepState::Done, true, true),
            (StepState::Dropped, false, false),
        ] {
            table.steps[0].state = state;
            assert_eq!(
                (table.freed("A:agreed"), table.freed("A")),
                (agreed, merged),
                "{state}"
            );
        }
        assert!(!table.freed("x") && !table.freed("x:agreed"));
    }

    #[test]
    fn protocol_two_state_rows_carry_decided_alone() {
        let mut table = table(&[("1", "-")]);
        table.protocol = 2;
        assert_eq!(table.steps[0].decided_alone, Some(0), "a new step");
        table.steps[0].decided_alone = Some(3);
        let text = table.render();
        assert!(
            text.lines()
                .all(|line| line.ends_with("\tdecided_alone") || line.ends_with("\t3"))
        );
        assert_eq!(StateTable::parse_for(&text, 2), Ok(table.clone()));

        // A version-58 table reads `decided_alone` as `-` and writes it back so.
        let old = format!(
            "{}\n1\tissue\to/r#1\t-\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-\n",
            STATE_COLUMNS.join("\t")
        );
        let read = StateTable::parse_for(&old, 2).expect("version 58");
        assert_eq!(read.steps[0].decided_alone, None);
        assert!(read.render().ends_with("\t-\t-\n"));
        let bad = text.replace("\t3\n", "\tx\n");
        assert_eq!(
            StateTable::parse_for(&bad, 2),
            Err("decided_alone `x` is not a count".to_owned())
        );
    }

    #[test]
    fn protocol_two_found_rows() {
        let old = "issue\tstep\tbug_of\no/r#101\ts2\t-\no/r#102\ts2\ts1\n";
        let rows = parse_found_for(old, 2).expect("version 58");
        assert_eq!(rows[0], FoundRow::new("o/r#101", "s2", None));
        assert_eq!(rows[1], FoundRow::new("o/r#102", "s2", Some("s1")));
        assert_eq!(
            render_found_for(&rows, 2),
            "issue\tfound_in\tagainst\tfiled\tadopt\no/r#101\ts2\t-\t-\t-\no/r#102\ts2\ts1\t-\t-\n"
        );
        assert_eq!(render_found_for(&rows, 1), old);

        let header = FOUND_COLUMNS_V2.join("\t");
        let kept =
            format!("{header}\no/r#3\t-\tnone\t2026-12-14\tno: child limit\no/r#4\ts1\t-\t-\t-\n");
        let rows = parse_found_for(&kept, 2).expect("kept");
        assert!(rows[0].child_limit && rows[0].against.as_deref() == Some("none"));
        assert_eq!(render_found_for(&rows, 2), kept);

        for (row, why) in [
            (
                "o/r#3\ts1\t-\t-\tno",
                "adopt `no` is neither `-` nor `no: child limit`",
            ),
            ("o/r#3\ts1\t-\t-\tno: other", "adopt `no: other` is neither"),
            ("o/r#3\ts 1\t-\t-\t-", "found_in `s 1` is neither"),
            ("o/r#3\ts1\tno one\t-\t-", "against `no one` is neither"),
            (
                "o/r#3\ts1\t-\t2026-13-01\t-",
                "filed `2026-13-01` is neither",
            ),
            (
                "o/r#3\ts1\t-\t14-12-2026\t-",
                "filed `14-12-2026` is neither",
            ),
        ] {
            let error = parse_found_for(&format!("{header}\n{row}\n"), 2).expect_err(row);
            assert!(
                error.starts_with("found row o/r#3: ") && error.contains(why),
                "{error}"
            );
        }
    }

    #[test]
    fn author_rows_are_protocol_two_only() {
        let text = "kind\tref\tholds\tsince\twhy\nauthor\ta/app#12\ts4\tt\tits author merges\n";
        let rows = parse_waiting_for(text, 2).expect("protocol 2");
        assert_eq!(rows[0].kind, WaitingKind::Author);
        assert_eq!(render_waiting(&rows), text);
        assert_eq!(
            parse_waiting_for(text, 1),
            Err("unknown waiting kind `author`".to_owned())
        );
    }
}
