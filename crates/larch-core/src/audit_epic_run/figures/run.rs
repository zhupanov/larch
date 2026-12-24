//! A run directory `read` filled: its tables, each row by column name.

use super::{CELLS_FILE, helpers::UNKNOWN};
use crate::audit_epic_run::read::costs::dollars4;
pub use crate::audit_epic_run::read::costs::{Row, cell};
use crate::{
    audit_epic_run::{
        RUN_FILE, RunFacts,
        read::{
            AGENTS_FILE, EVIDENCE_FILE, SESSIONS_DIR, SESSIONS_FILE, STATE_TEXT, TIMELINE_FILE,
            evidence::block_id, table_headers,
        },
        read_run,
    },
    implement_epic::{
        blocks::key_started,
        cost::{
            Amount, LOOP_AGENT, SHARED_AGENT,
            driver::ROLE as LOOP_ROLE,
            may_count,
            once::{Seen, count_once},
            parse_dollars4,
        },
        limit::{StateLimit, read_state_line},
        parse_utc, read_optional,
        records::{CostPart, Costs, cost_parts, is_session_key, named_rows, tagged_line},
        reformat::fenced_blocks,
        table::one_line,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

pub const STATE_FILE: &str = "state.tsv";
/// The operator's messages by time, and the loop driver's session starts.
pub const MESSAGES_FILE: &str = "messages.tsv";
/// The skill version each session recorded.
pub const SKILLS_FILE: &str = "skills.tsv";
const FAULTS_FILE: &str = "faults.tsv";
const FOUND_FILE: &str = "found.tsv";
/// The forge's answers about the found issues, told by their `issue`.
const FOUND_ANSWERS: [&str; 2] = ["bugs.tsv", "followups.tsv"];
/// The tables with a `session` column that [`Run::select`] keeps whole: a
/// kept step's lines may be another session's, whose comment they cite, and
/// the skill's history is no session's.
const WHOLE: [&str; 2] = [EVIDENCE_FILE, "skill-marks.tsv"];
/// The state block's tables no figure reads, so a cut copy has none.
const UNCUT: [&str; 2] = ["waiting.tsv", "moved.tsv"];
/// The label of the run's own timeline lines.
pub const RUN_LABEL: &str = "run";

/// Who wrote a session's costs comment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Writer {
    /// A checkpoint of the session.
    Checkpoint,
    /// `record-session`, after the session ended without its last checkpoint.
    Late,
}

/// The tables of one run directory, whole or cut to some sessions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    pub facts: RunFacts,
    /// Every session of the epic, whichever are kept.
    pub epic_sessions: Vec<String>,
    /// Whether [`Self::select`] cut it.
    pub selected: bool,
    tables: BTreeMap<String, Vec<Row>>,
    /// The tables of [`Self::whole`], as they were before [`Self::select`].
    uncut: BTreeMap<String, Vec<Row>>,
    /// The cost rows, what two sessions both recorded in the newer alone.
    once: Vec<Row>,
    /// The tagged lines of each costs comment, by session.
    costs: BTreeMap<String, Costs>,
    /// The joined text of each anomalies comment, by session.
    anomalies: BTreeMap<String, String>,
    /// Whether the epic's body has a state block that could be read.
    has_state: bool,
    /// Whether that block has a found table.
    has_found: bool,
    /// The state block's `--limit` line.
    pub limit: Option<StateLimit>,
}

