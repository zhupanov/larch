//! *Landings* and *Merges into the default branch* (#9229): the waits inside
//! each landing and for the landing lock, and the run's merges beside everyone
//! else's.

use super::{
    context::{OWNER, awake},
    cost::evidence as owners_costs,
    helpers::{UNKNOWN, float, hms, known, money, secs},
    page::{Cell, Column, Page, TableRow},
    run::{Row, cell},
    sentences,
    timelines::Timelines,
};
use crate::{
    audit_epic_run::read::AGENTS_FILE,
    implement_epic::{
        cost::prices::PriceTable,
        table::project_of,
        timeline::{LandingNote, Text, Waiter},
        utc_seconds,
    },
};
use std::ops::Range;

const MERGES_FILE: &str = "merges.tsv";

const LANDINGS: &str = "A landing runs from a `landing: takes the lock` note to the step's next line whose phase isn't `wait`, `pipeline`, `note` or `merged`, or to its next `takes the lock` note. So a wait after a landing's conflict counts as that landing's until the step is reviewed or agreed again. *Before the last*: the time after each of a landing's waits but its last, spent taking in a default branch that had moved. *Waited for the lock*: the seconds the `takes` and `gives up` notes name, split by who waited: the step's owner, the session agent landing a step itself, or the session agent landing a reformat step. *Given up*: the requests given up, each counted in its waiter's wait and in no landing. *The owners', priced*: the owners' wait at one request each 150 seconds, reading the owners' mean peak from the cache at the mean cache-read price of their first models, as *Context* prices its waits; the others wait outside an owner's context. It is - with no owner's wait, and when an owner's model has no price row.";
const MERGES: &str = "From the first to the last of the run's `merged` lines in each project. *Others'*: the commits on the branch's first-parent line in that span that no `merged` line of the run names; like *Branch*, - where the forge could not answer or was not asked. The two columns rest on slightly different spans at the first merge: larch logs a `merged` line after the merge, so the run's first merge counts in *The run's* though its commit usually stands just before the span, and so may another's commit between the two, which is in neither. In a project whose merges fast-forward, each commit of a PR but its head counts as another's, the run's own among them.";

/// The waiters, in the order of their columns.
const WAITERS: [Waiter; 3] = [Waiter::Owner, Waiter::Driver, Waiter::Reformat];

/// One step's landings, or all of them.
#[derive(Clone, Default)]
struct Landed {
    landings: usize,
    waits: usize,
    before_last: i64,
    /// The seconds each of [`WAITERS`] waited; `None` with no note of its.
    waited: [Option<i64>; WAITERS.len()],
    given_up: usize,
    /// The lines it was read from.
    read: Vec<usize>,
}

fn sum(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    a.into_iter().chain(b).reduce(i64::saturating_add)
}

impl Landed {
    /// The landings of the step whose lines are `step`; `None` with no lock
    /// note.
    fn of(timelines: &Timelines<'_>, step: Range<usize>) -> Option<Self> {
        let mut landed = Self::default();
        for i in step.clone() {
            let Some(Text::Landing(note)) = timelines.typed(i) else {
                continue;
            };
            let (key, seconds) = match note {
                LandingNote::Asks(_) => {
                    landed.read.push(i);
                    continue;
                }
                LandingNote::Takes { key, seconds } => {
                    landed.landing(timelines, i, step.end);
                    (key, seconds)
                }
                LandingNote::GivesUp { key, seconds, .. } => {
                    landed.given_up += 1;
                    (key, seconds)
                }
                _ => continue,
            };
            landed.read.push(i);
            for (waiter, waited) in WAITERS.iter().zip(&mut landed.waited) {
                if *waiter == key.waiter {
                    *waited = sum(*waited, Some(i64::try_from(seconds).unwrap_or(i64::MAX)));
                }
            }
        }
        (!landed.read.is_empty()).then_some(landed)
    }

    /// Count the landing that took its lock at line `takes`, its step's lines
    /// ending before `end`.
    fn landing(&mut self, timelines: &Timelines<'_>, takes: usize, end: usize) {
        let is_in = |i: usize| {
            let phase = timelines.lines[i].phase.as_str();
            ["wait", "pipeline", "note", "merged"].contains(&phase)
                && !matches!(
                    timelines.typed(i),
                    Some(Text::Landing(LandingNote::Takes { .. }))
                )
        };
        let waits: Vec<usize> = (takes + 1..end)
            .take_while(|&i| is_in(i))
            .filter(|&i| timelines.lines[i].phase == "wait")
            .collect();
        self.landings += 1;
        self.waits += waits.len();
        if let Some((_, before)) = waits.split_last() {
            for &wait in before {
                self.before_last += timelines.time(wait).unwrap_or_default();
                self.read.extend(timelines.until[wait]);
            }
        }
        self.read.extend(waits);
    }

    fn add(&mut self, other: &Self) {
        self.landings += other.landings;
        self.waits += other.waits;
        self.before_last += other.before_last;
        for (all, one) in self.waited.iter_mut().zip(other.waited) {
            *all = sum(*all, one);
        }
        self.given_up += other.given_up;
        self.read.extend(&other.read);
    }

