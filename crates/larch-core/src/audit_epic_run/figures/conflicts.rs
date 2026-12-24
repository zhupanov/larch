//! *Conflicts at landing* (#9229): each conflict a landing ended in, its paths
//! and who resolved it.

use super::{
    cost,
    helpers::{UNKNOWN, hms, known, money},
    page::{Cell, Column, Page, TableRow},
    run::{Row, cell},
    sentences,
    timelines::Timelines,
};
use crate::{
    audit_epic_run::read::AGENTS_FILE,
    fluff_analysis::parse_ascii_digits,
    implement_epic::{
        brief::Role,
        conflict_round::ConflictNote,
        table::project_of,
        timeline::{LandingNote, RowsNote, Start, Text, is_full_sha},
        utc_seconds,
    },
};
use std::ops::Range;

/// A figure of a conflict that no line tells.
const UNTOLD: &str = "unknown";

const CONFLICTS: &str = "A row for each `landing: ends conflict` note, up to the step's next `wait` or `merged` line of the same PR, or its next such note. *Paths*: what the last `rows:` note by then merged and left; with none, the paths the PR's `conflict` note names. *Resolved by*: `rows` is `larch implement-epic rows`, and `git` a merge with nothing left to resolve; both cost nothing. A fixer counts when it was started before the check after agreement, and its *Dollars* are the cost rows of its description, however it ended.";

/// How a fixer ended, the one that tells most of a conflict first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Ended {
    Fixed,
    FixedNone,
    NoFile,
    Nothing,
}

/// A fixer started on a conflict.
struct Fixer {
    /// Its `start` line's text, which is its description.
    name: String,
    ended: Ended,
    /// Its `start` line and its hand-back's.
    read: Vec<usize>,
}

impl Fixer {
    /// It as the one who resolved the conflict, or why it is not.
    fn shown(&self) -> Cell {
        let (before, after) = match self.ended {
            Ended::Fixed => ("", ""),
            Ended::FixedNone => ("unknown: ", " fixed none"),
            Ended::NoFile => ("unknown: ", " ended with no file"),
            Ended::Nothing => ("unknown: ", " handed back nothing"),
        };
        Cell::text(format!("{before}fixer "))
            .and(&Cell::code(&self.name))
            .then(after)
    }
}

/// How the fixer of round `number` ended, by its hand-back `text`, which tells
/// what it fixed only in the whole form; `None` for another line.
fn handed_back(text: &str, number: u32) -> Option<Ended> {
    let rest = text.strip_prefix("fix ")?;
    let round = rest.split([' ', ':']).next()?;
    if parse_ascii_digits::<u32>(round) != Some(number) {
        return None;
    }
    let words: Vec<&str> = rest.split(' ').collect();
    let count = |word: &str| parse_ascii_digits::<u64>(word);
    let fixed = match words.as_slice() {
        [
            own,
            heads,
            "fixed",
            fixed,
            "disputed",
            disputed,
            "later",
            later,
        ] if *own == round
            && heads
                .split(',')
                .all(|head| head == UNKNOWN || is_full_sha(head))
            && count(disputed).is_some()
            && count(later).is_some() =>
        {
            count(fixed)
        }
        _ => None,
    };
    Some(match fixed {
        None => Ended::NoFile,
        Some(0) => Ended::FixedNone,
        Some(_) => Ended::Fixed,
    })
}

/// Whether the PR `pr` is a word of `text`.
fn names(text: &str, pr: &str) -> bool {
    text.split_whitespace()
        .any(|word| word == pr && project_of(word).is_some())
}

/// One conflict: its note's line, and what followed it.
struct Conflict<'a> {
    timelines: &'a Timelines<'a>,
    at: usize,
    pr: String,
    why: String,
    /// The line that ends its span, and whether that is a wait or a merge.
    end: Option<(usize, bool)>,
    /// The span's last `rows:` note, and its line.
    rows: Option<(usize, RowsNote)>,
    /// The span's last `conflict` note of the PR, and its line.
    note: Option<(usize, ConflictNote)>,
    fixer: Option<Fixer>,
}

