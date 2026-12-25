//! A hand-back whose recording has begun and has no receipt yet (#9790).
//!
//! `record` keeps this before it changes the state: which hand-back of which
//! owner it is, and the step's row as it was, after each move and at the end.
//! Until the receipt the row counts as it was at the start, so nothing acts
//! on a state in between, and a run again makes the same moves from there.

use super::super::{
    ops::RunLists,
    table::{StateTable, Step, StepState},
};
use super::{
    Verdict,
    recording::{Move, RecordLine, finish, make, utc_nanos},
    v2::OwnerHandbackV2,
};
use serde::{Deserialize, Serialize};

/// The format this larch writes, and the only one it reads.
const VERSION: u32 = 1;

/// The file as it is written.
#[derive(Deserialize, Serialize)]
struct Form {
    version: u32,
    run: String,
    digest: String,
    owner: String,
    verdict: String,
    began: String,
    moves: Vec<String>,
    whole: bool,
    /// A protocol-2 state table of the rows, the first being the start.
    rows: String,
}

/// One unfinished recording.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unfinished {
    /// The run directory whose state `rows` are of.
    pub run: String,
    /// The hand-back's [`super::recording::digest`].
    pub digest: String,
    /// The step's newest owner when the recording began, or `-`.
    pub owner: String,
    pub verdict: String,
    pub began: jiff::Timestamp,
    /// The moves, as an `unrecorded` line names them.
    pub moves: Vec<String>,
    /// Whether the last of `rows` is the end: no move was refused.
    pub whole: bool,
    /// The step's row at the start, after each move, and at the end.
    pub rows: Vec<Step>,
}

/// Put the cells a recording sets from `from` into `to`; the plan's cells and
/// the note, which others may set meanwhile, stay.
fn put(to: &mut Step, from: &Step) {
    to.state = from.state;
    to.mr.clone_from(&from.mr);
    to.head.clone_from(&from.head);
    to.review = from.review;
    to.rounds = from.rounds;
    to.blocking = from.blocking;
    to.other = from.other;
    to.capped = from.capped;
    to.red_after = from.red_after;
    to.decided_alone = from.decided_alone;
}

/// Whether the cells a recording sets are the same in both rows.
fn same(one: &Step, two: &Step) -> bool {
    let mut copy = one.clone();
    put(&mut copy, two);
    copy == *one
}

impl Unfinished {
    #[must_use]
    pub fn render(&self) -> String {
        let table = StateTable {
            steps: self.rows.clone(),
            protocol: 2,
        };
        let form = Form {
            version: VERSION,
            run: self.run.clone(),
            digest: self.digest.clone(),
            owner: self.owner.clone(),
            verdict: self.verdict.clone(),
            began: utc_nanos(self.began),
            moves: self.moves.clone(),
            whole: self.whole,
            rows: table.render(),
        };
        // Strings, a number and a flag always serialize.
        serde_json::to_string_pretty(&form).unwrap_or_default() + "\n"
    }

    /// # Errors
    /// Refuses a text that is no unfinished recording this larch can read.
    pub fn parse(text: &str) -> Result<Self, String> {
        let form: Form = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if form.version != VERSION {
            return Err(format!("its version is {}, not {VERSION}", form.version));
        }
        let rows = StateTable::parse_rows_for(&form.rows, 2)?.steps;
        if rows.is_empty() {
            return Err("it has no row".to_owned());
        }
        Ok(Self {
            run: form.run,
            digest: form.digest,
            owner: form.owner,
            verdict: form.verdict,
            began: form
                .began
                .parse()
                .map_err(|error: jiff::Error| error.to_string())?,
            moves: form.moves,
            whole: form.whole,
            rows,
        })
    }

    /// Whether `receipt`, the last line of the step's `recorded.tsv`, is this
    /// recording's: it is finished then.
    #[must_use]
    pub fn finished_by(&self, receipt: Option<&RecordLine>) -> bool {
        receipt.is_some_and(|line| line.digest == self.digest && line.when >= self.began)
    }

    /// Whether `row` is one this recording leaves.
    #[must_use]
    pub fn explains(&self, row: &Step) -> bool {
        self.rows.iter().any(|known| same(known, row))
    }

    /// Whether `row` is the recording's end, saved.
    #[must_use]
    pub fn saved(&self, row: &Step) -> bool {
        self.whole
            && self.rows.len() > 1
            && !same(&self.rows[0], row)
            && self.rows.last().is_some_and(|end| same(end, row))
    }

    /// Give `row` its cells from before the recording, when it is one the
    /// recording leaves.
    pub fn hide(&self, row: &mut Step) {
        if self.explains(row) {
            put(row, &self.rows[0]);
        }
    }

