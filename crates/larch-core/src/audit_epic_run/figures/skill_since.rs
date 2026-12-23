//! *Skill since*: the skill each session ran beside the upstream repository's
//! head at its start, and the commits to the skill since, each marked against
//! the anomalies by `read`.

use super::{
    anomalies::state,
    helpers::{UNKNOWN, known, secs},
    page::{Cell, Column, Page, TableRow},
    run::{Row, Run, cell},
    sentences,
};
use crate::{
    audit_epic_run::read::{
        SESSIONS_FILE,
        evidence::anomaly_id,
        skill_part::{EXPLICIT_FIX, WORTH_A_LOOK},
    },
    implement_epic::utc_seconds,
};
use std::collections::{BTreeMap, BTreeSet};

/// What upstream could not answer.
const UNREAD: &str = "?";
/// As much of a commit's id as a table shows.
const SHORT: usize = 8;

const RAN: &str = "*Source commit*: the commit the session's release was cut from. *Upstream at its start*: the default branch's head then, `same` where it is the source commit. *Commits it lacked*: the later commits below that upstream had by the session's start and its release did not; - where either time is unknown or upstream couldn't answer.";
const LATER: &str = "The default branch's commits to /implement-epic's paths since the earliest release the sessions covered ran, or the start of one whose release is unknown. *Explicit fix*: it closes an anomaly's issue, or an issue whose text closes one. *Worth a look*: short of that, it or an issue it names names this epic or an anomaly's issue. A fix that names its failure in words alone is no explicit fix, so read those worth a look for it.";
const ISSUES: &str = "A commit whose issue is still open is likely a partial fix.";

/// Write the section.
pub fn write(run: &Run, page: &mut Page<'_>) {
    page.heading(2, "Skill since");
    if run.rows(SESSIONS_FILE).is_empty() {
        page.text(sentences::NO_SESSIONS);
        return;
    }
    let starts: BTreeMap<&str, i64> = run
        .starts()
        .into_iter()
        .map(|(start, session)| (session, start))
        .collect();
    let read = Later::of(run);
    ran(run, &starts, &read, page);
    let covered = read.covered(run, &starts);
    later(&covered, page);
    issues(run, &covered, page);
}

/// A later commit, with the mark the sessions covered give it.
struct Commit<'a> {
    row: &'a Row,
    time: Option<i64>,
    mark: &'a str,
    why: String,
    /// The anomalies the mark rests on.
    rests: Vec<String>,
    /// The anomalies all of *Why* rests on.
    named: Vec<String>,
}

impl<'a> Commit<'a> {
    fn of(run: &Run, row: &'a Row, marks: Option<&'a [Row]>) -> Self {
        let sessions = run.sessions();
        let own: Vec<&Row> = marks
            .unwrap_or_default()
            .iter()
            .filter(|piece| cell(piece, "commit") == cell(row, "commit"))
            .filter(|piece| {
                let session = cell(piece, "session");
                session == UNKNOWN || sessions.iter().any(|one| one == session)
            })
            .collect();
        let (mark, why) = if !run.selected {
            (cell(row, "mark"), cell(row, "why").to_owned())
        } else if marks.is_none() {
            (UNREAD, sentences::NO_MARK_EVIDENCE.to_owned())
        } else {
            // `read` writes the pieces of an explicit fix first.
            let mark = own.first().map_or(UNKNOWN, |piece| cell(piece, "mark"));
            (mark, why(&own))
        };
        let ids = |mark: Option<&str>| {
            let mut ids: Vec<String> = Vec::new();
            for piece in &own {
                let session = cell(piece, "session");
                let id = anomaly_id(session, cell(piece, "anomaly"));
                let of_mark = mark.is_none_or(|mark| cell(piece, "mark") == mark);
                if session != UNKNOWN && of_mark && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        };
        Self {
            row,
            time: secs(cell(row, "time")),
            mark,
            why,
            rests: ids(Some(mark)),
            named: ids(None),
        }
    }

    fn id(&self) -> &'a str {
        cell(self.row, "commit")
    }

    /// The issues in `column`.
    fn issues(&self, column: &str) -> Vec<&'a str> {
        let listed = cell(self.row, column);
        listed
            .split(',')
            .filter(|issue| !["", UNKNOWN].contains(issue))
            .collect()
    }
}

