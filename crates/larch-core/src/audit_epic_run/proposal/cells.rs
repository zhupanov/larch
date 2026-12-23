//! `figures.tsv`, and the figures a proposal quotes from it, each as
//! `` `<value>` (<table>; <row>; <column>) ``.

use super::markdown::{Piece, pieces, visible};
use crate::{
    audit_epic_run::{
        figures::{CELLS_FILE, page::CELLS_HEADER},
        read::costs::cell,
    },
    implement_epic::{records::named_rows, table::one_line},
};
use std::collections::{BTreeMap, BTreeSet};

/// The table whose rows the proposal answers, and its column with the state of
/// an anomaly's issue.
const ANOMALIES: &str = "Anomalies";
const STATE: &str = "State";

/// One line of the cell index.
#[derive(Clone, Debug, Eq, PartialEq)]
struct FigureCell {
    table: String,
    row: String,
    column: String,
    value: String,
    sessions: Vec<String>,
    /// The end of a quote of it, after the first parenthesis.
    place: String,
}

/// The cell index of a run directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cells {
    index: Vec<FigureCell>,
    /// The tables' names, one without a cell included.
    tables: BTreeSet<String>,
}

/// What stands in the parentheses after a value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Quote {
    /// The sessions the quoted cell rests on.
    Cell(Vec<String>),
    /// Why it can't be checked, or differs, with the sessions of a cell that
    /// was found.
    Fault(String, Vec<String>),
    /// Words that quote nothing.
    Prose,
}

/// The rows of `file`, a table of the run directory whose header is `header`.
///
/// # Errors
/// Refuses another first line, and a row with more or fewer cells.
pub fn rows(text: &str, header: &str, file: &str) -> Result<Vec<BTreeMap<String, String>>, String> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.first() != Some(&header.trim_end()) {
        return Err(format!("{file}'s first line is not its header"));
    }
    let mut bad = Vec::new();
    let rows = named_rows(&lines, &mut bad);
    if let Some(line) = bad.first() {
        return Err(format!(
            "{file} has a row that is not of its header's columns: {}",
            one_line(line)
        ));
    }
    Ok(rows)
}

/// The bytes of `text`, which starts after a parenthesis, before the one that
/// closes it; all of it when none does.
fn closed(text: &str) -> usize {
    let mut depth = 0_usize;
    for (at, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' if depth == 0 => return at,
            ')' => depth -= 1,
            _ => {}
        }
    }
    text.len()
}

impl Cells {
    /// Read the text of `figures.tsv`, and the headings of `page`, the text of
    /// `figures.md`: a table with no row has a heading there and no cell.
    ///
    /// # Errors
    /// Refuses a text `figures` did not write.
    pub fn parse(text: &str, page: &str) -> Result<Self, String> {
        let index: Vec<FigureCell> = rows(text, CELLS_HEADER, CELLS_FILE)?
            .iter()
            .map(|line| {
                let own = |name: &str| cell(line, name).to_owned();
                let [table, row, column] = ["table", "row", "column"].map(own);
                FigureCell {
                    place: format!("{table}; {row}; {column})"),
                    table,
                    row,
                    column,
                    value: own("value"),
                    sessions: own("sessions")
                        .split(',')
                        .filter(|key| *key != "-" && !key.is_empty())
                        .map(str::to_owned)
                        .collect(),
                }
            })
            .collect();
        let tables = visible(page)
            .iter()
            .filter_map(|line| line.heading())
            .map(|(_, name)| name.to_owned())
            .chain(index.iter().map(|cell| cell.table.clone()))
            .collect();
        Ok(Self { index, tables })
    }

    /// Each anomaly's row, `<session> / <anomaly>`, and its issue's state.
    pub fn anomalies(&self) -> impl Iterator<Item = (&str, &str)> {
        self.index
            .iter()
            .filter(|cell| cell.table == ANOMALIES && cell.column == STATE)
            .map(|cell| (cell.row.as_str(), cell.value.as_str()))
    }

    /// The cells whose quote `text`, after a parenthesis, starts with.
    ///
    /// A row may hold a parenthesis or a semicolon itself, so the index says
    /// where a quote ends, and the longest cell that fits is the quoted one.
    fn at(&self, text: &str) -> Vec<&FigureCell> {
        let fits = || {
            self.index
                .iter()
                .filter(|cell| text.starts_with(&cell.place))
        };
        let longest = fits().map(|cell| cell.place.len()).max();
        fits()
            .filter(|cell| Some(cell.place.len()) == longest)
            .collect()
    }