impl Run {
    /// Read the run directory `dir`.
    ///
    /// # Errors
    /// Refuses a directory `read` did not fill, and one with a table whose
    /// first line is not `read`'s header for it.
    pub fn load(dir: &Path) -> Result<Self, String> {
        for name in [SESSIONS_FILE, AGENTS_FILE, RUN_FILE] {
            if !dir.join(name).exists() {
                return Err(format!(
                    "no {SESSIONS_FILE}, {AGENTS_FILE} or {RUN_FILE} in {}: `read` writes them",
                    dir.display()
                ));
            }
        }
        let facts = read_run(dir)?;
        let mut tables = BTreeMap::new();
        let headers = table_headers();
        for name in table_names(dir, &headers)? {
            let Some(text) = read_optional(&dir.join(&name))? else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            if headers
                .get(&name)
                .is_some_and(|header| lines.first() != Some(&header.as_str()))
            {
                return Err(format!(
                    "{}'s first line is not read's header",
                    dir.join(&name).display()
                ));
            }
            let mut bad = Vec::new();
            let rows = named_rows(&lines, &mut bad);
            if let Some(line) = bad.first() {
                return Err(format!(
                    "{} has a row that is not of its header's columns: {}",
                    dir.join(&name).display(),
                    one_line(line)
                ));
            }
            tables.insert(name, rows);
        }
        let epic_sessions: Vec<String> = tables[SESSIONS_FILE]
            .iter()
            .map(|row| cell(row, "session").to_owned())
            .collect();
        let mut costs = BTreeMap::new();
        let mut anomalies = BTreeMap::new();
        for key in &epic_sessions {
            if !is_session_key(key) {
                return Err(format!(
                    "{} names '{}', which is no session key",
                    dir.join(SESSIONS_FILE).display(),
                    one_line(key)
                ));
            }
            let blocks = dir.join(SESSIONS_DIR).join(key);
            if let Some(text) = read_optional(&blocks.join("anomalies.md"))? {
                anomalies.insert(key.clone(), text);
            }
            if let Some(text) = read_optional(&blocks.join("costs.md"))? {
                let mut lines = Costs::default();
                for part in cost_parts(&text).1 {
                    // A table's cell may say anything, so only a tagged line
                    // counts. A line of no known tag is already a fault.
                    if let CostPart::Line { text, .. } = part {
                        tagged_line(text, &mut lines, &mut Vec::new());
                    }
                }
                costs.insert(key.clone(), lines);
            }
        }
        let state = read_optional(&dir.join(STATE_TEXT))?;
        let once = counted_once(&tables[AGENTS_FILE]);
        Ok(Self {
            facts,
            epic_sessions,
            selected: false,
            tables,
            uncut: BTreeMap::new(),
            once,
            costs,
            anomalies,
            has_state: state.is_some(),
            has_found: state
                .as_deref()
                .is_some_and(|state| !fenced_blocks(state, FOUND_FILE).is_empty()),
            limit: state.as_deref().and_then(read_state_line),
        })
    }

    /// The rows of `name`; `None` when `read` wrote no such table.
    #[must_use]
    pub fn table(&self, name: &str) -> Option<&[Row]> {
        self.tables.get(name).map(Vec::as_slice)
    }

    /// [`Self::table`], with no row for a table that isn't there.
    #[must_use]
    pub fn rows(&self, name: &str) -> &[Row] {
        self.table(name).unwrap_or_default()
    }

    /// [`Self::rows`] before [`Self::select`] cut them: the state table; the
    /// timeline, whose rows a table of sessions tells apart by their session;
    /// the cost rows, for whether any session reviewed a step; the sessions, for
    /// the protocol of another session that logged a kept step's lines; the
    /// messages and the skill versions, for the session before a kept one; and
    /// the faults, for whether a session left out has a comment that can't be read.
    #[must_use]
    pub fn whole(&self, name: &str) -> &[Row] {
        self.uncut
            .get(name)
            .map_or_else(|| self.rows(name), Vec::as_slice)
    }

    /// The keys of the sessions it holds, in the sessions table's order.
    #[must_use]
    pub fn sessions(&self) -> Vec<String> {
        self.rows(SESSIONS_FILE)
            .iter()
            .map(|row| cell(row, "session").to_owned())
            .collect()
    }

    /// When each session of the epic started, by the time in its key, in that
    /// order. A session whose key has none is left out.
    #[must_use]
    pub fn starts(&self) -> Vec<(i64, &str)> {
        let mut starts: Vec<(i64, &str)> = self
            .epic_sessions
            .iter()
            .filter_map(|key| Some((parse_utc(&key_started(key)?)?, key.as_str())))
            .collect();
        starts.sort_unstable();
        starts
    }

    /// The cost rows a sum over sessions adds: what two sessions both recorded
    /// counts once, at what is known of it (#9526).
    #[must_use]
    pub fn once(&self) -> &[Row] {
        &self.once
    }

    /// Whether the costs of `session` lack what may be any step's (#9526).
    #[must_use]
    pub fn is_short(&self, session: &str) -> bool {
        self.costs_lines(session).is_some_and(Costs::is_short)
    }