/// The evidence of a mark as `read` writes it: each key with its anomalies.
fn why(pieces: &[&Row]) -> String {
    let mut keys: Vec<(&str, Vec<String>)> = Vec::new();
    for piece in pieces {
        let key = cell(piece, "key");
        if keys.last().is_none_or(|(last, _)| *last != key) {
            keys.push((key, Vec::new()));
        }
        let session = cell(piece, "session");
        if let Some((_, named)) = keys.last_mut().filter(|_| session != UNKNOWN) {
            named.push(format!("{session} {}", cell(piece, "anomaly")));
        }
    }
    let keys: Vec<String> = keys
        .into_iter()
        .map(|(key, named)| {
            if named.is_empty() {
                key.to_owned()
            } else {
                format!("{key}: {}", named.join(", "))
            }
        })
        .collect();
    if keys.is_empty() {
        UNKNOWN.to_owned()
    } else {
        keys.join("; ")
    }
}

/// The later commits, or the sentence that says why they are unknown.
enum Later<'a> {
    Unknown(&'static str),
    Read(Vec<Commit<'a>>),
}

impl<'a> Later<'a> {
    fn of(run: &'a Run) -> Self {
        let Some(rows) = run.table("skill-commits.tsv") else {
            return Self::Unknown(sentences::NO_COMMITS_TABLE);
        };
        if rows.iter().any(|row| cell(row, "commit") == UNREAD) {
            return Self::Unknown(sentences::COMMITS_UNREAD);
        }
        let marks = run.table("skill-marks.tsv");
        Self::Read(rows.iter().map(|row| Commit::of(run, row, marks)).collect())
    }

    /// Those after the earliest baseline of the sessions covered: each one's
    /// source commit, or its start where that commit's time is unknown.
    fn covered(self, run: &Run, starts: &BTreeMap<&str, i64>) -> Self {
        let Self::Read(mut commits) = self else {
            return self;
        };
        let baseline = run
            .rows("skills.tsv")
            .iter()
            .filter_map(|row| {
                secs(cell(row, "source_time")).or_else(|| starts.get(cell(row, "session")).copied())
            })
            .min();
        commits.retain(|commit| {
            let times = commit.time.zip(baseline);
            times.is_none_or(|(time, baseline)| time > baseline)
        });
        Self::Read(commits)
    }

    /// How many of them a session lacked that started at `start` with a skill
    /// as old as `source`.
    fn lacked(&self, source: Option<i64>, start: Option<i64>) -> Option<usize> {
        let Self::Read(commits) = self else {
            return None;
        };
        let (source, start) = (source?, start?);
        let lacked = |time: i64| time > source && time <= start;
        Some(
            commits
                .iter()
                .filter(|commit| commit.time.is_some_and(lacked))
                .count(),
        )
    }
}

/// The start of a commit's id in backticks; `-` and `?` as they are.
fn short(commit: &str) -> Cell {
    if commit == UNREAD {
        Cell::text(commit)
    } else {
        Cell::code(&commit.chars().take(SHORT).collect::<String>())
    }
}

fn ran(run: &Run, starts: &BTreeMap<&str, i64>, read: &Later<'_>, page: &mut Page<'_>) {
    let Some(skills) = run.table("skills.tsv") else {
        page.text(sentences::NO_SKILL_TABLE);
        return;
    };
    let rows: Vec<TableRow> = skills
        .iter()
        .map(|row| {
            let session = cell(row, "session");
            let (source, main) = (cell(row, "source"), cell(row, "main"));
            let source_time = cell(row, "source_time");
            let start = starts.get(session).copied();
            let upstream = if main == source && ![UNKNOWN, UNREAD].contains(&main) {
                Cell::text("same")
            } else {
                short(main)
            };
            TableRow {
                cells: vec![
                    Cell::code(session),
                    Cell::text(known(start, utc_seconds)),
                    Cell::text(cell(row, "version")),
                    short(source),
                    Cell::text(source_time),
                    upstream,
                    Cell::text(cell(row, "main_time")),
                    Cell::text(known(read.lacked(secs(source_time), start), |n| {
                        n.to_string()
                    })),
                ],
                evidence: run.shown_by(["costs", "anomalies", "timeline"], session),
            }
        })
        .collect();
    page.table(
        &[
            Column::own_session("Session"),
            Column::new("Started"),
            Column::new("Version"),
            Column::new("Source commit"),
            Column::new("Its time"),
            Column::new("Upstream at its start"),
            Column::new("Its time").recorded_as("Its time, upstream's"),
            Column::new("Commits it lacked"),
        ],
        &rows,
    );
    page.text(RAN);
}

/// The distinct ids that `groups` rest on.
fn union<'i>(groups: impl Iterator<Item = &'i Vec<String>>) -> Vec<String> {
    let ids: BTreeSet<&String> = groups.flatten().collect();
    ids.into_iter().cloned().collect()
}

/// Write `<name>: <count>.` for each of `counts` on one line.
fn counted(page: &mut Page<'_>, counts: &[(&str, String, Vec<String>)]) {
    let line: Vec<String> = counts
        .iter()
        .map(|(name, count, _)| format!("{name}: {count}."))
        .collect();
    page.text(&line.join(" "));
    for (name, count, evidence) in counts {
        page.summary(name, count, evidence);
    }
}