    /// Its row, the owners' wait priced over `owners`, their cost rows.
    fn row(
        &self,
        step: &str,
        timelines: &Timelines<'_>,
        owners: &[&Row],
        prices: &PriceTable,
    ) -> TableRow {
        let cost = self.waited[0].and_then(|seconds| awake(seconds, owners, prices));
        let each = if self.landings == 0 {
            UNKNOWN.to_owned()
        } else {
            let mean = float(self.waits as u64) / float(self.landings as u64);
            format!("{mean:.1}")
        };
        let all = self.waited.into_iter().fold(None, sum);
        let mut cells = vec![
            Cell::text(step),
            Cell::text(self.landings.to_string()),
            Cell::text(self.waits.to_string()),
            Cell::text(each),
            Cell::text(hms(self.before_last)),
        ];
        cells.extend(
            std::iter::once(all)
                .chain(self.waited)
                .map(|waited| Cell::text(known(waited, hms))),
        );
        cells.push(Cell::text(self.given_up.to_string()));
        let mut evidence = timelines.evidence(self.read.iter().copied());
        let mut cells: Vec<Cell> = cells
            .into_iter()
            .map(|cell| cell.resting_on(evidence.clone()))
            .collect();
        if cost.is_some() {
            evidence.extend(owners_costs(timelines.run, owners));
        }
        cells.push(Cell::text(known(cost, money)));
        TableRow { cells, evidence }
    }
}

/// Write *Landings*.
pub(super) fn write(timelines: &Timelines<'_>, prices: &PriceTable, page: &mut Page<'_>) {
    page.heading(3, "Landings");
    let steps: Vec<(&str, Landed)> = timelines
        .steps()
        .into_iter()
        .filter_map(|step| {
            let name = timelines.lines[step.start].step.as_str();
            Some((name, Landed::of(timelines, step)?))
        })
        .collect();
    if steps.is_empty() {
        page.text(sentences::NO_LANDING);
        return;
    }
    let owners: Vec<&Row> = timelines
        .run
        .rows(AGENTS_FILE)
        .iter()
        .filter(|row| cell(row, "role") == OWNER)
        .collect();
    let row = |step: &str, landed: &Landed| landed.row(step, timelines, &owners, prices);
    let mut rows: Vec<TableRow> = steps
        .iter()
        .map(|(step, landed)| row(step, landed))
        .collect();
    if steps.len() > 1 {
        let mut all = Landed::default();
        for (_, landed) in &steps {
            all.add(landed);
        }
        rows.push(row("all", &all));
    }
    let columns: Vec<Column> = std::iter::once(Column::key("Step"))
        .chain(
            [
                "Landings",
                "Waits",
                "Waits a landing",
                "Before the last",
                "Waited for the lock",
                "The owners'",
                "The session agent's",
                "Reformat's",
                "Given up",
                "The owners', priced",
            ]
            .map(Column::new),
        )
        .collect();
    page.table(&columns, &rows);
    page.text(LANDINGS);
}

/// The run's merges into one project.
struct Merged<'a> {
    project: &'a str,
    /// Its `merged` lines.
    lines: Vec<usize>,
    first: i64,
    last: i64,
}

/// Write *Merges into the default branch*.
pub(super) fn merges(timelines: &Timelines<'_>, page: &mut Page<'_>) {
    page.heading(3, "Merges into the default branch");
    let mut projects: Vec<Merged<'_>> = Vec::new();
    for (i, line) in timelines.lines.iter().enumerate() {
        if line.phase != "merged" {
            continue;
        }
        let Some(project) = line.text.split_whitespace().find_map(project_of) else {
            continue;
        };
        if let Some(known) = projects.iter_mut().find(|known| known.project == project) {
            known.lines.push(i);
            known.first = known.first.min(line.time);
            known.last = known.last.max(line.time);
        } else {
            projects.push(Merged {
                project,
                lines: vec![i],
                first: line.time,
                last: line.time,
            });
        }
    }
    if projects.is_empty() {
        page.text(sentences::NO_MERGED);
        return;
    }
    projects.sort_by_key(|merged| merged.first);
    let rows: Vec<TableRow> = projects
        .iter()
        .map(|merged| {
            let commits: Vec<&Row> = timelines
                .run
                .rows(MERGES_FILE)
                .iter()
                .filter(|row| cell(row, "project") == merged.project)
                .collect();
            let branch = commits
                .first()
                .map(|row| cell(row, "branch"))
                .filter(|branch| *branch != "?");
            let others = commits
                .iter()
                .filter(|row| {
                    cell(row, "run") == "no"
                        && secs(cell(row, "time"))
                            .is_some_and(|time| (merged.first..=merged.last).contains(&time))
                })
                .count();
            TableRow {
                cells: vec![
                    Cell::text(merged.project),
                    Cell::text(known(branch, str::to_owned)),
                    Cell::text(utc_seconds(merged.first)),
                    Cell::text(utc_seconds(merged.last)),
                    Cell::text(hms(merged.last - merged.first)),
                    Cell::text(merged.lines.len().to_string()),
                    Cell::text(known(branch.map(|_| others), |others| others.to_string())),
                ],
                evidence: timelines.evidence(merged.lines.iter().copied()),
            }
        })
        .collect();
    let columns: Vec<Column> = std::iter::once(Column::key("Project"))
        .chain(["Branch", "From", "To", "Span", "The run's", "Others'"].map(Column::new))
        .collect();
    page.table(&columns, &rows);
    page.text(MERGES);
}
