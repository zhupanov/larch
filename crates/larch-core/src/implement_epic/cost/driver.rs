//! The loop driver's cost row under protocol 2 (#9158).
//!
//! A session's costs comment prices only the loop driver's requests of
//! that session's interval, so the loop rows of a loop's sessions sum to
//! the driver's spend once. The loop begins at the operator's last prompt
//! at or before its first session's launch: lines before it are skipped
//! before any request is counted or priced. When an earlier loop of the
//! same transcript counted past that prompt, it begins at that loop's last
//! cut instead (#9463). A session's interval is `(from, to]` of request
//! times, `from` the last cut `driver.tsv` records for the loop (the loop's
//! beginning for its first interval, inclusive when it is a prompt).
//! A request with no time counts in the first interval that sees it, and
//! its id is recorded so no later interval counts it again.
//!
//! Every function here is pure; the CLI owns the files and the clock.

use super::{
    AgentFile, AgentRow, LOOP_AGENT, Pricing, Request, Transcript, encode_id, parse_transcript_as,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The loop directory's file of cuts.
pub const DRIVER_TSV: &str = "driver.tsv";

/// `driver.tsv`'s header: one line per session that confirmed a costs
/// comment, `untimed` listing the ids of the requests with no time it
/// counted.
pub const DRIVER_HEADER: &str = "session\tid\tloop\tfrom\tto\tuntimed";

/// The loop driver row's description, and its note in the session table.
pub const DESCRIPTION: &str = "loop driver";

/// The loop driver row's role.
pub const ROLE: &str = "loop";

/// The note of a session whose driver transcript is unknown.
pub const NO_TRANSCRIPT: &str = "loop driver: no transcript bound";

/// The note of a session whose binding or run names no loop.
pub const NO_LOOP: &str = "loop driver: no loop recorded";

/// The note of a session recorded late after a later session's cut.
#[must_use]
pub fn counted_in(id: &str) -> String {
    format!("loop driver: counted in session {id}")
}

/// An RFC 3339 time as Unix milliseconds.
#[must_use]
pub fn millis(text: &str) -> Option<i64> {
    text.trim()
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

/// Unix milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
#[must_use]
pub fn utc_millis(ms: i64) -> String {
    let seconds = super::super::utc_seconds(ms.div_euclid(1000));
    format!(
        "{}.{:03}Z",
        seconds.trim_end_matches('Z'),
        ms.rem_euclid(1000)
    )
}

/// One line of `driver.tsv`: where a session's interval ran.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Cut {
    pub session: u32,
    /// The session's id.
    pub id: String,
    /// The loop's id.
    pub loop_id: String,
    /// The interval's start; none when the loop had neither a prompt nor an
    /// earlier loop's cut to begin at.
    pub from: Option<i64>,
    /// The interval's end: the last confirmed checkpoint's time.
    pub to: i64,
    /// The ids of the requests with no time this session counted.
    pub untimed: Vec<String>,
}

/// Decode a [`encode_id`] id.
#[must_use]
pub fn decode_id(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn time_cell(ms: Option<i64>) -> String {
    ms.map_or_else(|| "-".to_owned(), utc_millis)
}

/// Read `driver.tsv`; empty text is no cuts.
///
/// # Errors
/// Refuses another header, a line of another width, or a malformed cell.
pub fn parse_cuts(text: &str) -> Result<Vec<Cut>, String> {
    let mut lines = text.lines();
    match lines.next() {
        None => return Ok(Vec::new()),
        Some(DRIVER_HEADER) => {}
        Some(other) => return Err(format!("{DRIVER_TSV}: `{other}` is not its header")),
    }
    lines
        .map(|line| {
            let bad = || format!("{DRIVER_TSV}: `{line}` is no cut");
            let cells: Vec<&str> = line.split('\t').collect();
            let [session, id, loop_id, from, to, untimed] = cells[..] else {
                return Err(bad());
            };
            let from = match from {
                "-" => None,
                time => Some(millis(time).ok_or_else(bad)?),
            };
            let untimed = match untimed {
                "-" => Vec::new(),
                list => list
                    .split(',')
                    .map(decode_id)
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(bad)?,
            };
            Ok(Cut {
                session: session.parse().map_err(|_| bad())?,
                id: id.to_owned(),
                loop_id: loop_id.to_owned(),
                from,
                to: millis(to).ok_or_else(bad)?,
                untimed,
            })
        })
        .collect()
}

/// Render `driver.tsv`.
#[must_use]
pub fn render_cuts(cuts: &[Cut]) -> String {
    let mut text = format!("{DRIVER_HEADER}\n");
    for cut in cuts {
        let untimed = if cut.untimed.is_empty() {
            "-".to_owned()
        } else {
            cut.untimed
                .iter()
                .map(|id| encode_id(id))
                .collect::<Vec<_>>()
                .join(",")
        };
        let _ = writeln!(
            text,
            "{}\t{}\t{}\t{}\t{}\t{untimed}",
            cut.session,
            cut.id,
            cut.loop_id,
            time_cell(cut.from),
            utc_millis(cut.to)
        );
    }
    text
}

/// Replace the session's line, or add it.
pub fn record(cuts: &mut Vec<Cut>, cut: Cut) {
    match cuts.iter_mut().find(|known| known.id == cut.id) {
        Some(known) => *known = cut,
        None => cuts.push(cut),
    }
}

/// Where a session's interval runs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Span {
    /// The last cut of another session of the loop, or of an earlier session
    /// of the transcript's other loops; none: the interval starts at the loop's prompt,
    /// inclusive.
    pub after: Option<i64>,
    /// The interval's end, inclusive.
    pub to: i64,
    /// Untimed request ids other sessions, of the loop or of the
    /// transcript's other loops, already counted.
    pub counted: BTreeSet<String>,
    /// When set, the only untimed request ids it counts: a recorded cut
    /// priced again.
    pub only: Option<BTreeSet<String>>,
}

impl Span {
    /// The span without what `earlier`, the cuts of the earlier sessions of
    /// the transcript's other loops, already counted: it starts at their last `to` when that is
    /// later than its own start.
    #[must_use]
    pub fn past(mut self, earlier: &[Cut]) -> Self {
        let last = earlier.iter().map(|cut| cut.to.min(self.to)).max();
        self.after = self.after.max(last);
        self.counted
            .extend(earlier.iter().flat_map(|cut| cut.untimed.iter().cloned()));
        self
    }
}

/// The span of session `id` of loop `loop_id` up to `to`: from the latest
/// `to` of the loop's other sessions' cuts.
#[must_use]
pub fn span(cuts: &[Cut], loop_id: &str, id: &str, to: i64) -> Span {
    let others = || {
        cuts.iter()
            .filter(|cut| cut.loop_id == loop_id && cut.id != id)
    };
    Span {
        after: others().map(|cut| cut.to).max(),
        to,
        counted: others()
            .flat_map(|cut| cut.untimed.iter().cloned())
            .collect(),
        only: None,
    }
}

/// The span of a session's recorded cut `own`, as its last checkpoint
/// counted it.
///
/// It runs from the latest `to` of the loop's other cuts that end before
/// it to its own `to`, and counts only the untimed requests it recorded.
#[must_use]
pub fn recorded_span(cuts: &[Cut], own: &Cut) -> Span {
    Span {
        after: cuts
            .iter()
            .filter(|cut| cut.loop_id == own.loop_id && cut.id != own.id && cut.to < own.to)
            .map(|cut| cut.to)
            .max(),
        to: own.to,
        counted: BTreeSet::new(),
        only: Some(own.untimed.iter().cloned().collect()),
    }
}

/// The loop's beginning in a driver transcript: the index of the last line
/// that is the operator's prompt at or before `launched` (Unix
/// milliseconds), and its time.
#[must_use]
pub fn beginning(text: &str, launched: i64) -> Option<(usize, i64)> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let entry = serde_json::from_str::<Value>(line).ok()?;
            if !super::is_prompt(&entry) {
                return None;
            }
            let time = millis(entry.get("timestamp")?.as_str()?)?;
            (time <= launched).then_some((index, time))
        })
        .last()
}

