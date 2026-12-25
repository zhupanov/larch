//! The epic's questions as they were issued (#9782): the loop directory's
//! `questions.tsv`, which numbers a new question above every earlier one and
//! keeps an open one's identity when another session takes it over.

use super::{
    Run,
    granting::read_ledger,
    ledger::{RUN_TSV, run_root_dirs},
    lifting::loop_dir,
    operator_answers::{lift_marked, pending, reconcile},
    recording::RecordLock,
    waitlist::ADDS,
    write_atomic,
};
use larch_core::implement_epic::{
    blocks::{self, key_started},
    evidence::Evidence,
    ledger::cell_text,
    operator_answers::{
        ASKED, Answered, Asked, Bound, ISSUED, Issued, Occurrence, answerable, parse_asked,
        parse_issued, render_asked, render_issued,
    },
    table::{WaitingKind, WaitingRow, parse_list, parse_waiting_for},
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

/// The loop directory's copy of the `asked.tsv` of the last end that asked
/// none of its questions: it stopped the loop instead (#9795). Each row names
/// the run that end read, not the one that first asked the question.
const HELD: &str = "held.tsv";

/// Keep the questions of an end of `run` that asked none of them, past the
/// next start, which removes `asked.tsv`. An end that kept none leaves the
/// earlier ones.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn hold_back(dir: &Path, run: &Path) -> Result<(), String> {
    let mut asked = parse_asked(&read_ledger(&dir.join(ASKED))?)?;
    if asked.is_empty() {
        return Ok(());
    }
    for row in &mut asked {
        row.run = run.display().to_string();
    }
    write_atomic(&dir.join(HELD), &render_asked(&asked))
}

/// The questions an end held back that no checkpoint published, as the last
/// run of `whole` that can tell lists them: its `epic.md`, the description it
/// last read or confirmed, has none of them. That is the run the end read, or
/// one of a later session: another run of the same session began before the
/// end. A run without that file, as an earlier larch's, does not show what it
/// published. Nothing held, no run's file is read.
///
/// # Errors
/// Names a file that can't be read, or a malformed state block.
fn never_asked(dir: &Path, whole: &[PathBuf]) -> Result<Vec<WaitingRow>, String> {
    let held = parse_asked(&read_ledger(&dir.join(HELD))?)?;
    let Some(ended) = held.first().map(|row| Path::new(&row.run)) else {
        return Ok(Vec::new());
    };
    let session = |run: &Path| {
        let dir = run.to_path_buf();
        Run { dir }.session()
    };
    let tells =
        |run: &&PathBuf| run.file_name() == ended.file_name() || session(run) != session(ended);
    let Some(run) = whole.iter().rfind(tells) else {
        return Ok(Vec::new());
    };
    let epic = read_ledger(&run.join("epic.md"))?;
    if epic.is_empty() {
        return Ok(Vec::new());
    }
    let published = blocks::read_state(&epic, 2)?.map_or_default(|read| read.state.waiting);
    let mut rows = listed(run)?;
    rows.retain(|row| {
        held.iter()
            .any(|own| own.reference == row.reference && own.question == cell_text(&row.why))
            && !published
                .iter()
                .any(|own| own.reference == row.reference && own.since == row.since)
    });
    Ok(rows)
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
    /// Why the epic's earlier questions are unknown; empty when they are not.
    unknown: String,
}

impl Numbering {
    /// Take it for `run`, whose state lock the caller holds.
    ///
    /// # Errors
    /// Names a record that can't be read, or the lock.
    pub(super) fn take(run: &Run) -> Result<Self, String> {
        let own = super::steps::questions_given(run)?;
        let mut unknown = run.read_kept(UNCOUNTED)?.trim().to_owned();
        let Some(dir) = loop_dir(run) else {
            return Ok(Self {
                held: None,
                given: own,
                unknown,
            });
        };
        let lock = RecordLock::take(dir.join(ISSUED_LOCK), "questions", "-")?;
        let issued = read_issued(&dir)?;
        // An earlier run that counted the comments left its mark empty.
        let counted = |path: &PathBuf| {
            read_ledger(&path.join(UNCOUNTED)).is_ok_and(|why| why.trim().is_empty())
                && path.join(UNCOUNTED).exists()
        };
        if !unknown.is_empty() && runs(&dir)?.iter().any(counted) {
            unknown.clear();
        }
        let given = highest(&dir, &issued)?.max(own);
        Ok(Self {
            held: Some((dir, lock)),
            given,
            unknown,
        })
    }

