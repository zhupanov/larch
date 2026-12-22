//! The loop driver's cost row under protocol 2 (#9158): its transcript by
//! the session's binding, its loop by `run.tsv` or the binding, the loop's
//! beginning by `sessions.tsv`, the cuts in the loop's `driver.tsv`, and
//! the transcript's other loops by their sessions' bindings (#9463).
//! The pricing itself is `larch_core::implement_epic::cost::driver`.

use super::{
    Run,
    bindings::{bindings_dir, read_binding, write_binding},
    ledger::{RUN_TSV, ledger, read_pairs},
    read_optional_file,
    watching::check_transcript,
    write_atomic,
};
use larch_core::implement_epic::{
    bindings::{Binding, parse_binding, transcript_id},
    cost::{
        AgentRow, Driver, Pricing,
        driver::{
            self, Cut, DRIVER_TSV, NO_LOOP, NO_TRANSCRIPT, Span, counted_in, interval_line, millis,
            parse_cuts, recorded_span, render_cuts,
        },
    },
    ledger::LedgerRow,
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
    /// when its recorded cut stands), with the binding to write beside it
    /// when the session has none.
    Priced {
        row: Box<AgentRow>,
        line: String,
        cut: Option<Cut>,
        binding: Option<Box<Binding>>,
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

    /// Record the session's cut in its loop's `driver.tsv`, replaced whole,
    /// after the binding a later loop finds it by; an unpriced row, or one
    /// whose recorded cut stands, records nothing.
    ///
    /// # Errors
    /// Fails on a malformed `driver.tsv` or a file error.
    pub fn record(&self) -> Result<(), String> {
        let Self::Priced {
            cut: Some(cut),
            binding,
            dir,
            ..
        } = self
        else {
            return Ok(());
        };
        if let Some(binding) = binding {
            write_binding(binding)?;
        }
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

/// When session `key` of `place` launched, Unix milliseconds.
fn launch_of(place: &Loop, key: &str) -> Result<Option<i64>, String> {
    Ok(ledger(&place.dir)?
        .iter()
        .find(|row| row.loop_id == place.loop_id && row.id == key)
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

/// The cuts of the `others` sessions that launched before the session
/// launched at `launched` did: what its row must not count again.
fn earlier_cuts(launched: Option<i64>, others: &[OtherSession]) -> Result<Vec<Cut>, String> {
    cuts_of(
        others
            .iter()
            .filter(|other| launched.is_some_and(|launched| other.launched < launched)),
    )
}

/// Price session `number` (id `key`) of `place` over `span` from its
/// transcript's `text`, with the cut to record.
fn price(
    text: &str,
    place: &Loop,
    span: &Span,
    number: u32,
    key: &str,
    pricing: &Pricing,
) -> Result<LoopRow, String> {
    price_span(text, place, span, pricing, |from, untimed| {
        Some(Cut {
            session: number,
            id: key.to_owned(),
            loop_id: place.loop_id.clone(),
            from,
            to: span.to,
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
        binding: None,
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
    let others = other_sessions(&transcript, &place.loop_id);
    let earlier = earlier_cuts(launch_of(&place, &key)?, &others)?;
    let span = driver::span(&read_cuts(&place.dir)?, &place.loop_id, &key, now).past(&earlier);
    price(&text, &place, &span, number, &key, pricing)
}

/// Whether two paths name one file.
fn same_file(one: &Path, other: &Path) -> bool {
    match (fs::canonicalize(one), fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => one == other,
    }
}

/// Where a session launched at `after`, Unix milliseconds, stops for the
/// first of the `others` sessions that launched later, but before `next`,
/// the launch of its own loop's next session: just before the operator's
/// prompt that loop began at, and the index of the prompt's line, or with
/// no prompt between the two launches just before the later one. None when
/// none launched then.
fn next_loop_start(
    others: &[OtherSession],
    text: &str,
    after: i64,
    next: Option<i64>,
) -> Option<(i64, Option<usize>)> {
    let launched = others
        .iter()
        .map(|other| other.launched)
        .filter(|&launched| launched > after && next.is_none_or(|next| launched < next))
        .min()?;
    Some(
        driver::beginning(text, launched)
            .filter(|&(_, time)| time > after)
            .map_or((launched - 1, None), |(index, time)| {
                (time - 1, Some(index))
            }),
    )
}

/// The binding to write for the session of `row`, which has no binding file,
/// to its `transcript`.
fn missing_binding(
    epic: &str,
    place: &Loop,
    row: &LedgerRow,
    number: u32,
    transcript: &Path,
) -> Option<Binding> {
    Some(Binding {
        epic: epic.to_owned(),
        loop_dir: place.dir.display().to_string(),
        session: row.id.clone(),
        number,
        transcript: transcript.display().to_string(),
        transcript_id: transcript_id(transcript.file_name()?.to_str()?)?.to_owned(),
        loop_id: Some(place.loop_id.clone()),
        launched: Some(row.launched.clone()),
        agents: Vec::new(),
    })
}

/// A late record's loop driver row: from the last cut to the last request
/// before the next session's launch or a later loop's beginning in the same
/// transcript, whichever is first (`now` with neither), only while no later
/// session, of this loop or another, has a cut that starts where this
/// session's requests do. Once one has, a session with its own cut is priced
/// again over that cut, which stays as it is; one with none is unpriced,
/// naming the session whose row counts it. A session whose binding file is
/// there but doesn't answer for it, or can't be read, records no cut, since
/// no later loop could find it, and is unpriced as at a checkpoint.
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
    let bound = read_binding(key, epic);
    let Some(place) = loop_of(run, bound.as_ref().ok().and_then(Option::as_ref)) else {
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
    // The cuts of the loop's later sessions, and its others.
    let (mut later_cuts, cuts): (Vec<Cut>, Vec<Cut>) = read_cuts(&place.dir)?
        .into_iter()
        .partition(|cut| cut.loop_id == place.loop_id && later.iter().any(|row| row.id == cut.id));
    let text = read_transcript(transcript)?;
    let launched = millis(&ours[at].launched);
    let others = other_sessions(transcript, &place.loop_id);
    let earlier = earlier_cuts(launched, &others)?;
    later_cuts.extend(cuts_of(others.iter().filter(|other| {
        launched.is_some_and(|launched| other.launched > launched)
    }))?);
    let own = cuts
        .iter()
        .find(|cut| cut.loop_id == place.loop_id && cut.id == key);
    let span_to = |to: i64| driver::span(&cuts, &place.loop_id, key, to).past(&earlier);
    // Where the requests this session could still count start.
    let reached = own.map_or_else(
        || {
            let prompt = first_launch(&place)?.and_then(|first| driver::beginning(&text, first));
            Ok::<_, String>(span_to(now).after.max(prompt.map(|(_, time)| time)))
        },
        |own| Ok(Some(own.to)),
    )?;
    let next = later_cuts.iter().min_by_key(|cut| cut.from);
    if let Some(holder) = next.filter(|cut| cut.from <= reached) {
        return own.map_or_else(
            || Ok(LoopRow::Unpriced(counted_in(&holder.id))),
            |own| {
                let span = recorded_span(&cuts, own).past(&earlier);
                price_span(&text, &place, &span, pricing, |_, _| None)
            },
        );
    }
    let missing = match bound {
        Ok(Some(_)) => None,
        Ok(None) if bindings_dir().is_ok_and(|dir| !dir.join(key).exists()) => {
            missing_binding(epic, &place, ours[at], number, transcript)
        }
        _ => return Ok(LoopRow::Unpriced(NO_TRANSCRIPT.to_owned())),
    };
    let relaunched = later.first().and_then(|row| millis(&row.launched));
    let (to, end) = launched
        .and_then(|launched| next_loop_start(&others, &text, launched, relaunched))
        .map_or_else(
            || (relaunched.map_or(now, |next| next - 1), None),
            |(start, end)| (start.min(now), end),
        );
    let to = next
        .and_then(|cut| cut.from)
        .map_or(to, |from| to.min(from - 1));
    // A request with no time is bounded by its place, only the lines before
    // the later loop's beginning, and by the later cuts that list it.
    let mut span = span_to(to);
    span.counted.extend(
        later_cuts
            .iter()
            .flat_map(|cut| cut.untimed.iter().cloned()),
    );
    let text = match end {
        Some(end) => text.lines().take(end).collect::<Vec<_>>().join("\n"),
        None => text,
    };
    let mut row = price(&text, &place, &span, number, key, pricing)?;
    if let LoopRow::Priced { binding, .. } = &mut row {
        *binding = missing.map(Box::new);
    }
    Ok(row)
}
