//! A hand-back whose recording has begun and has no receipt yet (#9790).
//!
//! `record` keeps this before it changes the state: which hand-back of which
//! owner it is, and the step's row as it was, after each move and at the end.
//! Until the receipt the row counts as it was at the start, so nothing acts
//! on a state in between, and a run again makes the same moves from there.

use super::super::{
    ops::RunLists,
    table::{Review, StateTable, Step, StepKind, StepState},
};
use super::{
    Verdict,
    recording::{Move, RecordLine, finish, make, utc_nanos},
    remainder::Chosen,
    v2::OwnerHandbackV2,
};
use serde::{Deserialize, Serialize};

/// The format this larch writes, and the only one it reads.
const VERSION: u32 = 1;

/// A question as it was asked: its ref alone may name another one later.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Asked {
    pub reference: String,
    /// When its waiting row was added.
    pub since: String,
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unclear: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    question: Option<Asked>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rest: Vec<Chosen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    landing: Option<LandingEffects>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown: Option<Shown>,
}

/// What the forge showed of a `merged` hand-back (#9788), which its file does
/// not have; [`Unfinished::verdict`] is then what became of its verdict.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Shown {
    pub heads: Vec<String>,
    pub commits: Vec<String>,
    pub landing: Option<String>,
}

/// What the recording of a landing's result (#9787) does besides its rows,
/// all of it read from the forge before the first effect.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct LandingEffects {
    /// The attempt whose result it is, or the job of an older larch.
    pub attempt: String,
    /// The head it adopts for each PR that moved: the one it tested.
    pub heads: Vec<(String, String)>,
    /// The text of its repair round's findings file.
    pub findings: Option<String>,
    /// That round, kept before it is reserved.
    pub round: Option<u32>,
    /// The digest of the findings an older larch wrote there, their `heads:`
    /// line stale: the one text there that these may replace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<String>,
    /// An older larch counted the red and took the step back to `review`.
    pub counted: bool,
    /// An owner was already asked about this very missing CI.
    pub asked: bool,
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
    /// Why only the operator can tell how far an earlier larch got.
    pub unclear: Option<String>,
    /// The question that asks it.
    pub question: Option<Asked>,
    /// The steps the recording leaves the rest of the issue to, once chosen.
    pub rest: Vec<Chosen>,
    /// Set for a landing's result, unset for a hand-back.
    pub landing: Option<LandingEffects>,
    /// Set for a `merged` hand-back held to the forge.
    pub shown: Option<Shown>,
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
            unclear: self.unclear.clone(),
            question: self.question.clone(),
            rest: self.rest.clone(),
            landing: self.landing.clone(),
            shown: self.shown.clone(),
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
            unclear: form.unclear,
            question: form.question,
            rest: form.rest,
            landing: form.landing,
            shown: form.shown,
        })
    }

    /// Whether `receipt`, the last line of the step's `recorded.tsv`, is this
    /// recording's: it is finished then.
    #[must_use]
    pub fn finished_by(&self, receipt: Option<&RecordLine>) -> bool {
        receipt
            .filter(|line| line.digest == self.digest)
            .is_some_and(|line| self.began <= line.when)
    }

    /// Give the `merged` hand-back it is of what the forge showed when it
    /// began: a run again goes on from that, never from the file's own claim.
    pub fn restore(&self, handback: &mut OwnerHandbackV2) {
        let Some(shown) = &self.shown else { return };
        let owner = &mut handback.owner;
        if self.verdict == Verdict::Agreed.as_str() {
            owner.verdict = Verdict::Agreed;
        }
        owner.head.clone_from(&shown.heads);
        owner.merged.clone_from(&shown.commits);
        owner.landing.clone_from(&shown.landing);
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

    /// Refuse a step whose issue or kind is not the one it had when the
    /// recording began: its forge steps would go to another issue.
    ///
    /// # Errors
    /// Says what it was and what it is.
    pub fn admit_step(&self, row: &Step) -> Result<(), String> {
        let named = |kind: StepKind, issue: Option<&str>| {
            format!(
                "the {} step of {}",
                kind.as_str(),
                issue.unwrap_or("no issue")
            )
        };
        let start = &self.rows[0];
        if (start.kind, &start.issue) == (row.kind, &row.issue) {
            return Ok(());
        }
        Err(format!(
            "it was {} when the recording began, and is {} now",
            named(start.kind, start.issue.as_deref()),
            named(row.kind, row.issue.as_deref())
        ))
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
/// hand-back that has no receipt. Each row is the step's as it was before.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Earlier {
    /// Nothing that a recording from the state as it is would repeat.
    Nothing,
    /// The state is saved, its reds counted.
    Saved(Box<Step>),
    /// The step is on the hand-back's way or at its end, and its reds are not
    /// counted.
    Moved(Box<Step>),
    /// Whether its reds are counted, or whether it began in review as its
    /// `blocking: -` needs, can't be told: why.
    Unclear(Box<Step>, String),
}

/// Read what an earlier larch left of `handback` in the step's `row`. It is
/// `marked` when the step's mark of a recorded hand-back is later than this
/// one: that larch wrote it right after it saved the state.
#[must_use]
pub fn earlier(row: &Step, handback: &OwnerHandbackV2, marked: bool) -> Earlier {
    let owner = &handback.owner;
    let end = match owner.verdict {
        Verdict::Merged => Some((StepState::Merged, StepState::Review)),
        Verdict::Agreed | Verdict::ReviewRequired => Some((StepState::Agreed, StepState::Review)),
        Verdict::AlreadyDone => Some((StepState::Done, StepState::Doing)),
        Verdict::Escalate | Verdict::More => None,
    };
    let reds = owner.red_after;
    let kept = |(given, kept): (&String, &String)| given == "-" || given == kept;
    // A field the hand-back leaves out keeps the row's; an `already-done` is
    // for a step with no PR.
    let omits = |given: &[String]| given.is_empty() && owner.verdict != Verdict::AlreadyDone;
    let prs = omits(&owner.mr) || row.mr == owner.mr;
    let heads = omits(&owner.head)
        || row.head.len() == owner.head.len() && owner.head.iter().zip(&row.head).all(kept);
    let past = row.state.is_finished() || row.state == StepState::Merged;
    // That larch saved the agreement of a `merged` before its merge.
    let between = owner.verdict == Verdict::Merged && row.state == StepState::Agreed;
    let there = prs && heads && end.map_or(!past, |(end, _)| row.state == end || between);
    let mut start = Box::new(row.clone());
    if let Some((_, before)) = end.filter(|_| there) {
        start.state = before;
        start.review = Review::None;
    }
    // The reds were added last, and fewer than the hand-back's prove its own
    // are not among them.
    let counted = there && !between && row.red_after >= reds;
    if marked && counted && (reds > 0 || end.is_some()) {
        start.red_after -= reds;
        return Earlier::Saved(start);
    }
    // A later owner's hand-back may be at the heads of an agreement recorded
    // whole before it, and must not pass for one begun in review.
    let excepted =
        there && end.is_some() && owner.verdict != Verdict::AlreadyDone && owner.blocking.is_none();
    if reds > 0 && (marked || counted) || excepted {
        let tail = if reds > 0 {
            format!("begun to record it, its {reds} red(s) counted")
        } else {
            "begun to record it, the step in review".to_owned()
        };
        let why = format!(
            "`{}` is {} at this hand-back's heads with red_after {}, and nothing says whether an earlier larch had {tail}",
            row.name, row.state, row.red_after
        );
        return Earlier::Unclear(start, why);
    }
    if there && end.is_some() {
        return Earlier::Moved(start);
    }
    Earlier::Nothing
}

#[cfg(test)]
mod tests;
