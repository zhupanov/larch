//! The epic's questions as they were issued (#9782): the loop directory's
//! `questions.tsv`, which numbers a new question above every earlier one and
//! keeps an open one's identity when another session takes it over.

use super::{
    Run, granting::read_ledger, ledger::run_root_dirs, lifting::loop_dir,
    operator_answers::pending, recording::RecordLock, write_atomic,
};
use larch_core::implement_epic::{
    blocks::key_started,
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

/// The run's mark that the epic's comments, whose questions its counter must
/// pass, could not be read: why, or empty once they were.
pub(super) const UNCOUNTED: &str = "questions-uncounted";

pub(super) fn read_issued(dir: &Path) -> Result<Vec<Issued>, String> {
    parse_issued(&read_ledger(&dir.join(ISSUED))?)
}

/// Every run directory of the epic of the loop directory `dir`, the oldest
/// first: a run is named by its session's start.
fn runs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let epic = read_ledger(&dir.join("epic"))?;
    let mut runs = Vec::new();
    for path in run_root_dirs(dir)? {
        if path != dir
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
    /// Names a record that can't be read, or the lock. Refuses while the
    /// epic's comments are unread and nothing on this machine shows its
    /// earlier questions.
    pub(super) fn take(run: &Run) -> Result<Self, String> {
        let own = super::steps::questions_given(run)?;
        let uncounted = run.read_kept(UNCOUNTED)?;
        let known = |earlier: bool| {
            if earlier || uncounted.trim().is_empty() {
                return Ok(());
            }
            Err(format!(
                "no question can be numbered: the epic's earlier ones are unknown ({}): run `checkpoint`, which reads them again",
                uncounted.trim()
            ))
        };
        let Some(dir) = loop_dir(run) else {
            known(false)?;
            return Ok(Self {
                held: None,
                given: own,
            });
        };
        let lock = RecordLock::take(dir.join(ISSUED_LOCK), "questions", "-")?;
        let issued = read_issued(&dir)?;
        let another = |path: &PathBuf| path.file_name() != run.dir.file_name();
        known(!issued.is_empty() || runs(&dir)?.iter().any(another))?;
        let given = highest(&dir, &issued)?.max(own);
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
        issued.push(Issued::new(&run.dir.display().to_string(), row));
        write_atomic(&dir.join(ISSUED), &render_issued(&issued))
    }
}

/// Whether `run` read a row asked at `since` from the epic: it started later,
/// and a run reads the epic's rows only as it starts. A row it lists that was
/// asked later, or at an unknown time, may be one it asked itself.
fn took_over(run: &Path, since: &str) -> bool {
    let own = Run {
        dir: run.to_path_buf(),
    };
    key_started(since.replace(['-', ':'], "").as_str())
        .zip(key_started(&own.session().1))
        .is_some_and(|(asked, started)| started > asked)
}

/// The occurrence of the question or person `row` that `run`, when there is
/// one, lists: as issued, else, for a row of an earlier larch, as the runs
/// whose own lists have it show, which is then recorded. When more than one
/// of them may have asked it, they may be askings apart: its run is then the
/// loop directory, which no answer or binding of theirs names.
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
    if let Some(known) = Occurrence::of(&issued, row) {
        return Ok(known);
    }
    let mut listing = Vec::new();
    for path in runs(dir)? {
        if listed(&path)?.contains(row) || run == Some(path.as_path()) {
            listing.push(path);
        }
    }
    let asking = |path: &&PathBuf| !took_over(path, &row.since);
    if listing.iter().filter(asking).count() > 1 {
        listing = vec![dir.to_path_buf()];
    } else if listing.is_empty() {
        listing.push(run.unwrap_or(dir).to_path_buf());
    }
    let shown = listing.iter().map(|path| path.display().to_string());
    issued.extend(shown.map(|run| Issued::new(&run, row)));
    write_atomic(&dir.join(ISSUED), &render_issued(&issued))?;
    Occurrence::of(&issued, row)
        .ok_or_else(|| format!("{}: {} has no wording", dir.display(), row.reference))
}

