//! The steps' timeline lines in order, and the line each wait is timed to.

use super::{
    helpers::UNKNOWN,
    run::{RUN_LABEL, Row, Run, STATE_FILE, cell},
};
use crate::{
    audit_epic_run::read::TIMELINE_FILE,
    implement_epic::{
        parse_utc,
        timeline::{Text, parse},
    },
};

/// Whether `phase` is `own <n>`, an owner start in larch version 58's log.
#[must_use]
pub fn is_own_phase(phase: &str) -> bool {
    owner_number(phase).is_some()
}

/// The number and the reason of the owner's start that a line logs: a note
/// `own <n>: <reason>`, whatever its reason starts with, or larch version 58's
/// line of phase `own <n>`.
#[must_use]
pub fn owner_start<'a>(phase: &str, text: &'a str) -> Option<(u32, &'a str)> {
    if phase == "note" {
        let (owner, reason) = text.split_once(": ")?;
        return Some((owner_number(owner)?, reason));
    }
    Some((owner_number(phase)?, text))
}

/// The `<n>` of `own <n>`.
fn owner_number(owner: &str) -> Option<u32> {
    owner.strip_prefix("own ")?.parse().ok()
}

/// One line of a step's log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Line {
    /// The session whose timeline comment holds it.
    pub session: String,
    pub step: String,
    /// Its UTC time, in Unix seconds.
    pub time: i64,
    pub phase: String,
    pub text: String,
}

impl Line {
    /// Whether it is an owner's context reading, a `note` of the form
    /// `context <verdict> <context> <requests>: <description>`.
    #[must_use]
    pub fn is_reading(&self) -> bool {
        self.phase == "note" && matches!(parse("note", &self.text), Ok(Some(Text::Context(_))))
    }

    /// Whether it says that its step was agreed.
    #[must_use]
    pub fn is_agreement(&self) -> bool {
        match self.phase.as_str() {
            "agreed" => true,
            "note" => self.text.starts_with("agreed "),
            "end" => self.text.starts_with("agreed"),
            _ => false,
        }
    }
}

/// Every step's lines, the run's own and those of no step (`-`) left out.
///
/// They stand by the step's place in the state table, the steps it lacks after
/// them by name, then by time. Lines of one second keep the order they were
/// recorded in.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Timeline {
    pub lines: Vec<Line>,
}

impl Timeline {
    /// Of the steps `run` holds, which [`Run::select`] may have cut.
    #[must_use]
    pub fn sorted(run: &Run) -> Self {
        Self::of(run.rows(STATE_FILE), run.rows(TIMELINE_FILE))
    }

    /// Of every step of the epic, whichever sessions `run` was cut to.
    #[must_use]
    pub fn whole(run: &Run) -> Self {
        Self::of(run.whole(STATE_FILE), run.whole(TIMELINE_FILE))
    }

    fn of(state: &[Row], timeline: &[Row]) -> Self {
        let place = |step: &str| {
            state
                .iter()
                .position(|row| cell(row, "step") == step)
                .unwrap_or(state.len())
        };
        let mut lines: Vec<Line> = timeline
            .iter()
            .filter(|row| ![RUN_LABEL, UNKNOWN].contains(&cell(row, "label")))
            .filter_map(|row| {
                Some(Line {
                    session: cell(row, "session").to_owned(),
                    step: cell(row, "label").to_owned(),
                    time: parse_utc(cell(row, "time"))?,
                    phase: cell(row, "phase").to_owned(),
                    text: cell(row, "text").to_owned(),
                })
            })
            .collect();
        lines.sort_by_cached_key(|line| (place(&line.step), line.step.clone(), line.time));
        Self { lines }
    }

    /// The first line after line `i` that isn't a reading of its step.
    #[must_use]
    pub fn past(&self, i: usize) -> Option<usize> {
        let step = &self.lines[i].step;
        (i + 1..self.lines.len()).find(|&next| {
            let line = &self.lines[next];
            line.step != *step || !line.is_reading()
        })
    }

    /// The line that ends the wait of line `i`: the next of its step past the
    /// readings logged as the wait began, which carry the wait's time and not
    /// their own. `None` for a wait with only readings after it, and for a
    /// line of another phase.
    #[must_use]
    pub fn till(&self, i: usize) -> Option<usize> {
        let line = &self.lines[i];
        self.past(i)
            .filter(|&next| line.phase == "wait" && self.lines[next].step == line.step)
    }

    /// For each line, the line its time runs to: the next of its step, and for
    /// a wait [`Self::till`]'s. `None` for a step's last line, and for the
    /// readings logged as a wait begins.
    #[must_use]
    pub fn until(&self) -> Vec<Option<usize>> {
        let mut until = vec![None; self.lines.len()];
        let mut i = 0;
        while i < self.lines.len() {
            if self.lines[i].phase == "wait" {
                until[i] = self.till(i);
                i = self.past(i).unwrap_or(self.lines.len());
            } else {
                until[i] = self
                    .lines
                    .get(i + 1)
                    .filter(|next| next.step == self.lines[i].step)
                    .map(|_| i + 1);
                i += 1;
            }
        }
        until
    }
}

#[cfg(test)]
mod tests {
    use super::{Line, Timeline};

    fn timeline(lines: &[(&str, &str, &str)]) -> Timeline {
        Timeline {
            lines: (0..)
                .zip(lines)
                .map(|(time, (step, phase, text))| Line {
                    session: "k".to_owned(),
                    step: (*step).to_owned(),
                    time,
                    phase: (*phase).to_owned(),
                    text: (*text).to_owned(),
                })
                .collect(),
        }
    }

    const READING: &str = "context go-on 74828 4: s1 own";

    #[test]
    fn a_wait_is_timed_past_the_readings_logged_as_it_begins() {
        let waited = timeline(&[
            ("s1", "wait", "acme/app#4 0123"),
            ("s1", "note", READING),
            ("s1", "note", "context fixer 150001 9: s1 own"),
            ("s1", "pipeline", "green"),
            ("s1", "note", "context is short"),
        ]);
        assert_eq!(waited.past(0), Some(3));
        assert_eq!(waited.till(0), Some(3));
        assert_eq!(waited.till(3), None, "a pipeline line is no wait");
        assert_eq!(waited.past(3), Some(4), "a note in another form counts");
        assert_eq!(waited.past(4), None);
    }

    #[test]
    fn a_wait_with_only_readings_after_it_has_no_time() {
        let last = timeline(&[("s1", "wait", "acme/app#4 0123"), ("s1", "note", READING)]);
        assert_eq!((last.past(0), last.till(0)), (None, None));
        let another = timeline(&[
            ("s1", "wait", "acme/app#4 0123"),
            ("s1", "note", READING),
            ("s2", "note", READING),
        ]);
        assert_eq!(another.past(0), Some(2), "another step's reading");
        assert_eq!(another.till(0), None);
        assert_eq!(another.until(), [None, None, None]);
    }

    #[test]
    fn a_line_runs_to_the_next_of_its_step_and_a_waits_reading_has_no_time() {
        let lines = timeline(&[
            ("s1", "start", "s1 own"),
            ("s1", "note", READING),
            ("s1", "wait", "acme/app#4 0123"),
            ("s1", "note", READING),
            ("s1", "note", READING),
            ("s1", "wait", "acme/app#4 4567"),
            ("s1", "pipeline", "green"),
            ("s2", "wait", "acme/app#5 0123"),
        ]);
        let ends = [Some(1), Some(2), Some(5), None, None, Some(6), None, None];
        assert_eq!(lines.until(), ends);
    }
}
