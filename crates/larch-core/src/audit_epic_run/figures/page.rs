//! The renderer: `figures.md`'s text, and a line of `figures.tsv` for each
//! figure it shows, written together so that neither can say what the other
//! doesn't.

use super::{
    helpers::{UNKNOWN, code, escaped, fold},
    run::Run,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// `figures.tsv`'s header.
pub const CELLS_HEADER: &str = "table\trow\tcolumn\tvalue\tsessions\tevidence\n";
/// The row of a figure that a sentence gives.
const SUMMARY: &str = "summary";

/// A table's column.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Column {
    name: String,
    /// Its name in `figures.tsv`, where another column of the table has its
    /// own.
    recorded: Option<String>,
    key: bool,
    session: Option<String>,
}

impl Column {
    /// A column whose cells rest on the sessions of their row's evidence.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            recorded: None,
            key: false,
            session: None,
        }
    }

    /// A column whose cells tell the rows apart.
    #[must_use]
    pub fn key(name: &str) -> Self {
        Self {
            key: true,
            ..Self::new(name)
        }
    }

    /// A column that is one session's, its name in backticks: its cells rest on
    /// that session alone.
    #[must_use]
    pub fn session(name: &str, session: &str) -> Self {
        Self {
            session: Some(session.to_owned()),
            ..Self::new(name)
        }
    }

    /// The column, named `name` in `figures.tsv` alone.
    #[must_use]
    pub fn recorded_as(mut self, name: &str) -> Self {
        self.recorded = Some(name.to_owned());
        self
    }
}

/// A cell: its plain value, which `figures.tsv` holds, and the Markdown the
/// table shows for it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cell {
    value: String,
    shown: String,
    key: Option<String>,
    evidence: Option<Vec<String>>,
}

impl Cell {
    #[must_use]
    pub fn text(value: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            shown: value.clone(),
            value,
            key: None,
            evidence: None,
        }
    }

    /// A value in backticks; `-` stays bare, since it is no value.
    #[must_use]
    pub fn code(value: &str) -> Self {
        if value == UNKNOWN {
            Self::text(value)
        } else {
            Self {
                shown: code(value),
                ..Self::text(value)
            }
        }
    }

    /// Several values, each in backticks.
    #[must_use]
    pub fn codes(values: &[&str]) -> Self {
        let shown: Vec<String> = values.iter().map(|value| code(value)).collect();
        Self {
            shown: shown.join(", "),
            ..Self::text(values.join(", "))
        }
    }

    /// Its plain value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The Markdown a table shows for it, before the table's escapes.
    #[must_use]
    pub fn shown(&self) -> &str {
        &self.shown
    }

    /// `text` after the cell, outside its backticks.
    #[must_use]
    pub fn then(mut self, text: &str) -> Self {
        self.value.push_str(text);
        self.shown.push_str(text);
        self
    }

    /// `other` after the cell.
    #[must_use]
    pub fn and(mut self, other: &Self) -> Self {
        self.value.push_str(&other.value);
        self.shown.push_str(&other.shown);
        self
    }

    /// The text that tells its row apart, where that isn't the cell's own.
    #[must_use]
    pub fn told_by(mut self, key: String) -> Self {
        self.key = Some(key);
        self
    }

    /// The evidence of this cell alone, where that isn't its row's.
    #[must_use]
    pub fn resting_on(mut self, evidence: Vec<String>) -> Self {
        self.evidence = Some(evidence);
        self
    }
}

/// A table's row, a cell for each column, and the evidence ids it was
/// computed from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableRow {
    pub cells: Vec<Cell>,
    pub evidence: Vec<String>,
}

/// `figures.md` and `figures.tsv`, being written.
pub struct Page<'a> {
    run: &'a Run,
    /// The other epic's run, whose evidence ids stand after its epic and `:`.
    beside: Option<&'a Run>,
    text: String,
    cells: String,
    heading: String,
}

impl<'a> Page<'a> {
    #[must_use]
    pub fn new(run: &'a Run, beside: Option<&'a Run>) -> Self {
        Self {
            run,
            beside,
            text: String::new(),
            cells: CELLS_HEADER.to_owned(),
            heading: String::new(),
        }
    }

    /// A block of text, after a blank line.
    pub fn text(&mut self, text: &str) {
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(text);
        self.text.push('\n');
    }

    /// A heading of `level`, under whose name the cells that follow it stand.
    pub fn heading(&mut self, level: usize, name: &str) {
        self.text(&format!("{} {name}", "#".repeat(level)));
        name.clone_into(&mut self.heading);
    }

