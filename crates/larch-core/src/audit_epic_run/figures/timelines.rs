//! *Timelines*: how long each step was in each phase, how long its CI waits
//! took beside what the forge measured, and every line behind them.

use super::{
    conflicts,
    helpers::{UNKNOWN, hms, known},
    landings, listed, overtakes,
    page::{Cell, Column, Page, TableRow},
    run::{RUN_LABEL, Run, cell},
    sentences,
    timeline::{Line, Timeline, is_own_phase},
};
use crate::{
    audit_epic_run::read::{TIMELINE_FILE, evidence::block_id},
    fluff_analysis::parse_ascii_digits,
    implement_epic::{
        blocks::key_started,
        cost::prices::PriceTable,
        parse_utc,
        table::project_of,
        timeline::{PHASES_2, Text, parse},
        utc_seconds,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

const TIMING: &str = "The time after a line runs to the step's next line, whatever that is: after `start` an agent is at work, after `handback` the owner is deciding what comes next. A `wait` line is timed past the context readings logged as the wait begins, which carry the wait's time and get none of their own. A step's last line has no time. A gap between two sessions counts in the time. Times are `H:MM:SS`.";
const CELL_FORM: &str = "*After* a phase: its lines and the time after them; `<lines>, -` when none of them has a time, and - with no line of the phase. An `own <n>` line, an owner start in version 58's log, counts as `start`; any other phase is in *Each line* alone. *Agreed to merged*: from the step's last agreement (an `agreed` line, a note starting `agreed `, or an `end` starting `agreed`) to its last `merged` line after it.";
const ALL: &str = "*all*: the earliest and the latest line of any step and the time between, each phase summed over the steps, and in *Agreed to merged* the steps with one and their sum. The steps overlap, so the sums can exceed *Elapsed*.";
const WAITS: &str = "*Pipelines* are the `wait` lines, with the median and the longest of the run's own waits. *Timed by the forge* are the `pipeline` lines with the CI's URL and its duration, as the forge reported it. GitLab gives the pipeline's duration, which leaves out the queue; on GitHub it is the span from the first check's start to the last one's end. The two measure differently, so compare them within a forge only. Each line falls in the session that started last at or before it, - before any. A pipeline that grew mid-run shows as a jump from one session to the next.";

/// The columns of *Pipeline waits* after its keys.
const WAIT_COLUMNS: [&str; 6] = [
    "Pipelines",
    "Median",
    "Longest",
    "Timed by the forge",
    "Median, the forge's",
    "Longest, the forge's",
];

/// Write the section. `beside` is the other epic's run, whose lock requests
/// *Overtakes* sets beside this one's.
pub fn write(run: &Run, beside: Option<&Run>, prices: &PriceTable, page: &mut Page<'_>) {
    page.heading(2, "Timelines");
    let has_step = run
        .whole(TIMELINE_FILE)
        .iter()
        .any(|row| cell(row, "label") != RUN_LABEL);
    let timelines = Timelines::new(run, Timeline::sorted(run));
    let beside = beside.map(|other| Timelines::new(other, Timeline::sorted(other)));
    if timelines.lines.is_empty() {
        if has_step {
            page.text(&sentences::no_selected_step(&listed(&run.sessions(), "")));
        } else {
            page.text(sentences::NO_TIMELINE);
        }
        if beside.is_some() {
            overtakes::write(&timelines, beside.as_ref(), page);
        }
        return;
    }
    timelines.by_step(page);
    landings::write(&timelines, prices, page);
    conflicts::write(&timelines, page);
    overtakes::write(&timelines, beside.as_ref(), page);
    landings::merges(&timelines, page);
    // A session can wait on a step none of its agents was charged to.
    Timelines::new(run, Timeline::whole(run)).pipeline_waits(page);
    timelines.each_line(page);
}

/// The steps' lines, and the time after each.
pub(super) struct Timelines<'a> {
    pub(super) run: &'a Run,
    pub(super) lines: Vec<Line>,
    /// For each line, the line its time runs to.
    pub(super) until: Vec<Option<usize>>,
}

/// The lines of one phase, and the time after those that have one.
#[derive(Clone, Copy, Default)]
struct Spent {
    lines: usize,
    time: Option<i64>,
}

impl Spent {
    fn add(&mut self, other: Self) {
        self.lines += other.lines;
        self.time = self.time.into_iter().chain(other.time).reduce(|a, b| a + b);
    }

    fn cell(self) -> Cell {
        Cell::text(if self.lines == 0 {
            UNKNOWN.to_owned()
        } else {
            format!("{}, {}", self.lines, known(self.time, hms))
        })
    }
}

/// The phase whose column counts `line`.
fn phase(line: &Line) -> &str {
    if is_own_phase(&line.phase) {
        "start"
    } else {
        &line.phase
    }
}

fn is_agreement(line: &Line) -> bool {
    match line.phase.as_str() {
        "agreed" => true,
        "note" => line.text.starts_with("agreed "),
        "end" => line.text.starts_with("agreed"),
        _ => false,
    }
}

/// A CI wait, or a pipeline the forge timed.
struct Timed<'a> {
    /// `-` for a wait that names no PR it waits on.
    project: &'a str,
    /// The session it fell in, by its place in the start order.
    session: Option<usize>,
    by_forge: bool,
    seconds: Option<i64>,
    /// The lines it was read from.
    read: Vec<usize>,
}