impl<'a> Conflict<'a> {
    /// The conflict of `pr` noted at line `at` of the step whose lines end
    /// before `end`.
    fn new(timelines: &'a Timelines<'a>, at: usize, end: usize, pr: String, why: String) -> Self {
        let ended = (at + 1..end).find_map(|i| {
            let line = &timelines.lines[i];
            let is_ci = ["wait", "merged"].contains(&line.phase.as_str()) && names(&line.text, &pr);
            let is_next = matches!(
                timelines.typed(i),
                Some(Text::Landing(LandingNote::Conflict { .. }))
            );
            (is_ci || is_next).then_some((i, is_ci))
        });
        let span = at + 1..ended.map_or(end, |(i, _)| i);
        let rows = span.clone().rev().find_map(|i| match timelines.typed(i) {
            Some(Text::Rows(note)) => Some((i, note)),
            _ => None,
        });
        let note = span.clone().rev().find_map(|i| match timelines.typed(i) {
            Some(Text::Conflict(note)) if note.pr == pr => Some((i, note)),
            _ => None,
        });
        Self {
            timelines,
            at,
            pr,
            why,
            end: ended,
            rows,
            note,
            fixer: fixer(timelines, span, end),
        }
    }

    /// The paths merged and left; `None` when no note tells them.
    fn paths(&self) -> Option<(&[String], &[String])> {
        self.rows
            .as_ref()
            .map(|(_, rows)| (rows.merged.as_slice(), rows.conflicts.as_slice()))
            .or_else(|| Some((&[], self.note.as_ref()?.1.paths.as_slice())))
    }

    fn paths_cell(&self) -> Cell {
        let Some((merged, left)) = self.paths() else {
            return Cell::text(UNTOLD);
        };
        Cell::text("merged: ")
            .and(&listed(merged))
            .then("; left: ")
            .and(&listed(left))
    }

    /// Who resolved it, and whether that cost nothing.
    fn resolver(&self) -> (Cell, bool) {
        let note = self.note.as_ref().map(|(_, note)| note);
        match &self.rows {
            Some((_, rows)) if rows.conflicts.is_empty() => return (Cell::text("rows"), true),
            None if note.is_some_and(|note| note.clean) => return (Cell::text("git"), true),
            _ => {}
        }
        if !self.end.is_some_and(|(_, is_ci)| is_ci) {
            return (Cell::text("unknown: no wait or merge after it"), false);
        }
        let who = match &self.fixer {
            Some(fixer) => fixer.shown(),
            None if self.paths().is_some() => Cell::text("the owner, in line"),
            None => Cell::text(UNTOLD),
        };
        (who, false)
    }

    fn row(&self) -> TableRow {
        let line = &self.timelines.lines[self.at];
        let run = self.timelines.run;
        let (who, is_free) = self.resolver();
        let paid: Vec<&Row> = self
            .fixer
            .iter()
            .filter(|_| !is_free)
            .flat_map(|fixer| {
                run.rows(AGENTS_FILE)
                    .iter()
                    .filter(|row| cell(row, "description") == fixer.name)
            })
            .collect();
        let dollars = if is_free {
            money(0.0)
        } else {
            cost::spent(&paid).map_or_else(|| UNTOLD.to_owned(), |_| cost::paid(&paid))
        };
        let end = self.end.map(|(i, _)| i);
        let read = [Some(self.at), end]
            .into_iter()
            .chain([
                self.rows.as_ref().map(|(i, _)| *i),
                self.note.as_ref().map(|(i, _)| *i),
            ])
            .flatten()
            .chain(self.fixer.iter().flat_map(|fixer| fixer.read.clone()));
        let mut evidence = self.timelines.evidence(read);
        evidence.extend(cost::evidence(run, &paid));
        TableRow {
            cells: vec![
                Cell::text(&line.step),
                Cell::text(utc_seconds(line.time)),
                Cell::text(&self.pr),
                Cell::text(&self.why),
                self.paths_cell(),
                who,
                Cell::text(dollars),
                Cell::text(known(end, |end| {
                    hms(self.timelines.lines[end].time - line.time)
                })),
            ],
            evidence,
        }
    }
}