    /// Who wrote the costs comment of `session`; `None` without one.
    #[must_use]
    pub fn writer(&self, session: &str) -> Option<Writer> {
        self.costs_lines(session).map(|costs| {
            if costs.recorded_late.is_some() {
                Writer::Late
            } else {
                Writer::Checkpoint
            }
        })
    }

    /// The tagged lines of the costs comment of `session`, its tables left
    /// out; `None` without a costs comment.
    #[must_use]
    pub fn costs_lines(&self, session: &str) -> Option<&Costs> {
        self.costs.get(session)
    }

    /// The joined text of the anomalies comment of `session`; `None` without
    /// one that could be read.
    #[must_use]
    pub fn anomalies_text(&self, session: &str) -> Option<&str> {
        self.anomalies.get(session).map(String::as_str)
    }

    /// The comment that shows `session`: that of the first of `blocks` it has.
    #[must_use]
    pub fn shown_by(&self, blocks: [&str; 3], session: &str) -> Vec<String> {
        blocks
            .into_iter()
            .map(|block| block_id(block, session))
            .find(|id| self.has_evidence(id))
            .into_iter()
            .collect()
    }

    /// Whether a block of `session` is missing or unreadable: `block`, or any
    /// of them.
    #[must_use]
    pub fn is_unreadable(&self, session: &str, block: Option<&str>) -> bool {
        self.whole(FAULTS_FILE).iter().any(|row| {
            cell(row, "session") == session
                && cell(row, "unreadable") == "yes"
                && block.is_none_or(|block| cell(row, "block") == block)
        })
    }

    /// The state's steps; `None` with no state block that could be read.
    #[must_use]
    pub fn state(&self) -> Option<&[Row]> {
        self.table(STATE_FILE).filter(|_| self.has_state)
    }

    /// The issues the run filed; `None` with no found table in the state block:
    /// an older run did not write one, and `read` leaves its file empty.
    #[must_use]
    pub fn found(&self) -> Option<&[Row]> {
        self.table(FOUND_FILE).filter(|_| self.has_found)
    }

    /// How many steps the state has, `none` with no state, `-` for a state
    /// block that could not be read.
    #[must_use]
    pub fn steps(&self) -> String {
        match self.table(STATE_FILE) {
            None => UNKNOWN.to_owned(),
            Some(_) if !self.has_state => "none".to_owned(),
            Some(steps) => steps.len().to_string(),
        }
    }

    /// The session an evidence id belongs to; `None` for one of no session.
    #[must_use]
    pub fn evidence_session(&self, id: &str) -> Option<&str> {
        self.rows(EVIDENCE_FILE)
            .iter()
            .find(|row| cell(row, "id") == id)
            .map(|row| cell(row, "session"))
            .filter(|session| *session != UNKNOWN)
    }

    /// Whether `read` lists `id` as evidence.
    #[must_use]
    pub fn has_evidence(&self, id: &str) -> bool {
        self.rows(EVIDENCE_FILE)
            .iter()
            .any(|row| cell(row, "id") == id)
    }

