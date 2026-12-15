//! The loop driver's cost row under protocol 2 (#9158): its transcript by
//! the session's binding, its loop by `run.tsv` or the binding, the loop's
//! beginning by `sessions.tsv`, and the cuts in the loop's `driver.tsv`.
//! The pricing itself is `larch_core::implement_epic::cost::driver`.

use super::{
    Run,
    bindings::{bindings_dir, read_binding},
    ledger::{RUN_TSV, ledger, read_pairs},
    read_optional_file,
    watching::check_transcript,
    write_atomic,
};
use larch_core::implement_epic::{
    bindings::{Binding, parse_binding},
    cost::{
        AgentRow, Driver, Pricing,
        driver::{
            self, Cut, DRIVER_TSV, NO_LOOP, NO_TRANSCRIPT, Span, counted_in, interval_line, millis,
            parse_cuts, recorded_span, render_cuts,
        },
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The loop driver's part of one session's costs.
#[derive(Clone, Debug)]
pub enum LoopRow {
    /// Priced over the session's interval: its row, its `driver-interval`
    /// line, and the cut to record once the costs comment is written (none
    /// when its recorded cut stands).
    Priced {
        row: Box<AgentRow>,
        line: String,
        cut: Option<Cut>,
        dir: PathBuf,
    },
    /// Not priced here: the row's note.
    Unpriced(String),
}

impl LoopRow {
    /// The row as the session table takes it.
    #[must_use]
    pub fn driver(&self) -> Driver<'_> {
        match self {
            Self::Priced { row, .. } => Driver::Priced(Some(row)),
            Self::Unpriced(note) => Driver::Unpriced(note),
        }
    }

    /// The agents table's loop row, when priced.
    #[must_use]
    pub const fn row(&self) -> Option<&AgentRow> {
        match self {
            Self::Priced { row, .. } => Some(row),
            Self::Unpriced(_) => None,
        }
    }

    /// The `driver-interval` line, when priced.
    #[must_use]
    pub fn line(&self) -> Option<&str> {
        match self {
            Self::Priced { line, .. } => Some(line),
            Self::Unpriced(_) => None,
        }
    }

    /// Record the session's cut in its loop's `driver.tsv`, replaced whole;
    /// an unpriced row, or one whose recorded cut stands, records nothing.
    ///
    /// # Errors
    /// Fails on a malformed `driver.tsv` or a file error.
    pub fn record(&self) -> Result<(), String> {
        let Self::Priced {
            cut: Some(cut),
            dir,
            ..
        } = self
        else {
            return Ok(());
        };
        let mut cuts = read_cuts(dir)?;
        driver::record(&mut cuts, cut.clone());
        write_atomic(&dir.join(DRIVER_TSV), &render_cuts(&cuts))
    }
}

/// A loop: its directory and id.
struct Loop {
    dir: PathBuf,
    loop_id: String,
}

/// The session's loop: `run.tsv`'s `loop` and `loop_id`, else the binding's.
fn loop_of(run: Option<&Run>, binding: Option<&Binding>) -> Option<Loop> {
    let pairs = run.map(|run| read_pairs(&run.dir.join(RUN_TSV)));
    let pair = |key: &str| {
        pairs
            .as_ref()
            .and_then(|pairs| pairs.get(key))
            .filter(|value| !value.is_empty() && *value != "-")
            .cloned()
    };
    let dir = pair("loop").or_else(|| binding.map(|binding| binding.loop_dir.clone()))?;
    let id = pair("loop_id").or_else(|| binding.and_then(|binding| binding.loop_id.clone()))?;
    Some(Loop {
        dir: PathBuf::from(dir),
        loop_id: id,
    })
}

/// The run's loop directory, from `run.tsv`, when the run belongs to a loop.
#[must_use]
pub fn loop_dir_of(run: &Run) -> Option<PathBuf> {
    loop_of(Some(run), None).map(|found| found.dir)
}

fn read_cuts(dir: &Path) -> Result<Vec<Cut>, String> {
    let text = read_optional_file(&dir.join(DRIVER_TSV))?;
    parse_cuts(&text).map_err(|why| format!("{}: {why}", dir.display()))
}

fn read_transcript(transcript: &Path) -> Result<String, String> {
    fs::read_to_string(transcript).map_err(|error| format!("{}: {error}", transcript.display()))
}

/// Price session `number` (id `key`) of `place` from its transcript's
/// `text` up to `to`, Unix milliseconds.
fn price(
    text: &str,
    place: &Loop,
    number: u32,
    key: &str,
    to: i64,
    pricing: &Pricing,
) -> Result<LoopRow, String> {
    let cuts = read_cuts(&place.dir)?;
    let span = driver::span(&cuts, &place.loop_id, key, to);
    price_span(text, place, &span, pricing, |from, untimed| {
        Some(Cut {
            session: number,
            id: key.to_owned(),
            loop_id: place.loop_id.clone(),
            from,
            to,
            untimed,
        })
    })
}

/// Price `span` of `place` from its transcript's `text`; `cut` gives the
/// cut to record from the interval's start and untimed ids.
fn price_span(
    text: &str,
    place: &Loop,
    span: &Span,
    pricing: &Pricing,
    cut: impl FnOnce(Option<i64>, Vec<String>) -> Option<Cut>,
) -> Result<LoopRow, String> {
    let launched = ledger(&place.dir)?
        .iter()
        .find(|row| row.loop_id == place.loop_id)
        .and_then(|row| millis(&row.launched));
    let read = driver::interval(text, launched, span, pricing)?;
    Ok(LoopRow::Priced {
        line: interval_line(&place.loop_id, read.from, span.to),
        cut: cut(read.from, read.untimed),
        row: Box::new(read.row),
        dir: place.dir.clone(),
    })
}

/// A checkpoint's loop driver row: the transcript the session's binding
/// names, up to `now` (Unix milliseconds). No binding, or a transcript
/// that breaks the path rules, is unpriced.
///
/// # Errors
/// Fails on a malformed loop file, an unreadable transcript, or an unpriced
/// request in the interval.
pub fn at_checkpoint(run: &Run, pricing: &Pricing, now: i64) -> Result<LoopRow, String> {
    let (number, key) = run.session();
    let Ok(Some(binding)) = read_binding(&key, &run.epic()) else {
        return Ok(LoopRow::Unpriced(NO_TRANSCRIPT.to_owned()));
    };
    let Ok(transcript) = check_transcript(Path::new(&binding.transcript)) else {
        return Ok(LoopRow::Unpriced(NO_TRANSCRIPT.to_owned()));
    };
    let Some(place) = loop_of(Some(run), Some(&binding)) else {
        return Ok(LoopRow::Unpriced(NO_LOOP.to_owned()));
    };
    let text = read_transcript(&transcript)?;
    price(&text, &place, number, &key, now, pricing)
}

/// Whether two paths name one file.
fn same_file(one: &Path, other: &Path) -> bool {
    match (fs::canonicalize(one), fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => one == other,
    }
}

/// Just before the beginning of the first other loop in the transcript at
/// `transcript` (its `text`) that launched after `after`, Unix
/// milliseconds, and the index of that beginning's line when found: another
/// loop's session whose binding names the same transcript. None when there
/// is none.
fn next_loop_start(
    transcript: &Path,
    text: &str,
    loop_id: &str,
    after: i64,
) -> Option<(i64, Option<usize>)> {
    let launched = fs::read_dir(bindings_dir().ok()?)
        .ok()?
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path()).ok())
        .filter_map(|text| parse_binding(&text).ok())
        .filter(|binding| {
            binding.loop_id.as_deref().is_some_and(|id| id != loop_id)
                && same_file(Path::new(&binding.transcript), transcript)
        })
        .filter_map(|binding| millis(binding.launched.as_deref()?))
        .filter(|&launched| launched > after)
        .min()?;
    Some(
        driver::beginning(text, launched).map_or((launched - 1, None), |(index, time)| {
            (time - 1, Some(index))
        }),
    )
}