/// `paths` as code spans, `-` for none.
fn listed(paths: &[String]) -> Cell {
    if paths.is_empty() {
        return Cell::text(UNKNOWN);
    }
    Cell::codes(&paths.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Of the fixers started in `span` before the check after agreement, the one
/// that tells most, the earliest of equals. Its step's lines end before `end`.
fn fixer(timelines: &Timelines<'_>, span: Range<usize>, end: usize) -> Option<Fixer> {
    span.take_while(|&i| {
        timelines.lines[i].phase != "review"
            && !matches!(timelines.typed(i), Some(Text::Checked(_)))
    })
    .filter_map(|i| match timelines.typed(i) {
        Some(Text::Start(start)) if start.role == Role::Fixer => Some((i, start)),
        _ => None,
    })
    .map(|(i, Start { number, .. })| {
        let name = &timelines.lines[i].text;
        // A successor is started with the same description.
        let back = timelines.lines[..end]
            .iter()
            .enumerate()
            .skip(i + 1)
            .take_while(|(_, line)| line.phase != "start" || line.text != *name)
            .filter(|(_, line)| line.phase == "handback")
            .find_map(|(back, line)| Some((back, handed_back(&line.text, number)?)));
        Fixer {
            name: name.clone(),
            ended: back.map_or(Ended::Nothing, |(_, ended)| ended),
            read: std::iter::once(i)
                .chain(back.map(|(back, _)| back))
                .collect(),
        }
    })
    .min_by_key(|fixer| fixer.ended)
}

/// Write the section.
pub(super) fn write(timelines: &Timelines<'_>, page: &mut Page<'_>) {
    page.heading(3, "Conflicts at landing");
    let mut conflicts = Vec::new();
    let mut unnoted = Vec::new();
    for step in timelines.steps() {
        let before = conflicts.len();
        for i in step.clone() {
            match timelines.typed(i) {
                Some(Text::Landing(LandingNote::Conflict { pr, why })) => {
                    conflicts.push(Conflict::new(timelines, i, step.end, pr, why));
                }
                Some(Text::Own(own)) if own.why() == "conflict" && conflicts.len() == before => {
                    unnoted.push(i);
                }
                _ => {}
            }
        }
    }
    if conflicts.is_empty() {
        page.text(sentences::NO_CONFLICT);
    } else {
        let columns: Vec<Column> = ["Step", "At"]
            .map(Column::key)
            .into_iter()
            .chain(
                [
                    "PR",
                    "Why",
                    "Paths",
                    "Resolved by",
                    "Dollars",
                    "Until the next",
                ]
                .map(Column::new),
            )
            .collect();
        let rows: Vec<TableRow> = conflicts.iter().map(Conflict::row).collect();
        page.table(&columns, &rows);
        page.text(CONFLICTS);
        by_path(timelines, &conflicts, page);
    }
    if !unnoted.is_empty() {
        let mut steps: Vec<&str> = unnoted
            .iter()
            .map(|&i| timelines.lines[i].step.as_str())
            .collect();
        steps.dedup();
        let owners = unnoted.len().to_string();
        page.text(&format!(
            "Besides them, {owners} owners were started for a conflict with no note of it before them: {}; their paths, who resolved them and at what cost unknown.",
            steps.join(", ")
        ));
        page.summary(
            "Owners started for a conflict not noted",
            &owners,
            &timelines.evidence(unnoted),
        );
    }
}

/// How often one path conflicted, and what `rows` made of it.
struct ByPath<'a> {
    path: &'a str,
    merged: usize,
    left: usize,
    read: Vec<usize>,
}

/// The paths the conflicts' `rows:` notes name, in their order; nothing when
/// none names one.
fn by_path(timelines: &Timelines<'_>, conflicts: &[Conflict<'_>], page: &mut Page<'_>) {
    let mut paths: Vec<ByPath<'_>> = Vec::new();
    for (i, rows) in conflicts
        .iter()
        .filter_map(|conflict| conflict.rows.as_ref())
    {
        for (named, is_merged) in [(&rows.conflicts, false), (&rows.merged, true)] {
            for path in named {
                let at = paths
                    .iter()
                    .position(|seen| seen.path == path)
                    .unwrap_or_else(|| {
                        paths.push(ByPath {
                            path,
                            merged: 0,
                            left: 0,
                            read: Vec::new(),
                        });
                        paths.len() - 1
                    });
                let seen = &mut paths[at];
                seen.merged += usize::from(is_merged);
                seen.left += usize::from(!is_merged);
                seen.read.push(*i);
            }
        }
    }
    if paths.is_empty() {
        return;
    }
    let rows: Vec<TableRow> = paths
        .iter()
        .map(|seen| TableRow {
            cells: vec![
                Cell::codes(&[seen.path]),
                Cell::text((seen.merged + seen.left).to_string()),
                Cell::text(seen.merged.to_string()),
                Cell::text(seen.left.to_string()),
            ],
            evidence: timelines.evidence(seen.read.iter().copied()),
        })
        .collect();
    page.table(
        &[
            Column::key("Path"),
            Column::new("Conflicts"),
            Column::new("Merged by rows"),
            Column::new("Left"),
        ],
        &rows,
    );
    let untold = conflicts
        .iter()
        .filter(|conflict| conflict.rows.is_none())
        .map(|conflict| conflict.at);
    let count = untold.clone().count().to_string();
    page.text(&format!(
        "By path: the conflicts whose last `rows:` note names the path; {count} of the {} conflicts with no rows note, their paths unknown. A path that a `conflict` note alone names is in *Paths* and not here.",
        conflicts.len()
    ));
    page.summary(
        "Conflicts with no rows note",
        &count,
        &timelines.evidence(untold),
    );
}