    /// A table under the last heading, with its *Evidence* column.
    ///
    /// A row whose key an earlier one has, as version 58's agents, recorded
    /// without an id, can, has its number after the key, so that every cell
    /// can be told; a number that would make another row's key is passed over.
    /// The one row of a table with no key column has the key `-`.
    pub fn table(&mut self, columns: &[Column], rows: &[TableRow]) {
        let names = columns.iter().map(|column| {
            escaped(&if column.session.is_some() {
                code(&column.name)
            } else {
                column.name.clone()
            })
        });
        let mut lines = vec![
            table_line(names.chain(["Evidence".to_owned()])),
            format!("|{}", "---|".repeat(columns.len() + 1)),
        ];
        let keys: Vec<String> = rows.iter().map(|row| row_key(columns, row)).collect();
        let mut taken: BTreeSet<String> = keys.iter().cloned().collect();
        let mut numbers: BTreeMap<&str, usize> = BTreeMap::new();
        for (row, own) in rows.iter().zip(&keys) {
            let evidence = if row.evidence.is_empty() {
                UNKNOWN.to_owned()
            } else {
                let ids: Vec<String> = row.evidence.iter().map(|id| code(id)).collect();
                escaped(&ids.join(", "))
            };
            lines.push(table_line(
                row.cells
                    .iter()
                    .map(|cell| escaped(&cell.shown))
                    .chain([evidence]),
            ));
            let number = numbers.entry(own).or_default();
            *number += 1;
            let mut key = own.clone();
            if *number > 1 {
                key = format!("{own} ({number})");
                while !taken.insert(key.clone()) {
                    *number += 1;
                    key = format!("{own} ({number})");
                }
            }
            for (column, cell) in columns.iter().zip(&row.cells) {
                self.cell(
                    &key,
                    column.recorded.as_ref().unwrap_or(&column.name),
                    &cell.value,
                    column.session.as_deref(),
                    cell.evidence.as_ref().unwrap_or(&row.evidence),
                );
            }
        }
        self.text(&lines.join("\n"));
    }

    /// The cell of a figure that a sentence of the section gives; the
    /// sentence itself is [`Self::text`]'s.
    pub fn summary(&mut self, column: &str, value: &str, evidence: &[String]) {
        self.cell(SUMMARY, column, value, None, evidence);
    }

    /// The session an evidence id belongs to, an id of the run beside
    /// included.
    fn session_of(&self, id: &str) -> Option<String> {
        self.run
            .evidence_session(id)
            .map(str::to_owned)
            .or_else(|| {
                let other = self.beside?;
                let epic = &other.facts.epic;
                let id = id.strip_prefix(epic.as_str())?.strip_prefix(':')?;
                Some(format!("{epic}:{}", other.evidence_session(id)?))
            })
    }

    fn cell(
        &mut self,
        row: &str,
        column: &str,
        value: &str,
        session: Option<&str>,
        evidence: &[String],
    ) {
        let sessions: BTreeSet<String> = session.map_or_else(
            || {
                evidence
                    .iter()
                    .filter_map(|id| self.session_of(id))
                    .collect()
            },
            |session| BTreeSet::from([session.to_owned()]),
        );
        let joined = |items: Vec<&str>| {
            if items.is_empty() {
                UNKNOWN.to_owned()
            } else {
                items.join(",")
            }
        };
        let fields = [
            self.heading.as_str(),
            row,
            column,
            value,
            &joined(sessions.iter().map(String::as_str).collect()),
            &joined(evidence.iter().map(String::as_str).collect()),
        ]
        .map(fold);
        let _ = writeln!(self.cells, "{}", fields.join("\t"));
    }

    /// The two files' text.
    #[must_use]
    pub fn finish(self) -> (String, String) {
        (self.text, self.cells)
    }
}

/// The text of `row`'s key cells, as `figures.tsv` writes it, so that no two
/// keys read the same there; `-` in a table with no key column.
fn row_key(columns: &[Column], row: &TableRow) -> String {
    if !columns.iter().any(|column| column.key) {
        return UNKNOWN.to_owned();
    }
    let cells: Vec<&str> = columns
        .iter()
        .zip(&row.cells)
        .filter(|(column, _)| column.key)
        .map(|(_, cell)| cell.key.as_ref().unwrap_or(&cell.value).as_str())
        .collect();
    fold(&cells.join(" / "))
}

fn table_line(cells: impl Iterator<Item = String>) -> String {
    format!("| {} |", cells.collect::<Vec<_>>().join(" | "))
}