/// One session's loop driver row, and where its interval ran.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Interval {
    pub row: AgentRow,
    /// The interval's start: the later of the span's and the loop's prompt.
    pub from: Option<i64>,
    /// The ids of its requests with no time.
    pub untimed: Vec<String>,
}

/// Price the loop driver's requests of `span` in its transcript `text`,
/// whose loop's first session launched at `launched` (Unix milliseconds;
/// none: nothing is skipped).
///
/// # Errors
/// Fails on an unpriced model or a non-standard tier among the lines from
/// the loop's beginning on.
pub fn interval(
    text: &str,
    launched: Option<i64>,
    span: &Span,
    pricing: &Pricing,
) -> Result<Interval, String> {
    let begun = launched.and_then(|launched| beginning(text, launched));
    let kept: Vec<&str> = text
        .lines()
        .skip(begun.map_or(0, |(index, _)| index))
        .collect();
    let inside = |time: i64| time <= span.to && span.after.is_none_or(|after| time > after);
    let mut read = parse_transcript_as(&kept.join("\n"), 2)?;
    let mut untimed = Vec::new();
    let requests: Vec<Request> = std::mem::take(&mut read.requests)
        .into_iter()
        .filter(|request| match millis(&request.time) {
            Some(time) => inside(time),
            None if span.counted.contains(&request.id) => false,
            None if span
                .only
                .as_ref()
                .is_some_and(|only| !only.contains(&request.id)) =>
            {
                false
            }
            None => {
                untimed.push(request.id.clone());
                true
            }
        })
        .collect();
    // A gap of a request is the interval's when the request is; any other when
    // the times it lies between let it fall inside.
    read.gaps.retain(|gap| {
        gap.request.as_ref().map_or_else(
            || {
                let (from, to) = gap.between;
                from.is_none_or(|from| from <= span.to)
                    && span
                        .after
                        .is_none_or(|after| to.is_none_or(|to| to > after))
            },
            |id| requests.iter().any(|request| request.id == *id),
        )
    });
    // Starts and notices count on the interval's own lines.
    let window: Vec<&str> = kept
        .iter()
        .copied()
        .filter(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|entry| millis(entry.get("timestamp")?.as_str()?))
                .is_some_and(inside)
        })
        .collect();
    let counts = parse_transcript_as(&window.join("\n"), 2)?;
    let transcript = Transcript {
        requests,
        started: BTreeSet::new(),
        starts: counts.starts,
        notices: counts.notices,
        gaps: read.gaps,
        fault: None,
    };
    let file = AgentFile {
        id: LOOP_AGENT.to_owned(),
        description: DESCRIPTION.to_owned(),
        ..AgentFile::default()
    };
    let mut row = super::row(&file, &transcript, pricing, &[]);
    super::check_priced(std::slice::from_ref(&row))?;
    "-".clone_into(&mut row.item);
    ROLE.clone_into(&mut row.role);
    Ok(Interval {
        row,
        from: span.after.max(begun.map(|(_, time)| time)),
        untimed,
    })
}

/// The costs comment's line after the loop driver's row:
/// `driver-interval <loop id> <from> <to>`, UTC to the millisecond, `from`
/// `-` when the loop had neither a prompt nor an earlier loop's cut to
/// begin at.
#[must_use]
pub fn interval_line(loop_id: &str, from: Option<i64>, to: i64) -> String {
    format!(
        "driver-interval {loop_id} {} {}",
        time_cell(from),
        utc_millis(to)
    )
}

/// A [`interval_line`] read back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntervalLine {
    pub loop_id: String,
    /// `None` for `-`.
    pub from: Option<String>,
    pub to: String,
}

/// Read a [`interval_line`] back.
#[must_use]
pub fn parse_interval_line(line: &str) -> Option<IntervalLine> {
    match line.split(' ').collect::<Vec<_>>().as_slice() {
        ["driver-interval", loop_id, from, to] if super::super::is_token(loop_id) => {
            millis(to)?;
            let from = match *from {
                "-" => None,
                time => {
                    millis(time)?;
                    Some(time.to_owned())
                }
            };
            Some(IntervalLine {
                loop_id: (*loop_id).to_owned(),
                from,
                to: (*to).to_owned(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