#[cfg(test)]
mod tests {
    use super::{Ended, handed_back, names};

    #[test]
    fn a_hand_back_is_its_rounds_fixers_and_tells_what_it_fixed() {
        let head = "1".repeat(40);
        let fixed = format!("fix 3 {head},- fixed 2 disputed 0 later 1");
        assert_eq!(handed_back(&fixed, 3), Some(Ended::Fixed));
        assert_eq!(handed_back(&fixed, 30), None);
        let none = fixed.replace("fixed 2", "fixed 0");
        assert_eq!(handed_back(&none, 3), Some(Ended::FixedNone));
        for ended in [
            "fix 3: ended with no file",
            "fix 3 attempt 1: ended with no file",
            "fix 3 -",
        ] {
            assert_eq!(handed_back(ended, 3), Some(Ended::NoFile), "{ended}");
        }
        assert_eq!(handed_back("own 3: more", 3), None);
    }

    #[test]
    fn a_hand_back_out_of_its_form_is_no_file() {
        let head = "1".repeat(40);
        let short = &head[1..];
        for ended in [
            "fix 3 invalid fixed 1 disputed bad later bad".to_owned(),
            format!("fix 3 {short} fixed 1 disputed 0 later 0"),
            format!("fix 3 {head}, fixed 1 disputed 0 later 0"),
            format!("fix 3: {head} fixed 1 disputed 0 later 0"),
            format!("fix 3 {head} fixed bad disputed 0 later 0"),
            format!("fix 3 {head} fixed 1 disputed bad later 0"),
            format!("fix 3 {head} fixed 1 disputed 0 later bad"),
        ] {
            assert_eq!(handed_back(&ended, 3), Some(Ended::NoFile), "{ended}");
        }
    }

    #[test]
    fn a_pr_is_named_as_a_whole_word() {
        assert!(names("CI on acme/app#4 abc1234", "acme/app#4"));
        assert!(names("acme/sub/app!4 abc1234", "acme/sub/app!4"));
        assert!(!names("acme/app#41 abc1234", "acme/app#4"));
        assert!(!names("acme/app!4 abc1234", "acme/app#4"));
    }
}