    /// Check that a new question can have a number.
    ///
    /// # Errors
    /// Refuses while the epic's comments are unread by this run and by every
    /// earlier one on this machine.
    pub(super) fn known(&self) -> Result<(), String> {
        if self.unknown.is_empty() {
            return Ok(());
        }
        Err(format!(
            "no question can be numbered: the epic's earlier ones are unknown ({}): run `checkpoint`, which reads them again",
            self.unknown
        ))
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

/// Whether `run` read `row` from the epic: it started after the row was
/// asked, as a run reads the epic's rows only as it starts, and its `adds`
/// don't name the ref as one it gave. Two starts in one second have ids a
/// second apart, so a later id alone shows nothing. A row it lists that was
/// asked later, or at an unknown time, may be one it asked itself.
fn took_over(run: &Path, row: &WaitingRow) -> Result<bool, String> {
    let own = Run {
        dir: run.to_path_buf(),
    };
    if parse_list(&own.read_kept(ADDS)?).contains(&row.reference) {
        return Ok(false);
    }
    let since = &row.since;
    let later = key_started(since.replace(['-', ':'], "").as_str())
        .zip(key_started(&own.session().1))
        .is_some_and(|(asked, started)| started > asked);
    Ok(later)
}

/// The occurrence of the question or person `row` that `run`, when there is
/// one, lists: as issued and, for a row of an earlier larch, as the runs
/// whose own lists have it show, which is then recorded. An earlier larch may
/// have issued it only in the words the epic shows, so the lists are read for
/// a row issued too, and add the words not yet recorded. When more than one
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
    let before = issued.clone();
    // The words a row issued already is recorded in stay as recorded.
    let known = Occurrence::of(&issued, row).is_some();
    let mut listing = Vec::new();
    let mut asking = 0;
    for path in runs(dir)? {
        // The run that asked it lists it as it was, not as the epic shows it.
        let name = path.display().to_string();
        let mut own = listed(&path)?.into_iter();
        let own = own.find(|own| Issued::new(&name, own).shows(row));
        if own.is_some() || run == Some(path.as_path()) {
            asking += u32::from(!took_over(&path, row)?);
            listing.push((path, own.unwrap_or_else(|| row.clone())));
        }
    }
    for (path, own) in &listing {
        let run = if asking > 1 { dir } else { path };
        let own = Issued::new(&run.display().to_string(), own);
        let told = |had: &Issued| had.question == own.question && had.shows(&own.row());
        let told = known && before.iter().any(told);
        if !told && !issued.contains(&own) {
            issued.push(own);
        }
    }
    // Listed nowhere, or in words that two askings may share.
    if Occurrence::of(&issued, row).is_none() {
        let run = run.unwrap_or(dir).display().to_string();
        issued.push(Issued::new(&run, row));
    }
    if issued != before {
        write_atomic(&dir.join(ISSUED), &render_issued(&issued))?;
    }
    Occurrence::of(&issued, row)
        .ok_or_else(|| format!("{}: {} has no wording", dir.display(), row.reference))
}

/// The rows of the epic's earlier runs that are no longer in the list `open`
/// but still wait. A row with no answer comes back when an end held it back
/// and no run published it, so that the operator was never asked (#9795):
/// [`never_asked`] tells it. So does a row with an answer no
/// published settle has finished with: its session ended before it published
/// them, or the settle. The next session is given
/// the answer and lists the row again as it was. So is a row whose lift
/// `settling` marks as begun, on a standing grant too, which records no
/// answer: only a settle in a session finishes it. So is a row the last run
/// before `own` was left with, when an answer to the same words may be its
/// own: it is held until the operator answers it again. A row whose ref
/// `open` has, or a person row whose step is not `unfinished`, is left out,
/// and so is each asking of a ref but the last: a later one, of other steps
/// too, supersedes it, and its answer with it. `body` is the epic's
/// description as read now, which shows what a checkpoint cut short
/// published.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn unpublished(
    dir: &Path,
    own: Option<&Path>,
    (open, body): (&[WaitingRow], &str),
    unfinished: &dyn Fn(&str) -> bool,
) -> Result<Vec<WaitingRow>, String> {
    let answered = Evidence::<Answered>::read(dir)?;
    let (runs, mut rows) = (runs(dir)?, Vec::new());
    reconcile(dir, &runs, body)?;
    let (mut last, mut whole) = (Vec::new(), Vec::new());
    for run in runs {
        if own.is_some_and(|own| own.file_name() == run.file_name()) {
            continue;
        }
        last = listed(&run)?;
        rows.extend(last.iter().cloned());
        // A `start-run` that was refused lists nothing over again.
        if run.join(RUN_TSV).exists() {
            whole.push(run);
        }
    }
    let unasked = never_asked(dir, &whole)?;
    // The last asking of a ref comes first, of two at one time the one issued
    // last, and is the only one considered.
    rows.extend(read_issued(dir)?.iter().map(Issued::row));
    rows.reverse();
    rows.sort_by(|one, other| other.since.cmp(&one.since));
    let mut seen: Vec<String> = open.iter().map(|row| row.reference.clone()).collect();
    let mut found: Vec<WaitingRow> = Vec::new();
    for row in rows {
        if seen.contains(&row.reference) {
            continue;
        }
        seen.push(row.reference.clone());
        let lifting = lift_marked(dir, &row)?;
        if !answerable(row.kind)
            || !(lifting || unasked.contains(&row) || answered.mentions(&row.reference, &row.why))
            || (row.kind == WaitingKind::Person && !unfinished(&row.reference))
        {
            continue;
        }
        let asked = occurrence(dir, None, &row)?;
        let unclear =
            || last.contains(&row) && answered.count(&asked) == 0 && answered.unmatched(&asked);
        if lifting
            || answered.to(&asked).is_some()
            || pending(dir, &answered, &asked)?.is_some()
            || unclear()
            || unasked.contains(&row) && answered.count(&asked) == 0
        {
            found.push(row);
        }
    }
    found.reverse();
    Ok(found)
}

