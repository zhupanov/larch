//! What filled the owners' contexts, by source, and their long gaps, by the
//! tool call before: figures of the machine that ran the sessions, from the
//! tables `read` wrote of its transcripts. They hold names and counts, never
//! a transcript's text.

use super::{
    super::{
        cost::evidence,
        helpers::{UNKNOWN, count, float, hms, pct},
        page::{Cell, Column, Page, TableRow},
        run::{Row, Run, cell},
    },
    columns, most_first,
};
use crate::fluff_analysis::parse_ascii_digits;
use std::collections::BTreeMap;

const CONTEXTS_FILE: &str = "owner-contexts.tsv";
const GAPS_FILE: &str = "owner-gaps.tsv";

const BY_SOURCE: &str = "Owners' context by source";
const BY_CALL: &str = "Owners' gaps, by the call before";
/// The headings of the two sections.
pub(super) const TABLES: [&str; 2] = [BY_SOURCE, BY_CALL];

const SOURCES: &str = "What filled the owners' contexts, in characters, since a transcript doesn't tell tokens apart by source. *Read again* is each character times the requests its owner sent after it was added, up to the owner's next compaction or its end. The first 20 sources by *Read again* have a row each.";
const GAPS: &str = "The owners' requests sent more than 5 minutes after the request before, and those that wrote their context again, by the owner's last tool call before them. A gap's time alone doesn't show that the cache lapsed; a context written again does.";
const NO_SOURCES: &str = "The audit run was read before its reader took in the owners' transcripts: what filled their contexts is unknown.";
const GAPS_UNREAD: &str = "The audit run was read before its reader took in the owners' transcripts: their gaps are unknown.";
const NO_OWNER: &str = "None: no owner in the sessions covered.";

/// The sources that have a row of their own.
const SHOWN: usize = 20;
/// Nanoseconds in a second.
const NANOS: i128 = 1_000_000_000;
/// A request this long after the one before it is no gap; one past it is.
const GAP: i128 = 300 * NANOS;

pub(super) fn write(run: &Run, page: &mut Page<'_>) {
    let owners = Transcripts::new(run);
    page.heading(3, BY_SOURCE);
    match &owners {
        None => page.text(NO_SOURCES),
        Some(owners) => {
            if owners.can_tell(page) {
                owners.by_source(page);
            }
        }
    }
    page.heading(3, BY_CALL);
    match owners.zip(run.table(GAPS_FILE)) {
        None => page.text(GAPS_UNREAD),
        Some((owners, gaps)) => {
            if owners.can_tell(page) {
                owners.by_call(page, gaps);
            }
        }
    }
}

/// One owner of `owner-contexts.tsv`.
struct Owner<'a> {
    row: &'a Row,
    /// What filled its context; `None` when its transcript wasn't found.
    sources: Option<Vec<&'a Row>>,
}

struct Transcripts<'a> {
    run: &'a Run,
    owners: Vec<Owner<'a>>,
}

/// What one source added to contexts.
#[derive(Clone, Copy, Default)]
struct Filled {
    times: u64,
    characters: u64,
    reread: u64,
}

impl Filled {
    fn of<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Self {
        rows.into_iter().fold(Self::default(), |sum, row| {
            let and = |sum: u64, column| sum.saturating_add(count(row, column).unwrap_or_default());
            Self {
                times: and(sum.times, "times"),
                characters: and(sum.characters, "characters"),
                reread: and(sum.reread, "reread"),
            }
        })
    }

    /// Its figures, with their shares of `all`.
    fn cells(self, all: Self) -> [Cell; 5] {
        [
            self.times.to_string(),
            self.characters.to_string(),
            pct(float(self.characters), float(all.characters)),
            self.reread.to_string(),
            pct(float(self.reread), float(all.reread)),
        ]
        .map(Cell::text)
    }
}

/// A row's `kind` and `name`.
fn named(row: &Row) -> (&str, &str) {
    (cell(row, "kind"), cell(row, "name"))
}