    /// The other way round, for a row about to be saved: when its reader left
    /// what [`Self::hide`] gave it, it keeps what is `saved` of the recording.
    pub fn keep(&self, row: &mut Step, saved: &Step) {
        if same(&self.rows[0], row) && self.explains(saved) {
            put(row, saved);
        }
    }

    /// Refuse a hand-back that is not the one whose recording began.
    ///
    /// # Errors
    /// Says which of its text and its owner differs.
    pub fn admit(&self, digest: &str, owner: &str) -> Result<(), String> {
        if self.digest != digest {
            return Err("handback.md is not the hand-back whose recording began".to_owned());
        }
        if self.owner != owner {
            return Err(format!(
                "the hand-back whose recording began is `{}`'s, and the step's newest owner is `{owner}`",
                self.owner
            ));
        }
        Ok(())
    }

    /// What the recording still has to do, the step's row being `row`.
    #[must_use]
    pub fn left(&self, row: Option<&Step>) -> String {
        if row.is_some_and(|row| self.saved(row)) {
            return "the state is saved; left its waiting row, the step's files and the receipt"
                .to_owned();
        }
        format!("left {}, then the receipt", self.moves.join(", "))
    }
}

/// The rows a recording leaves: `start` in `table` as it is, after each move,
/// and at the end; and whether no move was refused.
#[must_use]
pub fn rows(
    table: &StateTable,
    lists: &RunLists,
    handback: &OwnerHandbackV2,
    moves: &[Move],
) -> (Vec<Step>, bool) {
    let (mut table, mut lists) = (table.clone(), lists.clone());
    let name = &handback.owner.step;
    let mut rows: Vec<Step> = table.get(name).cloned().into_iter().collect();
    for next in moves {
        match make(&mut table, &mut lists, handback, next) {
            Ok(false) => {}
            Ok(true) => rows.extend(table.get(name).cloned()),
            Err(_) => return (rows, false),
        }
    }
    let whole = finish(&mut table, &mut lists, handback).is_ok();
    rows.extend(table.get(name).cloned());
    (rows, whole)
}

/// What a larch before #9790, which kept no [`Unfinished`], left of a
/// hand-back that has no receipt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Earlier {
    /// Nothing that a recording from the state as it is would repeat.
    Nothing,
    /// The state is saved, its reds counted: the row before it.
    Saved(Box<Step>),
    /// What it left can't be told: why.
    Unclear(String),
}

/// What a run's files say of an earlier recording of a hand-back.
#[derive(Clone, Copy, Debug)]
pub struct Traces {
    /// The step's mark of a recorded hand-back is later than this one: the
    /// earlier larch wrote it right after it saved the state.
    pub marked: bool,
    /// A receipt of the same text, an earlier owner's, is the step's last.
    pub recorded: bool,
    /// The step is off the running list, which the earlier larch saved right
    /// after the state; a step given up is off it too.
    pub unlisted: bool,
    /// A waiting row of the PR holds the step.
    pub approval: bool,
}

/// Read what an earlier larch left of `handback` in the step's `row`.
#[must_use]
pub fn earlier(row: &Step, handback: &OwnerHandbackV2, traces: Traces) -> Earlier {
    let owner = &handback.owner;
    let (end, before) = match owner.verdict {
        Verdict::Merged => (Some(StepState::Merged), StepState::Review),
        Verdict::Agreed | Verdict::ReviewRequired => (Some(StepState::Agreed), StepState::Review),
        Verdict::AlreadyDone => (Some(StepState::Done), StepState::Doing),
        Verdict::Escalate | Verdict::More => (None, row.state),
    };
    let reds = owner.red_after;
    // A review the hand-back does not carry again is admitted in review alone.
    let review = end.is_some() && before == StepState::Review && owner.blocking.is_none();
    if reds == 0 && !review {
        return Earlier::Nothing;
    }
    let heads = || {
        let kept = |(given, kept): (&String, &String)| given == "-" || given == kept;
        row.head.len() == owner.head.len() && owner.head.iter().zip(&row.head).all(kept)
    };
    let there = end.is_none_or(|end| row.state == end) && row.mr == owner.mr && heads();
    if traces.marked && there && row.red_after >= reds {
        let mut start = row.clone();
        start.red_after -= reds;
        start.state = before;
        return Earlier::Saved(Box::new(start));
    }
    if traces.recorded && !traces.marked {
        return Earlier::Nothing;
    }
    let owed = owner.verdict == Verdict::ReviewRequired && review && !traces.approval;
    let counted = reds > 0 && (traces.marked || there && (end.is_some() || traces.unlisted));
    if counted || there && owed {
        return Earlier::Unclear(format!(
            "`{}` is {} at this hand-back's heads with red_after {}, and nothing says whether an earlier larch had begun to record it, its {reds} red(s) counted",
            row.name, row.state, row.red_after
        ));
    }
    Earlier::Nothing
}

#[cfg(test)]
mod tests;