fn later(read: &Later<'_>, page: &mut Page<'_>) {
    page.heading(3, "Later commits to the skill");
    let commits = match read {
        Later::Unknown(why) => return page.text(why),
        Later::Read(commits) if commits.is_empty() => return page.text(sentences::NONE),
        Later::Read(commits) => commits,
    };
    let listed = |issues: Vec<&str>| {
        Cell::text(if issues.is_empty() {
            "none".to_owned()
        } else {
            issues.join(", ")
        })
    };
    let rows: Vec<TableRow> = commits
        .iter()
        .map(|commit| TableRow {
            cells: vec![
                short(commit.id()),
                Cell::text(cell(commit.row, "time")),
                Cell::text(cell(commit.row, "title")),
                listed(commit.issues("closes")),
                listed(commit.issues("refers")),
                Cell::text(commit.mark),
                Cell::text(&commit.why).resting_on(commit.named.clone()),
            ],
            evidence: commit.rests.clone(),
        })
        .collect();
    page.table(
        &[
            Column::key("Commit"),
            Column::new("Time"),
            Column::new("Title"),
            Column::new("Closes"),
            Column::new("Names"),
            Column::new("Mark"),
            Column::new("Why"),
        ],
        &rows,
    );
    let marked = |mark: &str| commits.iter().filter(|one| one.mark == mark).count();
    let unknown = marked(UNREAD);
    let mut counts: Vec<(&str, String, Vec<String>)> = [
        ("Explicit fix", EXPLICIT_FIX),
        ("Worth a look", WORTH_A_LOOK),
        ("Neither", UNKNOWN),
    ]
    .into_iter()
    .map(|(name, mark)| {
        let count = if unknown > 0 {
            UNREAD.to_owned()
        } else {
            marked(mark).to_string()
        };
        let own = commits.iter().filter(|one| one.mark == mark);
        (name, count, union(own.map(|one| &one.rests)))
    })
    .collect();
    if unknown > 0 {
        counts.push(("Unknown", unknown.to_string(), Vec::new()));
    }
    counted(page, &counts);
    page.text(LATER);
}

fn issues(run: &Run, read: &Later<'_>, page: &mut Page<'_>) {
    page.heading(3, "Worth a look, their issues");
    let commits = match read {
        Later::Unknown(why) => return page.text(why),
        Later::Read(commits) => commits,
    };
    if commits.iter().any(|commit| commit.mark == UNREAD) {
        return page.text(sentences::MARKS_UNKNOWN);
    }
    // Each issue once, with every such commit that closes or names it.
    let mut named: Vec<(&str, Vec<&Commit<'_>>)> = Vec::new();
    for commit in commits.iter().filter(|one| one.mark == WORTH_A_LOOK) {
        for issue in ["closes", "refers"]
            .map(|column| commit.issues(column))
            .concat()
        {
            match named
                .iter_mut()
                .find(|(known, _)| known.eq_ignore_ascii_case(issue))
            {
                Some((_, by)) => by.push(commit),
                None => named.push((issue, vec![commit])),
            }
        }
    }
    if named.is_empty() {
        return page.text(sentences::NO_LOOK_ISSUE);
    }
    let Some(states) = run.table("skill-issues.tsv") else {
        return page.text(sentences::NO_ISSUES_TABLE);
    };
    let of = |issue: &str| {
        states
            .iter()
            .find(|row| cell(row, "issue").eq_ignore_ascii_case(issue))
            .map_or("unknown", |row| state(cell(row, "state")))
    };
    let rows: Vec<TableRow> = named
        .iter()
        .map(|(issue, by)| {
            let ids: Vec<String> = by
                .iter()
                .map(|commit| commit.id().chars().take(SHORT).collect())
                .collect();
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            TableRow {
                cells: vec![Cell::codes(&ids), Cell::text(*issue), Cell::text(of(issue))],
                evidence: union(by.iter().map(|commit| &commit.rests)),
            }
        })
        .collect();
    page.table(
        &[
            Column::new("Commit"),
            Column::key("Issue"),
            Column::new("State"),
        ],
        &rows,
    );
    let counts = [
        ("Open", "open"),
        ("Closed", "closed"),
        ("Unknown", "unknown"),
    ]
    .map(|(name, state)| {
        let own = || rows.iter().filter(|row| row.cells[2].value() == state);
        (
            name,
            own().count().to_string(),
            union(own().map(|row| &row.evidence)),
        )
    });
    counted(page, &counts);
    page.text(ISSUES);
}