/// The rows of the epic's earlier runs that are no longer in the list `open`
/// but have an answer no published settle has finished with: their session
/// ended before it published them, or the settle. The next session is given
/// the answer and lists the row again as it was. So is a row the last run
/// before `own` was left with, when an answer to the same words may be its
/// own: it is held until the operator answers it again. A row whose ref
/// `open` has, or a person row whose step is not `unfinished`, is left out.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn unpublished(
    dir: &Path,
    own: Option<&Path>,
    open: &[WaitingRow],
    unfinished: &dyn Fn(&str) -> bool,
) -> Result<Vec<WaitingRow>, String> {
    let answered = Evidence::<Answered>::read(dir)?;
    let mut rows: Vec<WaitingRow> = read_issued(dir)?.iter().map(Issued::row).collect();
    let mut last = Vec::new();
    for run in runs(dir)? {
        if own.is_some_and(|own| own.file_name() == run.file_name()) {
            continue;
        }
        last = listed(&run)?;
        rows.extend(last.iter().cloned());
    }
    // The last asking of a ref comes first, and is the one taken.
    rows.sort_by(|one, other| other.since.cmp(&one.since));
    let mut found: Vec<WaitingRow> = Vec::new();
    for row in rows {
        let taken = |other: &WaitingRow| other.reference == row.reference;
        if !answerable(row.kind)
            || !answered.mentions(&row.reference, &row.why)
            || (row.kind == WaitingKind::Person && !unfinished(&row.reference))
            || open.iter().chain(&found).any(taken)
        {
            continue;
        }
        let asked = occurrence(dir, None, &row)?;
        let unclear =
            || last.contains(&row) && answered.count(&asked) == 0 && answered.unmatched(&asked);
        if answered.to(&asked).is_some() || pending(dir, &answered, &asked)?.is_some() || unclear()
        {
            found.push(row);
        }
    }
    found.reverse();
    Ok(found)
}

/// The occurrence a row of `asked.tsv` names.
///
/// # Errors
/// Names `questions.tsv` when it can't be read.
pub(super) fn occurrence_asked(dir: &Path, asked: &Asked) -> Result<Occurrence, String> {
    let unknown = dir.display().to_string();
    Ok(Occurrence::asked(&read_issued(dir)?, asked, &unknown))
}

/// The `ask` of a question in a session's timeline.
pub(super) struct Ask {
    pub(super) number: u32,
    /// The key of the session that asked it.
    session: String,
    time: String,
}

/// When each question was asked, by the `timeline` comment text of the
/// session `session`.
pub(super) fn asks(session: &str, timeline: &str) -> Vec<Ask> {
    parse_timeline(timeline)
        .0
        .iter()
        .filter(|entry| entry.phase == "ask")
        .filter_map(|entry| {
            let (reference, _) = entry.text.split_once([' ', ':'])?;
            Some(Ask {
                number: question_number(reference)?,
                session: session.to_owned(),
                time: larch_core::implement_epic::utc_seconds(entry.time),
            })
        })
        .collect()
}

/// The keys of the sessions recorded in the loop directory `dir` as listing
/// the question `row`.
///
/// # Errors
/// Names `questions.tsv` when it can't be read.
pub(super) fn sessions_of(dir: &Path, row: &WaitingRow) -> Result<Vec<String>, String> {
    let issued = read_issued(dir)?;
    let theirs = issued
        .iter()
        .filter(|own| own.reference == row.reference && own.since == row.since);
    Ok(theirs
        .map(|own| Run {
            dir: PathBuf::from(&own.run),
        })
        .filter(|run| run.exists("session"))
        .map(|run| run.session().1)
        .collect())
}

/// Tell the work on `item` that the session `session` paid for, begun at
/// `first`, from that on another question of the same ref (#9782): its item,
/// or [`work::earlier_key`] when it was begun before the last of `asks`.
/// `open` is when the question listed now was asked, and the sessions
/// recorded as listing it. Work begun at an unknown time stays only when its
/// session listed that question, asked it, or started after it was asked:
/// any other is kept apart.
pub(super) fn carried_item(
    item: &str,
    (session, first): (&str, &str),
    asks: &[Ask],
    open: Option<(&str, &[String])>,
) -> String {
    let Some(number) = work::qref_of(item).and_then(question_number) else {
        return item.to_owned();
    };
    let second = |time: &str| time.get(..19).map(str::to_owned);
    let asked = || asks.iter().filter(|ask| ask.number == number);
    let mut times: Vec<&str> = asked()
        .map(|ask| ask.time.as_str())
        .chain(open.map(|(since, _)| since))
        .collect();
    times.sort_unstable();
    let Some(last) = open
        .map(|(since, _)| since)
        .or_else(|| times.last().copied())
    else {
        return item.to_owned();
    };
    let started = key_started(session);
    let begun = second(first);
    let present = begun.as_ref().map_or_else(
        || {
            open.is_some_and(|(_, sessions)| sessions.iter().any(|own| own == session))
                || asked().any(|ask| ask.session == session && ask.time == last)
                || (second(last).is_some() && started.as_deref() > Some(last))
        },
        |begun| second(last).is_none_or(|last| *begun >= last),
    );
    if present {
        return item.to_owned();
    }
    let own = asked().rfind(|ask| begun.is_none() && ask.session == session);
    let by = begun.or_else(|| started.as_deref().and_then(second));
    let time = own.map(|ask| ask.time.as_str()).or_else(|| {
        let mut before = times.iter().filter(|time| **time != last);
        before.rfind(|time| second(time) <= by).copied()
    });
    work::earlier_key(item, time.unwrap_or("-"))
}
