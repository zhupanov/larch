//! The epic's questions as they were issued (#9782): the loop directory's
//! `questions.tsv`, which numbers a new question above every earlier one and
//! keeps an open one's identity when another session takes it over.

use super::{
    Run, granting::read_ledger, lifting::loop_dir, operator_answers::pending,
    recording::RecordLock, write_atomic,
};
use larch_core::implement_epic::{
    evidence::Evidence,
    operator_answers::{
        Answered, Asked, Bound, ISSUED, Issued, Occurrence, answerable, parse_issued, render_issued,
    },
    table::{WaitingKind, WaitingRow, parse_waiting_for},
    timeline::parse_timeline,
    waiting::question_number,
    work,
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The lock around each read and rewrite of `questions.tsv`. It is taken
/// after the ledger lock and the run's state lock, and before `settling`'s.
const ISSUED_LOCK: &str = "questions.lock";

pub(super) fn read_issued(dir: &Path) -> Result<Vec<Issued>, String> {
    parse_issued(&read_ledger(&dir.join(ISSUED))?)
}

fn issued_row(run: &str, row: &WaitingRow) -> Issued {
    Issued {
        reference: row.reference.clone(),
        since: row.since.clone(),
        run: run.to_owned(),
        question: larch_core::implement_epic::ledger::cell_text(&row.why),
    }
}

/// Every run directory of the epic of the loop directory `dir`, the oldest
/// first: a run is named by its session's start.
fn runs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let epic = read_ledger(&dir.join("epic"))?;
    let beside = dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", dir.display()))?;
    let unread = |error: std::io::Error| format!("{}: {error}", beside.display());
    let mut runs = Vec::new();
    for entry in fs::read_dir(beside).map_err(unread)? {
        let path = entry.map_err(unread)?.path();
        if path.is_dir()
            && path != dir
            && path.join("session").exists()
            && read_ledger(&path.join("epic"))?.trim() == epic.trim()
        {
            runs.push(path);
        }
    }
    runs.sort();
    Ok(runs)
}

/// The waiting rows `run` was left with. A list out of form shows nothing.
fn listed(run: &Path) -> Result<Vec<WaitingRow>, String> {
    let text = read_ledger(&run.join("waiting.tsv"))?;
    Ok(parse_waiting_for(&text, 2).unwrap_or_default())
}

/// The largest question number any earlier record of the epic shows: the
/// questions issued, their answers and bindings, and each run's counter,
/// list and paid work.
fn highest(dir: &Path, issued: &[Issued]) -> Result<u32, String> {
    let mut references: Vec<String> = issued.iter().map(|row| row.reference.clone()).collect();
    let mut most = Evidence::<Answered>::read(dir)?
        .highest()
        .max(Evidence::<Bound>::read(dir)?.highest());
    for run in runs(dir)? {
        let kept = read_ledger(&run.join("questions"))?;
        most = most.max(kept.trim().parse().unwrap_or(0));
        references.extend(listed(&run)?.into_iter().map(|row| row.reference));
        let steps = run.join("steps");
        match fs::read_dir(&steps) {
            Ok(entries) => references.extend(entries.flatten().filter_map(|entry| {
                work::qref_of(&entry.file_name().to_string_lossy()).map(str::to_owned)
            })),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", steps.display())),
        }
    }
    let shown = references.iter().filter_map(|item| question_number(item));
    Ok(shown.max().unwrap_or(0).max(most))
}

/// The numbering of the epic's questions, held from the choice of a number
/// until it is recorded, so that no two runs give the same one.
pub(super) struct Numbering {
    /// The loop directory and its lock; `None` in a run of no loop.
    held: Option<(PathBuf, RecordLock)>,
    /// The largest number given so far.
    pub(super) given: u32,
}

impl Numbering {
    /// Take it for `run`, whose state lock the caller holds.
    ///
    /// # Errors
    /// Names a record that can't be read, or the lock.
    pub(super) fn take(run: &Run) -> Result<Self, String> {
        let own = super::steps::questions_given(run)?;
        let Some(dir) = loop_dir(run) else {
            return Ok(Self {
                held: None,
                given: own,
            });
        };
        let lock = RecordLock::take(dir.join(ISSUED_LOCK), "questions", "-")?;
        let given = highest(&dir, &read_issued(&dir)?)?.max(own);
        Ok(Self {
            held: Some((dir, lock)),
            given,
        })
    }

    /// Record the question `row` as issued by `run`, before it is listed.
    ///
    /// # Errors
    /// Names `questions.tsv` when it can't be read or written.
    pub(super) fn issue(&self, run: &Run, row: &WaitingRow) -> Result<(), String> {
        let Some((dir, _)) = &self.held else {
            return Ok(());
        };
        let mut issued = read_issued(dir)?;
        issued.push(issued_row(&run.dir.display().to_string(), row));
        write_atomic(&dir.join(ISSUED), &render_issued(&issued))
    }
}