/// The cells that tell an owner, of its row in either table.
fn told(row: &Row) -> Vec<Cell> {
    vec![
        Cell::code(cell(row, "session")),
        Cell::text(cell(row, "item")),
        Cell::text(cell(row, "description")),
    ]
}

/// `rows` by their `kind` and `name`.
fn by_name<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
) -> BTreeMap<(&'a str, &'a str), Vec<&'a Row>> {
    let mut groups: BTreeMap<_, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        groups.entry(named(row)).or_default().push(row);
    }
    groups
}

impl<'a> Transcripts<'a> {
    /// `None` when `read` wrote no table of the owners' contexts.
    fn new(run: &'a Run) -> Option<Self> {
        let same = |a: &Row, b: &Row| {
            ["session", "agent", "item", "description"]
                .iter()
                .all(|column| cell(a, column) == cell(b, column))
        };
        let mut owners: Vec<Owner<'_>> = Vec::new();
        for row in run
            .table(CONTEXTS_FILE)?
            .iter()
            .filter(|row| cell(row, "item") != UNKNOWN)
        {
            // An owner whose transcript wasn't found has one row, and one found
            // with nothing added has one of no kind.
            let source = Some(row).filter(|row| cell(row, "kind") != UNKNOWN);
            if cell(row, "transcript") != "yes" {
                owners.push(Owner { row, sources: None });
            } else if let Some(sources) = owners
                .iter_mut()
                .filter(|owner| same(owner.row, row))
                .find_map(|owner| owner.sources.as_mut())
            {
                sources.extend(source);
            } else {
                owners.push(Owner {
                    row,
                    sources: Some(source.into_iter().collect()),
                });
            }
        }
        Some(Self { run, owners })
    }

    fn read(&self) -> usize {
        self.owners
            .iter()
            .filter(|owner| owner.sources.is_some())
            .count()
    }

    /// `<read> of <n> owners' transcripts read`.
    fn how_many(&self) -> String {
        format!(
            "{} of {} owners' transcripts read",
            self.read(),
            self.owners.len()
        )
    }

    /// Whether any transcript was read; the sentence that says why not is
    /// written.
    fn can_tell(&self, page: &mut Page<'_>) -> bool {
        if self.owners.is_empty() {
            page.text(NO_OWNER);
            return false;
        }
        if self.read() == 0 {
            page.text(&format!(
                "Unknown: no owner's transcript was found on the machine that read the epic ({} owners).",
                self.owners.len()
            ));
            return false;
        }
        true
    }

    /// The section's sentence of its sums, and their cells.
    fn sums(&self, page: &mut Page<'_>, sentence: &str, sums: &[(&str, String)]) {
        page.text(&format!("{}: {sentence}.", self.how_many()));
        let every: Vec<&Row> = self.owners.iter().map(|owner| owner.row).collect();
        let found: Vec<&Row> = self
            .owners
            .iter()
            .filter(|owner| owner.sources.is_some())
            .map(|owner| owner.row)
            .collect();
        page.summary(
            "Owners",
            &self.owners.len().to_string(),
            &evidence(self.run, &every),
        );
        let rests = evidence(self.run, &found);
        page.summary("Transcripts read", &found.len().to_string(), &rests);
        for (column, value) in sums {
            page.summary(column, value, &rests);
        }
    }