/// A late record's loop driver row: from the last cut to the last request
/// before the next session's launch (when none launched, `now`, or just
/// before a later loop's beginning in the same transcript), only while
/// no later session of the loop has a cut. Once one has, a session with its
/// own cut is priced again over that cut, which stays as it is; one with
/// none is unpriced, naming the session whose row counts it.
///
/// # Errors
/// As [`at_checkpoint`].
pub fn recorded_late(
    run: Option<&Run>,
    epic: &str,
    number: u32,
    key: &str,
    transcript: &Path,
    pricing: &Pricing,
    now: i64,
) -> Result<LoopRow, String> {
    let binding = read_binding(key, epic).ok().flatten();
    let Some(place) = loop_of(run, binding.as_ref()) else {
        return Ok(LoopRow::Unpriced(NO_LOOP.to_owned()));
    };
    let rows = ledger(&place.dir)?;
    let ours: Vec<_> = rows
        .iter()
        .filter(|row| row.loop_id == place.loop_id)
        .collect();
    let Some(at) = ours.iter().position(|row| row.id == key) else {
        return Ok(LoopRow::Unpriced(NO_LOOP.to_owned()));
    };
    let later = &ours[at + 1..];
    let cuts = read_cuts(&place.dir)?;
    let cut_of = |id: &str| {
        cuts.iter()
            .find(|cut| cut.loop_id == place.loop_id && cut.id == id)
    };
    if let Some(row) = later.iter().find(|row| cut_of(&row.id).is_some()) {
        return cut_of(key).map_or_else(
            || Ok(LoopRow::Unpriced(counted_in(&row.id))),
            |own| {
                let span = recorded_span(&cuts, own);
                price_span(
                    &read_transcript(transcript)?,
                    &place,
                    &span,
                    pricing,
                    |_, _| None,
                )
            },
        );
    }
    let text = read_transcript(transcript)?;
    let (to, end) = later.first().map_or_else(
        || {
            millis(&ours[at].launched)
                .and_then(|launched| next_loop_start(transcript, &text, &place.loop_id, launched))
                .map_or((now, None), |(start, end)| (start.min(now), end))
        },
        |row| {
            (
                millis(&row.launched).map_or(now, |launched| launched - 1),
                None,
            )
        },
    );
    // A request with no time is bounded by its place: only the lines before
    // the later loop's beginning, whose own rows count the rest.
    let text = match end {
        Some(end) => text.lines().take(end).collect::<Vec<_>>().join("\n"),
        None => text,
    };
    price(&text, &place, number, key, to, pricing)
}