/// The project whose CI is at `url`: a GitLab pipeline's, or on GitHub that of
/// a workflow run, or of the PR, which is the URL `ci-wait` prints there.
fn ci_project(url: &str) -> Option<&str> {
    let (_, path) = url.split_once("://")?.1.split_once('/')?;
    let is_number = |text: &str| parse_ascii_digits::<u64>(text).is_some();
    if let Some((project, id)) = path.split_once("/-/pipelines/") {
        return (project.contains('/') && is_number(id)).then_some(project);
    }
    let (owner, rest) = path.split_once('/')?;
    let (repo, rest) = rest.split_once('/')?;
    let id = rest
        .strip_prefix("actions/runs/")
        .map(|run| run.split('/').next().unwrap_or_default())
        .or_else(|| rest.strip_prefix("pull/"))?;
    let project = &path[..owner.len() + 1 + repo.len()];
    (!owner.is_empty() && !repo.is_empty() && is_number(id)).then_some(project)
}

/// The project of the PR a `wait` text waits on, which stands at its start or,
/// in version 58's form, right after `CI on `. Any other reference is not the
/// PR's: a wait on the landing lock names the holder's epic.
fn wait_project(text: &str) -> Option<&str> {
    let after = text.split_once("CI on ").map(|(_, after)| after);
    std::iter::once(text)
        .chain(after)
        .find_map(|text| project_of(text.split_whitespace().next()?))
}

/// The project and the seconds of a `pipeline` text's `<url> <seconds>`.
fn forge_time(text: &str) -> Option<(&str, i64)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words
        .windows(2)
        .find_map(|pair| Some((ci_project(pair[0])?, parse_ascii_digits(pair[1])?)))
}

/// The median, of an even count the whole part of the middle two's mean.
fn median(mut times: Vec<i64>) -> Option<i64> {
    times.sort_unstable();
    let middle = times.len() / 2;
    let upper = *times.get(middle)?;
    Some(if times.len().is_multiple_of(2) {
        i64::midpoint(times[middle - 1], upper)
    } else {
        upper
    })
}

impl<'a> Timelines<'a> {
    fn new(run: &'a Run, timeline: Timeline) -> Self {
        Self {
            run,
            until: timeline.until(),
            lines: timeline.lines,
        }
    }

    /// The time after line `i`.
    pub(super) fn time(&self, i: usize) -> Option<i64> {
        self.until[i].map(|next| self.lines[next].time - self.lines[i].time)
    }