    /// The copy cut to the comma-separated sessions of `keys`, so that no
    /// table filters on its own.
    ///
    /// It keeps those sessions' rows, the steps their agents were charged to,
    /// those steps' timeline lines whichever session wrote them, the run's own
    /// lines, and what was found in or against those steps. A step's lines
    /// stay whole because its rounds and phases are the step's: cut at a
    /// session boundary they would show durations that never happened.
    ///
    /// # Errors
    /// Names a key that is empty or none of the epic's sessions.
    pub fn select(mut self, keys: &str) -> Result<Self, String> {
        let kept: BTreeSet<&str> = keys.split(',').collect();
        for key in keys.split(',') {
            if !self.epic_sessions.iter().any(|session| session == key) {
                return Err(format!(
                    "no session '{}' in {}: its sessions are {}",
                    one_line(key),
                    self.facts.epic,
                    super::listed(&self.epic_sessions, "")
                ));
            }
        }
        let of_session = |row: &Row| kept.contains(cell(row, "session"));
        // A session agent's item is its number, which may be a step's name, and
        // an agent of no step has `-`, as an issue found against none has.
        let steps: BTreeSet<String> = self
            .rows(AGENTS_FILE)
            .iter()
            .filter(|row| {
                of_session(row)
                    && !is_driver(row)
                    && may_count(cell(row, "item"), cell(row, "role"))
            })
            .map(|row| cell(row, "item").to_owned())
            .collect();
        let of_step = |row: &Row, column: &str| steps.contains(cell(row, column));
        let found = |row: &Row| of_step(row, "found_in") || of_step(row, "against");
        let issues: BTreeSet<String> = self
            .rows(FOUND_FILE)
            .iter()
            .filter(|row| found(row))
            .map(|row| cell(row, "issue").to_owned())
            .collect();
        self.tables
            .retain(|name, _| !UNCUT.contains(&name.as_str()));
        for name in [
            TIMELINE_FILE,
            STATE_FILE,
            AGENTS_FILE,
            SESSIONS_FILE,
            MESSAGES_FILE,
            SKILLS_FILE,
            FAULTS_FILE,
        ] {
            if let Some(rows) = self.tables.get(name) {
                self.uncut.insert(name.to_owned(), rows.clone());
            }
        }
        for (name, rows) in &mut self.tables {
            rows.retain(|row| match name.as_str() {
                TIMELINE_FILE => cell(row, "label") == RUN_LABEL || of_step(row, "label"),
                STATE_FILE => of_step(row, "step"),
                FOUND_FILE => found(row),
                name if FOUND_ANSWERS.contains(&name) => issues.contains(cell(row, "issue")),
                name if WHOLE.contains(&name) => true,
                _ => !row.contains_key("session") || of_session(row),
            });
        }
        self.once = counted_once(self.rows(AGENTS_FILE));
        self.selected = true;
        Ok(self)
    }
}

/// The cost rows `rows` as [`Run::once`] gives them.
pub(super) fn counted_once(rows: &[Row]) -> Vec<Row> {
    let amount = |row: &Row| Amount::parse(cell(row, "cost"), parse_dollars4);
    let seen: Vec<Seen<'_>> = rows
        .iter()
        .map(|row| Seen {
            session: cell(row, "session").to_owned(),
            key: cell(row, "agent"),
            agent: cell(row, "agent"),
            item: cell(row, "item"),
            role: cell(row, "role"),
            first: cell(row, "first"),
            last: cell(row, "last"),
            first_id: cell(row, "first_id").to_owned(),
            last_id: cell(row, "last_id").to_owned(),
            cost: amount(row).unwrap_or(Amount::Unknown),
        })
        .collect();
    let counted = count_once(&seen, 0);
    let costing = |row: &Row, cost: Amount| {
        let mut row = row.clone();
        if amount(&row).unwrap_or(Amount::Unknown) != cost {
            row.insert("cost".to_owned(), cost.show(dollars4));
        }
        row
    };
    let apart = counted.apart.iter().map(|(index, cost)| {
        let mut row = costing(&rows[*index], *cost);
        for (column, cell) in [("agent", SHARED_AGENT), ("item", "-"), ("role", "other")] {
            row.insert(column.to_owned(), cell.to_owned());
        }
        row
    });
    counted
        .rows
        .iter()
        .zip(rows)
        .filter_map(|(cost, row)| cost.map(|cost| costing(row, cost)))
        .chain(apart)
        .collect()
}

