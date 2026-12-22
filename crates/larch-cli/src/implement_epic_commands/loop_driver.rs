//! The loop driver's cost row under protocol 2 (#9158): its transcript by
//! the session's binding, its loop by `run.tsv` or the binding, the loop's
//! beginning by `sessions.tsv`, the cuts in the loop's `driver.tsv`, and
//! the transcript's other loops by their sessions' bindings (#9463).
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

/// When the first session of `place` launched, Unix milliseconds.
fn first_launch(place: &Loop) -> Result<Option<i64>, String> {
    Ok(ledger(&place.dir)?
        .iter()
        .find(|row| row.loop_id == place.loop_id)
        .and_then(|row| millis(&row.launched)))
}

/// A session of another loop in the same transcript.
struct OtherSession {
    id: String,
    place: Loop,
    /// When it launched, Unix milliseconds.
    launched: i64,
}

/// The sessions of every loop but `loop_id` whose binding names the
/// transcript at `transcript`. A binding with no loop id or launch is of no
/// loop that records cuts.
fn other_sessions(transcript: &Path, loop_id: &str) -> Vec<OtherSession> {
    let Some(entries) = bindings_dir().ok().and_then(|dir| fs::read_dir(dir).ok()) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path()).ok())
        .filter_map(|text| parse_binding(&text).ok())
        .filter(|binding| same_file(Path::new(&binding.transcript), transcript))
        .filter_map(|binding| {
            Some(OtherSession {
                launched: millis(binding.launched.as_deref()?)?,
                place: Loop {
                    dir: PathBuf::from(&binding.loop_dir),
                    loop_id: binding.loop_id.filter(|id| id != loop_id)?,
                },
                id: binding.session,
            })
        })
        .collect()
}

/// The cuts recorded for `sessions`, each in its own loop's `driver.tsv`.
fn cuts_of<'a>(sessions: impl Iterator<Item = &'a OtherSession>) -> Result<Vec<Cut>, String> {
    let mut found = Vec::new();
    for session in sessions {
        found.extend(
            read_cuts(&session.place.dir)?
                .into_iter()
                .filter(|cut| cut.loop_id == session.place.loop_id && cut.id == session.id),
        );
    }
    Ok(found)
}

/// The cuts of the transcript's loops that launched before `place` did:
/// what its rows must not count again.
fn earlier_cuts(place: &Loop, others: &[OtherSession]) -> Result<Vec<Cut>, String> {
    let Some(first) = first_launch(place)? else {
        return Ok(Vec::new());
    };
    cuts_of(others.iter().filter(|other| other.launched < first))
}

/// Price session `number` (id `key`) of `place` from its transcript's
/// `text` up to `to`, Unix milliseconds, past the cuts of `earlier` loops.
fn price(
    text: &str,
    place: &Loop,
    earlier: &[Cut],
    number: u32,
    key: &str,
    to: i64,
    pricing: &Pricing,
) -> Result<LoopRow, String> {
    let cuts = read_cuts(&place.dir)?;
    let span = driver::span(&cuts, &place.loop_id, key, to).past(earlier);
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
    let read = driver::interval(text, first_launch(place)?, span, pricing)?;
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
    let earlier = earlier_cuts(&place, &other_sessions(&transcript, &place.loop_id))?;
    price(&text, &place, &earlier, number, &key, now, pricing)
}

/// Whether two paths name one file.
fn same_file(one: &Path, other: &Path) -> bool {
    match (fs::canonicalize(one), fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => one == other,
    }
}

/// Where a session launched at `after`, Unix milliseconds, stops for the
/// first of the `others` sessions that launched later: just before the
/// operator's prompt that loop began at, and the index of the prompt's line,
/// or with no prompt between the two launches just before the later one.
/// None when none launched later.
fn next_loop_start(
    others: &[OtherSession],
    text: &str,
    after: i64,
) -> Option<(i64, Option<usize>)> {
    let launched = others
        .iter()
        .map(|other| other.launched)
        .filter(|&launched| launched > after)
        .min()?;
    Some(
        driver::beginning(text, launched)
            .filter(|&(_, time)| time > after)
            .map_or((launched - 1, None), |(index, time)| {
                (time - 1, Some(index))
            }),
    )
}

/// A late record's loop driver row: from the last cut to the last request
/// before the next session's launch (when none launched, `now`, or just
/// before a later loop's beginning in the same transcript), only while
/// no later session has a cut that holds those requests: any cut of a later
/// session of the loop, or a later loop's cut that starts where this
/// session's requests do. Once one has, a session with its own cut is priced
/// again over that cut, which stays as it is; one with none is unpriced,
/// naming the session whose row counts it.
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
    let text = read_transcript(transcript)?;
    let launched = millis(&ours[at].launched);
    let others = other_sessions(transcript, &place.loop_id);
    let earlier = earlier_cuts(&place, &others)?;
    let own = cut_of(key);
    // Where the requests this session could still count start.
    let reached = own.map_or_else(
        || {
            let prompt = first_launch(&place)?.and_then(|first| driver::beginning(&text, first));
            let span = driver::span(&cuts, &place.loop_id, key, now).past(&earlier);
            Ok::<_, String>(span.after.max(prompt.map(|(_, time)| time)))
        },
        |own| Ok(Some(own.to)),
    )?;
    let next = cuts_of(
        others
            .iter()
            .filter(|other| launched.is_some_and(|launched| other.launched > launched)),
    )?
    .into_iter()
    .min_by_key(|cut| cut.from);
    let holder = later
        .iter()
        .find(|row| cut_of(&row.id).is_some())
        .map(|row| row.id.as_str())
        .or_else(|| {
            next.as_ref()
                .filter(|cut| cut.from <= reached)
                .map(|cut| cut.id.as_str())
        });
    if let Some(holder) = holder {
        return own.map_or_else(
            || Ok(LoopRow::Unpriced(counted_in(holder))),
            |own| {
                let span = recorded_span(&cuts, own).past(&earlier);
                price_span(&text, &place, &span, pricing, |_, _| None)
            },
        );
    }
    let (to, end) = later.first().map_or_else(
        || {
            launched
                .and_then(|launched| next_loop_start(&others, &text, launched))
                .map_or((now, None), |(start, end)| (start.min(now), end))
        },
        |row| {
            (
                millis(&row.launched).map_or(now, |launched| launched - 1),
                None,
            )
        },
    );
    let to = next
        .and_then(|cut| cut.from)
        .map_or(to, |from| to.min(from - 1));
    // A request with no time is bounded by its place: only the lines before
    // the later loop's beginning, whose own rows count the rest.
    let text = match end {
        Some(end) => text.lines().take(end).collect::<Vec<_>>().join("\n"),
        None => text,
    };
    price(&text, &place, &earlier, number, key, to, pricing)
}