    /// The timeline comments that hold the lines of `read`.
    pub(super) fn evidence(&self, read: impl IntoIterator<Item = usize>) -> Vec<String> {
        let sessions: BTreeSet<&str> = read
            .into_iter()
            .map(|i| self.lines[i].session.as_str())
            .collect();
        sessions
            .into_iter()
            .map(|session| block_id("timeline", session))
            .filter(|id| self.run.has_evidence(id))
            .collect()
    }

    /// The typed text of line `i`; `None` for free text, and for a text that
    /// breaks its form, as version 58's do.
    pub(super) fn typed(&self, i: usize) -> Option<Text> {
        let line = &self.lines[i];
        parse(&line.phase, &line.text).ok().flatten()
    }

    /// Each step's lines, in the timeline's order.
    pub(super) fn steps(&self) -> Vec<Range<usize>> {
        let mut start = 0;
        self.lines
            .chunk_by(|a, b| a.step == b.step)
            .map(|lines| {
                let range = start..start + lines.len();
                start = range.end;
                range
            })
            .collect()
    }

    fn agreed_to_merged(&self, step: Range<usize>) -> Option<i64> {
        let agreed = step.clone().rfind(|&i| is_agreement(&self.lines[i]))?;
        let merged = (agreed..step.end).rfind(|&i| self.lines[i].phase == "merged")?;
        Some(self.lines[merged].time - self.lines[agreed].time)
    }

    fn by_step(&self, page: &mut Page<'_>) {
        page.heading(3, "By step");
        page.text(TIMING);
        let row = |step: &str, times: [i64; 2], spent: &[Spent], landed: String, read| {
            let [first, last] = times;
            let mut cells = vec![
                Cell::text(step),
                Cell::text(utc_seconds(first)),
                Cell::text(utc_seconds(last)),
                Cell::text(hms(last - first)),
            ];
            cells.extend(spent.iter().map(|spent| spent.cell()));
            cells.push(Cell::text(landed));
            TableRow {
                cells,
                evidence: self.evidence(read),
            }
        };
        let steps = self.steps();
        let mut rows = Vec::new();
        let mut all = [Spent::default(); PHASES_2.len()];
        let mut landings = Vec::new();
        for step in steps.clone() {
            let lines = &self.lines[step.clone()];
            let mut spent = [Spent::default(); PHASES_2.len()];
            for (i, line) in step.clone().zip(lines) {
                if let Some(column) = PHASES_2.iter().position(|name| *name == phase(line)) {
                    let one = Spent {
                        lines: 1,
                        time: self.time(i),
                    };
                    spent[column].add(one);
                    all[column].add(one);
                }
            }
            let landing = self.agreed_to_merged(step.clone());
            landings.extend(landing);
            let times = [lines[0].time, lines[lines.len() - 1].time];
            rows.push(row(
                &lines[0].step,
                times,
                &spent,
                known(landing, hms),
                step,
            ));
        }
        let times = self.lines.iter().map(|line| line.time);
        if let (true, Some(first), Some(last)) = (steps.len() > 1, times.clone().min(), times.max())
        {
            let landed = if landings.is_empty() {
                UNKNOWN.to_owned()
            } else {
                format!("{}, {}", landings.len(), hms(landings.iter().sum()))
            };
            rows.push(row("all", [first, last], &all, landed, 0..self.lines.len()));
        }
        let columns: Vec<Column> = std::iter::once(Column::key("Step"))
            .chain(["First", "Last", "Elapsed"].map(Column::new))
            .chain(PHASES_2.map(|phase| Column::new(&format!("After {phase}"))))
            .chain([Column::new("Agreed to merged")])
            .collect();
        page.table(&columns, &rows);
        if steps.len() > 1 {
            page.text(&format!("{CELL_FORM} {ALL}"));
        } else {
            page.text(CELL_FORM);
        }
    }