    fn by_source(&self, page: &mut Page<'_>) {
        let rows: Vec<&Row> = self
            .owners
            .iter()
            .filter_map(|owner| owner.sources.as_ref())
            .flatten()
            .copied()
            .collect();
        let all = Filled::of(rows.iter().copied());
        let mut sources: Vec<_> = by_name(rows)
            .into_iter()
            .map(|(name, rows)| (name, Filled::of(rows.iter().copied()), rows))
            .collect();
        most_first(
            &mut sources,
            |(_, filled, _)| (filled.reread, filled.characters),
            |(name, ..)| *name,
        );
        let mut table: Vec<TableRow> = sources
            .iter()
            .take(SHOWN)
            .map(|((kind, name), filled, rows)| {
                let owners = self
                    .owners
                    .iter()
                    .filter_map(|owner| owner.sources.as_ref())
                    .filter(|sources| sources.iter().any(|row| named(row) == (*kind, *name)))
                    .count();
                let mut cells = vec![
                    Cell::text(*kind),
                    Cell::code(name),
                    Cell::text(owners.to_string()),
                ];
                cells.extend(filled.cells(all));
                TableRow {
                    cells,
                    evidence: evidence(self.run, rows),
                }
            })
            .collect();
        if let Some(rest) = sources.get(SHOWN..).filter(|rest| !rest.is_empty()) {
            let rows: Vec<&Row> = rest.iter().flat_map(|(.., rows)| rows).copied().collect();
            let mut cells = vec![
                Cell::text("the rest"),
                Cell::text(format!("{} more", rest.len())),
                Cell::text(UNKNOWN),
            ];
            cells.extend(Filled::of(rows.iter().copied()).cells(all));
            table.push(TableRow {
                cells,
                evidence: evidence(self.run, &rows),
            });
        }
        page.text(SOURCES);
        if !table.is_empty() {
            let share = |of: &str| Column::new("Of all").recorded_as(&format!("{of}, of all"));
            page.table(
                &[
                    Column::key("Kind"),
                    Column::key("Script, command or file"),
                    Column::new("Owners"),
                    Column::new("Times"),
                    Column::new("Characters"),
                    share("Characters"),
                    Column::new("Read again"),
                    share("Read again"),
                ],
                &table,
            );
        }
        self.sums(
            page,
            &format!("{} characters, {} read again", all.characters, all.reread),
            &[
                ("Characters", all.characters.to_string()),
                ("Read again", all.reread.to_string()),
            ],
        );
        self.each_owner(page);
    }

    fn each_owner(&self, page: &mut Page<'_>) {
        let table: Vec<TableRow> = self
            .owners
            .iter()
            .map(|owner| {
                let mut cells = told(owner.row);
                if let Some(sources) = &owner.sources {
                    let all = Filled::of(sources.iter().copied());
                    let mut largest = sources.clone();
                    most_first(
                        &mut largest,
                        |row| {
                            let filled = Filled::of([*row]);
                            (filled.reread, filled.characters)
                        },
                        |row| named(row),
                    );
                    let largest: Vec<String> = largest
                        .iter()
                        .take(3)
                        .map(|row| {
                            let (kind, name) = named(row);
                            let reread = Filled::of([*row]).reread;
                            format!("{kind} {name} {}", pct(float(reread), float(all.reread)))
                        })
                        .collect();
                    let largest: Vec<&str> = largest.iter().map(String::as_str).collect();
                    cells.extend([
                        Cell::text("found"),
                        Cell::text(all.characters.to_string()),
                        Cell::text(all.reread.to_string()),
                        if largest.is_empty() {
                            Cell::text("none")
                        } else {
                            Cell::codes(&largest)
                        },
                    ]);
                } else {
                    cells.push(Cell::text("not found"));
                    cells.extend([UNKNOWN; 3].map(Cell::text));
                }
                TableRow {
                    cells,
                    evidence: evidence(self.run, &[owner.row]),
                }
            })
            .collect();
        page.table(
            &columns(
                &["Session", "Step", "Owner"],
                &[
                    "Transcript",
                    "Characters",
                    "Read again",
                    "Its largest three",
                ],
            ),
            &table,
        );
    }