/// The occurrence of the question or person `row` that `run`, when there is
/// one, lists: as issued, else, for a row of an earlier larch, as every run
/// whose own list still has it shows, which is then recorded.
///
/// # Errors
/// Names a record that can't be read or written, or the lock.
pub(super) fn occurrence(
    dir: &Path,
    run: Option<&Path>,
    row: &WaitingRow,
) -> Result<Occurrence, String> {
    let _lock = RecordLock::take(dir.join(ISSUED_LOCK), "questions", &row.reference)?;
    let mut issued = read_issued(dir)?;
    let found = |issued: &[Issued]| Occurrence::of(issued, &row.reference, &row.since, &row.why);
    if let Some(known) = found(&issued) {
        return Ok(known);
    }
    let mut listing = Vec::new();
    for path in runs(dir)? {
        if listed(&path)?.contains(row) || run == Some(path.as_path()) {
            listing.push(path.display().to_string());
        }
    }
    if listing.is_empty() {
        listing.push(run.unwrap_or(dir).display().to_string());
    }
    issued.extend(listing.iter().map(|run| issued_row(run, row)));
    write_atomic(&dir.join(ISSUED), &render_issued(&issued))?;
    found(&issued).ok_or_else(|| format!("{}: {} has no wording", dir.display(), row.reference))
}

/// The rows of the epic's earlier runs that are no longer in the list `open`
/// but have an answer no settle has finished with: their session ended before
/// it published them. The next session is given the answer and lists the row
/// again as it was. A row whose ref `open` has, or a person row whose step
/// `has` doesn't know, is left out.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn unpublished(
    dir: &Path,
    open: &[WaitingRow],
    has: &dyn Fn(&str) -> bool,
) -> Result<Vec<WaitingRow>, String> {
    let answered = Evidence::<Answered>::read(dir)?;
    let mut found: Vec<WaitingRow> = Vec::new();
    for run in runs(dir)? {
        for row in listed(&run)? {
            let taken = |other: &WaitingRow| other.reference == row.reference;
            if !answerable(row.kind)
                || !answered.mentions(&row.reference, &row.why)
                || (row.kind == WaitingKind::Person && !has(&row.reference))
                || open.iter().chain(&found).any(taken)
            {
                continue;
            }
            let asked = occurrence(dir, Some(&run), &row)?;
            if answered.to(&asked).is_some() || pending(dir, &answered, &asked)?.is_some() {
                found.push(row);
            }
        }
    }
    Ok(found)
}

/// The occurrence a row of `asked.tsv` names.
///
/// # Errors
/// Names `questions.tsv` when it can't be read.
pub(super) fn occurrence_asked(dir: &Path, asked: &Asked) -> Result<Occurrence, String> {
    Ok(Occurrence::asked(&read_issued(dir)?, asked))
}

/// When each question was asked, by the epic's `timeline` comment text:
/// its number and the time.
pub(super) fn asks(timeline: &str) -> Vec<(u32, String)> {
    parse_timeline(timeline)
        .0
        .iter()
        .filter(|entry| entry.phase == "ask")
        .filter_map(|entry| {
            let (reference, _) = entry.text.split_once([' ', ':'])?;
            Some((
                question_number(reference)?,
                larch_core::implement_epic::utc_seconds(entry.time),
            ))
        })
        .collect()
}

/// Tell the carried work on `item` begun at `first` from that on another
/// question of the same ref (#9782): its item, or [`work::earlier_key`] when
/// it was begun before the last of `asks`. `open` is when the question
/// listed now was asked. A row whose time or question is unknown stays.
pub(super) fn carried_item(
    item: &str,
    first: &str,
    asks: &[(u32, String)],
    open: Option<&str>,
) -> String {
    let Some(number) = work::qref_of(item).and_then(question_number) else {
        return item.to_owned();
    };
    let begun = first.get(..19).unwrap_or_default();
    let mut times: Vec<&str> = asks
        .iter()
        .filter(|(asked, _)| *asked == number)
        .map(|(_, time)| time.as_str())
        .chain(open)
        .collect();
    times.sort_unstable();
    let last = open.or_else(|| times.last().copied());
    match last.and_then(|last| last.get(..19)) {
        Some(last) if begun.len() == 19 && begun < last => {
            let own = times.iter().rfind(|time| time.get(..19) <= Some(begun));
            work::earlier_key(item, own.copied().unwrap_or("-"))
        }
        _ => item.to_owned(),
    }
}
