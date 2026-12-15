//! The loop driver's cost row under protocol 2 (#9158): its transcript by
//! the session's binding, its loop by `run.tsv` or the binding, the loop's
//! beginning by `sessions.tsv`, and the cuts in the loop's `driver.tsv`.
//! The pricing itself is `larch_core::implement_epic::cost::driver`.

use super::{
    Run,
    bindings::read_binding,
    ledger::{RUN_TSV, ledger, read_pairs},
    watching::check_transcript,
    write_atomic,
};
use larch_core::implement_epic::{
    bindings::Binding,
    cost::{
        AgentRow, Driver, Pricing,
        driver::{
            self, Cut, DRIVER_TSV, NO_LOOP, NO_TRANSCRIPT, counted_in, interval_line, millis,
            parse_cuts, render_cuts,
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
    /// line, and the cut to record once the costs comment is written.
    Priced {
        row: Box<AgentRow>,
        line: String,
        cut: Cut,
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
    /// an unpriced row records nothing.
    ///
    /// # Errors
    /// Fails on a malformed `driver.tsv` or a file error.
    pub fn record(&self) -> Result<(), String> {
        let Self::Priced { cut, dir, .. } = self else {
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

fn read_cuts(dir: &Path) -> Result<Vec<Cut>, String> {
    let path = dir.join(DRIVER_TSV);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    parse_cuts(&text).map_err(|why| format!("{}: {why}", dir.display()))
}

/// Price session `number` (id `key`) of `place` from `transcript` up to
/// `to`, Unix milliseconds.
fn price(
    transcript: &Path,
    place: &Loop,
    number: u32,
    key: &str,
    to: i64,
    pricing: &Pricing,
) -> Result<LoopRow, String> {
    let text = fs::read_to_string(transcript)
        .map_err(|error| format!("{}: {error}", transcript.display()))?;
    let launched = ledger(&place.dir)?
        .iter()
        .find(|row| row.loop_id == place.loop_id)
        .and_then(|row| millis(&row.launched));
    let cuts = read_cuts(&place.dir)?;
    let read = driver::interval(
        &text,
        launched,
        &driver::span(&cuts, &place.loop_id, key, to),
        pricing,
    )?;
    Ok(LoopRow::Priced {
        line: interval_line(&place.loop_id, read.from, to),
        cut: Cut {
            session: number,
            id: key.to_owned(),
            loop_id: place.loop_id.clone(),
            from: read.from,
            to,
            untimed: read.untimed,
        },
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
    price(&transcript, &place, number, &key, now, pricing)
}

/// A late record's loop driver row: from the last cut to the last request
/// before the next session's launch (`now` when none launched), only while
/// no later session of the loop has a cut; else unpriced, naming the
/// session whose row counts it.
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
    if let Some(row) = later.iter().find(|row| {
        cuts.iter()
            .any(|cut| cut.loop_id == place.loop_id && cut.id == row.id)
    }) {
        return Ok(LoopRow::Unpriced(counted_in(&row.id)));
    }
    let to = later
        .first()
        .and_then(|row| millis(&row.launched))
        .map_or(now, |launched| launched - 1);
    price(transcript, &place, number, key, to, pricing)
}