/// The tables of `dir` to load: those `read` has a header for, and any other
/// table there, whose own first line names its columns.
fn table_names(dir: &Path, headers: &BTreeMap<String, String>) -> Result<BTreeSet<String>, String> {
    let unread = |error: io::Error| format!("{}: {error}", dir.display());
    let mut names: BTreeSet<String> = headers.keys().cloned().collect();
    for entry in fs::read_dir(dir).map_err(unread)? {
        let name = entry.map_err(unread)?.file_name();
        let other = Path::new(&name)
            .extension()
            .is_some_and(|kind| kind == "tsv")
            && name != RUN_FILE
            && name != CELLS_FILE;
        if let Some(name) = name.to_str().filter(|_| other) {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

/// Whether an `agents.tsv` row is a driver's: the loop driver's or the
/// session agent's.
#[must_use]
pub fn is_driver(row: &Row) -> bool {
    cell(row, "agent") == LOOP_AGENT || [LOOP_ROLE, "session"].contains(&cell(row, "role"))
}

#[cfg(test)]
mod tests {
    use super::{Row, Run, cell};
    use crate::{
        audit_epic_run::{Destination, RunFacts, figures::timeline::Timeline},
        implement_epic::forge::ForgeKind,
    };
    use std::collections::BTreeMap;

    /// The rows of a table, its columns and its cells split at spaces.
    fn rows(columns: &str, lines: &[&str]) -> Vec<Row> {
        lines
            .iter()
            .map(|line| {
                columns
                    .split(' ')
                    .zip(line.split(' '))
                    .map(|(name, cell)| (name.to_owned(), cell.to_owned()))
                    .collect()
            })
            .collect()
    }

    /// Sessions `a` and `b`: both worked on s1, `b` alone on s2, and session
    /// agent `a` has the number 3, the name of a step. Its agent `v` worked on
    /// no step.
    fn run() -> Run {
        let tables = [
            ("sessions.tsv", rows("session", &["a", "b"])),
            (
                "agents.tsv",
                rows(
                    "session agent item role",
                    &[
                        "a x 3 session",
                        "a y s1 own",
                        "a v - other",
                        "b z s1 own",
                        "b w s2 own",
                    ],
                ),
            ),
            ("state.tsv", rows("step", &["s2", "s1", "3"])),
            (
                "timeline.tsv",
                rows(
                    "session label time phase text",
                    &[
                        "a run 2026-01-01T00:00:00Z note one",
                        "a s1 2026-01-01T00:00:02Z start later",
                        "a s0 2026-01-01T00:00:00Z start unlisted",
                        "b run 2026-01-02T00:00:00Z note two",
                        "b s1 2026-01-01T00:00:01Z note earlier",
                        "b s1 2026-01-01T00:00:01Z note same",
                        "b s2 2026-01-02T00:00:00Z start other",
                    ],
                ),
            ),
            (
                "found.tsv",
                rows(
                    "issue found_in against",
                    &["i1 s1 -", "i2 s2 s1", "i3 s2 -"],
                ),
            ),
            ("bugs.tsv", rows("issue state", &["i1 ?", "i2 ?", "i3 ?"])),
            ("merges.tsv", rows("project run", &["p yes", "p no"])),
            (
                "evidence.tsv",
                rows("id session", &["costs:b b", "state -"]),
            ),
            ("waiting.tsv", rows("ref", &["i9"])),
        ];
        Run {
            facts: RunFacts {
                audit: String::new(),
                epic: "acme/app#1".to_owned(),
                forge: ForgeKind::GitHub,
                host: String::new(),
                open: true,
                url: String::new(),
                title: String::new(),
                started: 0,
                larch: String::new(),
                dry_run: true,
                destination: Destination {
                    place: None,
                    key: None,
                },
                read: None,
            },
            epic_sessions: vec!["a".to_owned(), "b".to_owned()],
            selected: false,
            once: Vec::new(),
            tables: tables
                .into_iter()
                .map(|(name, rows)| (name.to_owned(), rows))
                .collect(),
            uncut: BTreeMap::new(),
            costs: BTreeMap::new(),
            anomalies: BTreeMap::new(),
            limit: None,
            has_state: true,
            has_found: true,
        }
    }

    #[test]
    fn a_cut_copy_keeps_its_sessions_rows_and_its_steps_whole() {
        let cut = run().select("a").expect("a session");
        let column = |table: &str, name: &str| -> Vec<String> {
            cut.rows(table)
                .iter()
                .map(|row| cell(row, name).to_owned())
                .collect()
        };
        assert_eq!(cut.sessions(), ["a"]);
        assert_eq!(column("agents.tsv", "agent"), ["x", "y", "v"]);
        assert_eq!(column("state.tsv", "step"), ["s1"], "no step by a number");
        assert_eq!(
            column("timeline.tsv", "text"),
            ["one", "later", "two", "earlier", "same"]
        );
        assert_eq!(column("found.tsv", "issue"), ["i1", "i2"]);
        assert_eq!(column("bugs.tsv", "issue"), ["i1", "i2"]);
        assert_eq!(cut.rows("merges.tsv").len(), 2);
        assert_eq!(cut.evidence_session("costs:b"), Some("b"));
        assert_eq!(cut.evidence_session("state"), None);
        assert_eq!(cut.table("waiting.tsv"), None);
        assert_eq!(cut.steps(), "1");
    }

    #[test]
    fn step_lines_sort_by_the_states_order_then_time() {
        let texts: Vec<String> = Timeline::sorted(&run())
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect();
        assert_eq!(texts, ["other", "earlier", "same", "later", "unlisted"]);
    }
}