    fn by_call(&self, page: &mut Page<'_>, gaps: &[Row]) {
        let rows: Vec<&Row> = gaps
            .iter()
            .filter(|row| cell(row, "item") != UNKNOWN)
            .filter(|row| long_gap(row).is_some() || count(row, "written").is_some())
            .collect();
        if rows.is_empty() {
            page.text(&format!(
                "None: no owner's request came more than 5 minutes after its request before, or wrote its context again ({}).",
                self.how_many()
            ));
            return;
        }
        let all = Gaps::of(&rows);
        let mut groups: Vec<_> = by_name(rows.iter().copied())
            .into_iter()
            .map(|(name, rows)| (name, Gaps::of(&rows), rows))
            .collect();
        most_first(
            &mut groups,
            |(_, gaps, _)| (gaps.time, gaps.tokens),
            |(name, ..)| *name,
        );
        let table: Vec<TableRow> = groups
            .iter()
            .map(|(name, gaps, rows)| {
                let some = |count: usize, text: String| {
                    Cell::text(if count == 0 { UNKNOWN.to_owned() } else { text })
                };
                TableRow {
                    cells: vec![
                        call(*name),
                        Cell::text(gaps.long.to_string()),
                        some(gaps.long, clock(gaps.time)),
                        some(gaps.long, clock(gaps.longest)),
                        Cell::text(gaps.written.to_string()),
                        some(gaps.written, gaps.tokens.to_string()),
                    ],
                    evidence: evidence(self.run, rows),
                }
            })
            .collect();
        page.text(GAPS);
        page.table(
            &columns(
                &["The call before"],
                &[
                    "Gaps past 5 minutes",
                    "Their time",
                    "Longest",
                    "Written again",
                    "Tokens written again",
                ],
            ),
            &table,
        );
        self.sums(
            page,
            &format!(
                "{} gaps past 5 minutes, {}; {} contexts written again, {} tokens",
                all.long,
                clock(all.time),
                all.written,
                all.tokens
            ),
            &[
                ("Gaps past 5 minutes", all.long.to_string()),
                ("Their time", clock(all.time)),
                ("Written again", all.written.to_string()),
                ("Tokens written again", all.tokens.to_string()),
            ],
        );
        let table: Vec<TableRow> = rows
            .iter()
            .map(|row| {
                let mut cells = told(row);
                cells.extend([
                    Cell::text(cell(row, "time")),
                    Cell::text(nanos(cell(row, "gap")).map_or_else(|| UNKNOWN.to_owned(), clock)),
                    Cell::text(cell(row, "written")),
                    call(named(row)),
                ]);
                TableRow {
                    cells,
                    evidence: evidence(self.run, &[row]),
                }
            })
            .collect();
        page.table(
            &columns(
                &["Session", "Step", "Owner", "Request"],
                &["Gap", "Written again", "The call before"],
            ),
            &table,
        );
    }
}

/// The gaps past 5 minutes and the contexts written again of some requests.
#[derive(Default)]
struct Gaps {
    long: usize,
    /// In nanoseconds.
    time: i128,
    longest: i128,
    written: usize,
    tokens: u64,
}

impl Gaps {
    fn of(rows: &[&Row]) -> Self {
        let mut gaps = Self::default();
        for row in rows {
            if let Some(gap) = long_gap(row) {
                gaps.long += 1;
                gaps.time = gaps.time.saturating_add(gap);
                gaps.longest = gaps.longest.max(gap);
            }
            if let Some(tokens) = count(row, "written") {
                gaps.written += 1;
                gaps.tokens = gaps.tokens.saturating_add(tokens);
            }
        }
        gaps
    }
}

/// A recorded `gap`, seconds with up to nine decimals, in nanoseconds: no sum
/// of them drifts.
fn nanos(seconds: &str) -> Option<i128> {
    let (whole, part) = seconds.split_once('.').unwrap_or((seconds, "0"));
    let whole = i128::from(parse_ascii_digits::<u64>(whole)?);
    let part = i128::from(parse_ascii_digits::<u32>(&format!("{part:0<9}"))?);
    (part < NANOS).then_some(whole * NANOS + part)
}

/// A row's gap, when it is past [`GAP`].
fn long_gap(row: &Row) -> Option<i128> {
    nanos(cell(row, "gap")).filter(|gap| *gap > GAP)
}

/// Nanoseconds as whole seconds, `H:MM:SS`.
fn clock(nanos: i128) -> String {
    hms(i64::try_from(nanos / NANOS).unwrap_or(i64::MAX))
}

/// A tool call by its kind and name; `-` for no call.
fn call((kind, name): (&str, &str)) -> Cell {
    if kind == UNKNOWN {
        Cell::text(UNKNOWN)
    } else {
        Cell::code(&format!("{kind} {name}"))
    }
}