    /// Look `value` up at the place in the parentheses `after` starts with;
    /// also the text after them. `strict` says that nothing but a quoted
    /// figure may stand there.
    pub fn look_up<'a>(&self, value: &str, after: &'a str, strict: bool) -> (Quote, &'a str) {
        let Some(inner) = after.trim_start().strip_prefix('(') else {
            return (Quote::Prose, after);
        };
        let found = self.at(inner);
        if let Some(first) = found.first() {
            let rest = &inner[first.place.len()..];
            let place = &first.place[..first.place.len() - 1];
            let quote = if found.len() > 1 {
                Quote::Fault(
                    format!(
                        "`{value}` ({place}) names {} cells of {CELLS_FILE}",
                        found.len()
                    ),
                    Vec::new(),
                )
            } else if first.value == value {
                Quote::Cell(first.sessions.clone())
            } else {
                Quote::Fault(
                    format!("`{value}` ({place}) is `{}` in {CELLS_FILE}", first.value),
                    first.sessions.clone(),
                )
            };
            return (quote, rest);
        }
        let end = closed(inner);
        let (held, rest) = (&inner[..end], inner.get(end + 1..).unwrap_or(""));
        let parts: Vec<&str> = held.split(';').map(str::trim).collect();
        let quote = if let [table, row @ .., column] = &parts[..]
            && !row.is_empty()
        {
            Quote::Fault(
                format!(
                    "`{value}` ({held}) names no cell of {CELLS_FILE}: {}",
                    self.unknown(table, &row.join("; "), column)
                ),
                Vec::new(),
            )
        } else if strict || self.tables.contains(parts[0]) {
            Quote::Fault(
                format!(
                    "`{value}` ({held}) names no row and column: quote it as `<value>` (<table>; <row>; <column>)"
                ),
                Vec::new(),
            )
        } else {
            Quote::Prose
        };
        (quote, rest)
    }

    /// Which part of a place that is no cell's is unknown.
    fn unknown(&self, table: &str, row: &str, column: &str) -> String {
        let mut of_table = self.index.iter().filter(|cell| cell.table == table);
        if !self.tables.contains(table) {
            format!("no table `{table}`")
        } else if !of_table.any(|cell| cell.row == row) {
            format!("no row `{row}` in `{table}`")
        } else {
            format!("no column `{column}` in the row `{row}` of `{table}`")
        }
    }

    /// The faults of the figures `block` quotes, and how many it quotes. With
    /// `strict`, a number in backticks before a parenthesis is always one.
    pub fn quoted(&self, block: &str, strict: bool) -> (Vec<String>, usize) {
        let mut faults = Vec::new();
        let mut count = 0;
        for piece in pieces(block) {
            match piece {
                Piece::Code(value, after) => {
                    let number = strict && value.contains(|c: char| c.is_ascii_digit());
                    match self.look_up(value, after, number).0 {
                        Quote::Cell(_) => count += 1,
                        Quote::Fault(fault, _) => {
                            count += 1;
                            faults.push(fault);
                        }
                        Quote::Prose => {}
                    }
                }
                Piece::Text(text, onward) => faults.extend(self.bare(text, onward)),
            }
        }
        (faults, count)
    }

    /// The faults of the figures `text` quotes with no backticks around the
    /// value; `onward` is the block from `text` on.
    fn bare(&self, text: &str, onward: &str) -> Vec<String> {
        text.match_indices('(')
            .filter_map(|(at, _)| {
                // The value of a parenthesis that starts `text` is the code
                // span before it.
                let value = text[..at].split_whitespace().next_back()?;
                let inner = &onward[at + 1..];
                let held = &inner[..closed(inner)];
                let table = held.split(';').next().unwrap_or(held).trim();
                let number = value
                    .trim_start_matches(|c: char| !c.is_alphanumeric())
                    .starts_with(|c: char| c.is_ascii_digit());
                ((number && self.tables.contains(table)) || !self.at(inner).is_empty()).then(|| {
                    format!("{value} ({held}) is no quoted figure: put the value in backticks")
                })
            })
            .collect()
    }
}