    /// The wait lines and the pipeline lines the forge timed, each placed
    /// among `starts`, the epic's sessions by when they started.
    fn timed(&self, starts: &[(i64, &str)]) -> Vec<Timed<'_>> {
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                let by_forge = line.phase == "pipeline";
                let (project, seconds, read) = if by_forge {
                    let (project, seconds) = forge_time(&line.text)?;
                    (project, Some(seconds), vec![i])
                } else if line.phase == "wait" {
                    let read = std::iter::once(i).chain(self.until[i]).collect();
                    (
                        wait_project(&line.text).unwrap_or(UNKNOWN),
                        self.time(i),
                        read,
                    )
                } else {
                    return None;
                };
                Some(Timed {
                    project,
                    session: starts.iter().rposition(|(start, _)| *start <= line.time),
                    by_forge,
                    seconds,
                    read,
                })
            })
            .collect()
    }

    fn pipeline_waits(&self, page: &mut Page<'_>) {
        page.heading(3, "Pipeline waits");
        if !self.lines.iter().any(|line| line.phase == "wait") {
            page.text(sentences::NO_WAITS);
            return;
        }
        // Every session's, so that no selection moves a line to another one.
        let mut starts: Vec<(i64, &str)> = self
            .run
            .epic_sessions
            .iter()
            .filter_map(|key| Some((parse_utc(&key_started(key)?)?, key.as_str())))
            .collect();
        starts.sort_unstable();
        let mut waits = self.timed(&starts);
        let found = waits.len();
        if self.run.selected {
            let covered = self.run.sessions();
            waits.retain(|one| {
                one.session
                    .is_some_and(|session| covered.iter().any(|key| key == starts[session].1))
            });
        }
        if waits.is_empty() {
            page.text(&sentences::no_covered_wait(found));
            return;
        }
        let mut projects: Vec<&str> = Vec::new();
        let mut groups: BTreeMap<(usize, Option<usize>), Vec<&Timed<'_>>> = BTreeMap::new();
        for one in &waits {
            let project = projects
                .iter()
                .position(|project| *project == one.project)
                .unwrap_or_else(|| {
                    projects.push(one.project);
                    projects.len() - 1
                });
            groups.entry((project, one.session)).or_default().push(one);
        }
        let rows: Vec<TableRow> = groups
            .into_iter()
            .map(|((project, session), group)| {
                let mut cells = vec![
                    Cell::text(projects[project]),
                    Cell::code(session.map_or(UNKNOWN, |session| starts[session].1)),
                ];
                for by_forge in [false, true] {
                    let own = group.iter().filter(|one| one.by_forge == by_forge);
                    let times: Vec<i64> = own.clone().filter_map(|one| one.seconds).collect();
                    let longest = times.iter().max().copied();
                    cells.push(Cell::text(own.count().to_string()));
                    cells.extend([median(times), longest].map(|time| Cell::text(known(time, hms))));
                }
                TableRow {
                    cells,
                    evidence: self.evidence(group.iter().flat_map(|one| one.read.clone())),
                }
            })
            .collect();
        let columns: Vec<Column> = ["Project", "Session"]
            .map(Column::key)
            .into_iter()
            .chain(WAIT_COLUMNS.map(Column::new))
            .collect();
        page.table(&columns, &rows);
        page.text(WAITS);
    }

    fn each_line(&self, page: &mut Page<'_>) {
        page.heading(3, "Each line");
        let rows: Vec<TableRow> = self
            .lines
            .iter()
            .enumerate()
            .map(|(i, line)| TableRow {
                cells: vec![
                    Cell::text(&line.step),
                    Cell::text(utc_seconds(line.time)),
                    Cell::text(&line.phase),
                    Cell::text(known(self.time(i), hms)),
                    Cell::text(&line.text),
                ],
                evidence: self.evidence(std::iter::once(i).chain(self.until[i])),
            })
            .collect();
        page.table(
            &[
                Column::key("Step"),
                Column::key("Time"),
                Column::key("Phase"),
                Column::new("Until the next"),
                Column::new("Text"),
            ],
            &rows,
        );
    }
}