/// The occurrence a row of `asked.tsv` names: that of the row its run is
/// recorded as listing, or its own list has, reconciled as [`occurrence`]
/// does. An answer may come after an upgrade and before the next session.
///
/// # Errors
/// As [`occurrence`].
pub(super) fn occurrence_asked(dir: &Path, asked: &Asked) -> Result<Occurrence, String> {
    let issued = read_issued(dir)?;
    let run = Path::new(&asked.run);
    let row = match asked.row_in(&issued) {
        None if runs(dir)?.iter().any(|own| own == run) => {
            let rows = listed(run)?;
            let rows = rows.iter().filter(|row| answerable(row.kind));
            let own: Vec<Issued> = rows.map(|row| Issued::new(&asked.run, row)).collect();
            asked.row_in(&own)
        }
        row => row,
    };
    if let Some(row) = row {
        return occurrence(dir, Some(run), &row);
    }
    let unknown = dir.display().to_string();
    Ok(Occurrence::asked(&issued, asked, &unknown))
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

/// The keys of the sessions recorded as listing a question's ref.
#[derive(Default)]
pub(super) struct Sessions {
    /// Those that listed that very question, with its words and steps.
    pub(super) own: Vec<String>,
    /// Those that listed only another question of the ref.
    pub(super) others: Vec<String>,
}

/// The sessions recorded in the loop directory `dir` as listing the question
/// `row`, or only another of its ref.
///
/// # Errors
/// Names `questions.tsv` when it can't be read.
pub(super) fn sessions_of(dir: &Path, row: &WaitingRow) -> Result<Sessions, String> {
    let issued = read_issued(dir)?;
    let theirs = Occurrence::of(&issued, row).map_or_default(|asked| asked.runs().to_vec());
    let others: Vec<String> = issued
        .into_iter()
        .filter(|own| own.reference == row.reference && !theirs.contains(&own.run))
        .map(|own| own.run)
        .collect();
    let keys = |runs: &[String]| {
        runs.iter()
            .map(|run| Run {
                dir: PathBuf::from(run),
            })
            .filter(|run| run.exists("session"))
            .map(|run| run.session().1)
            .collect()
    };
    Ok(Sessions {
        own: keys(&theirs),
        others: keys(&others),
    })
}

/// Tell the work on `item` that the session `session` paid for, begun at
/// `first`, from that on another question of the same ref (#9782): its item,
/// or [`work::earlier_key`] when it was begun before the last of `asks`.
/// `open` is when the question listed now was asked, and the sessions
/// recorded as listing it or another of its ref. Work begun at an unknown
/// time stays only when its session listed that question or, unless it is
/// recorded as listing only another, asked it or started after it was asked:
/// any other is kept apart.
pub(super) fn carried_item(
    item: &str,
    (session, first): (&str, &str),
    asks: &[Ask],
    open: Option<(&str, &Sessions)>,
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
            let recorded = |keys: &[String]| keys.iter().any(|key| key == session);
            if open.is_some_and(|(_, sessions)| recorded(&sessions.own)) {
                return true;
            }
            !open.is_some_and(|(_, sessions)| recorded(&sessions.others))
                && (asked().any(|ask| ask.session == session && ask.time == last)
                    || (second(last).is_some() && started.as_deref() > Some(last)))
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
