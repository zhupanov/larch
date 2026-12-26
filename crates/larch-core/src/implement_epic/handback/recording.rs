//! Protocol 2's recording of an owner hand-back (#9173): once, whole, or
//! with a clear remainder.
//!
//! The moves are a plan the CLI walks in order, each made from the state as
//! it is at that moment and skipped when the state has it already, so a run
//! after a forge failure makes only the moves left. What adds to the state
//! (`red_after`) is added once every move is made. A hand-back recorded whole
//! leaves a record line, and the same file not written since is a replay.

use super::super::{
    elsewhere::Elsewhere,
    ops::{Effect, Op, RunLists, apply, remove},
    table::{StateTable, Step, StepState, WaitingRow},
};
use super::{Verdict, approval_row, record_lines, set_kept_fields, v2::OwnerHandbackV2};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// One move of a recording, in the order the plan makes them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Move {
    /// `mr`, `head`, the counts and `decided_alone`; never `red_after`.
    Fields,
    /// To `review`.
    Review,
    /// To `agreed`.
    Agreed,
    /// To `merged`.
    Merged,
    /// The approval row of a `review-required` landing.
    Approval,
    /// Forge: read the PR an `already-done` names and require it merged.
    ReadMerged(String),
    /// The why of a `done` with no PR, in the step's log.
    LogWhy(String),
    /// Forge: the note on the step's issue, posted once.
    Note,
    /// Forge: the issue's status, closed once every step sharing it is.
    Status,
    /// The move `already-done <PR>`.
    AlreadyDone(String),
    /// The move `done <why>`.
    Done(String),
}

impl Move {
    /// Whether the move calls the forge.
    #[must_use]
    pub const fn calls_forge(&self) -> bool {
        matches!(self, Self::ReadMerged(_) | Self::Note | Self::Status)
    }

    /// The move as the `unrecorded` line names it.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Fields => "the fields".to_owned(),
            Self::Review => "review".to_owned(),
            Self::Agreed => "agreed".to_owned(),
            Self::Merged => "merged".to_owned(),
            Self::Approval => "the approval row".to_owned(),
            Self::ReadMerged(pr) => format!("the read of {pr}"),
            Self::LogWhy(_) => "the why logged".to_owned(),
            Self::Note => "the note".to_owned(),
            Self::Status => "the issue's status".to_owned(),
            Self::AlreadyDone(pr) => format!("already-done {pr}"),
            Self::Done(_) => "done".to_owned(),
        }
    }
}

/// The moves of a prepared hand-back ([`super::v2::prepare`]), in order:
/// the fields; to `review`; to `agreed`; to `merged`, or the approval row;
/// or, for an `already-done`, its forge steps and then its move.
#[must_use]
pub fn moves(handback: &OwnerHandbackV2) -> Vec<Move> {
    let owner = &handback.owner;
    let mut moves = vec![Move::Fields];
    match owner.verdict {
        Verdict::Agreed | Verdict::Merged | Verdict::ReviewRequired => {
            moves.extend([Move::Review, Move::Agreed]);
            match owner.verdict {
                Verdict::Merged => moves.push(Move::Merged),
                Verdict::ReviewRequired => moves.push(Move::Approval),
                _ => {}
            }
        }
        Verdict::Escalate | Verdict::More if owner.blocking.is_some() => moves.push(Move::Review),
        Verdict::Escalate | Verdict::More => {}
        Verdict::AlreadyDone => match (&handback.done_why, &owner.done_by) {
            (Some(why), _) => moves.extend([
                Move::LogWhy(why.clone()),
                Move::Note,
                Move::Status,
                Move::Done(why.clone()),
            ]),
            (None, pr) => {
                let pr = pr.clone().unwrap_or_default();
                moves.extend([
                    Move::ReadMerged(pr.clone()),
                    Move::Note,
                    Move::Status,
                    Move::AlreadyDone(pr),
                ]);
            }
        },
    }
    moves
}

/// The merge at another head that ended the owner's landing, or that the
/// forge showed of a `merged` hand-back, whose `merged` then has its commit
/// (#9788).
#[must_use]
pub fn merged_elsewhere(handback: &OwnerHandbackV2) -> Option<Elsewhere> {
    let owner = &handback.owner;
    let landing = owner.landing.as_deref()?;
    let mut merge = Elsewhere::blocked(landing.strip_prefix("blocked ")?, "")?;
    let mut merged = owner.mr.iter().zip(&owner.merged);
    if let Some((_, commit)) = merged.find(|(pr, _)| **pr == merge.pr) {
        merge.commit.clone_from(commit);
    }
    Some(merge)
}

/// Why a hand-back may not change the PRs or heads of its `row`: they are
/// agreed, and new ones pass the gate only from `review`.
///
/// # Errors
/// The refusal, naming both and the way on.
pub fn refuse_unreviewed(row: &Step, handback: &OwnerHandbackV2) -> Result<(), String> {
    let owner = &handback.owner;
    let changed = !owner.mr.is_empty() && (owner.mr != row.mr || owner.head != row.head);
    if !matches!(row.state, StepState::Agreed | StepState::Merged) || !changed {
        return Ok(());
    }
    let way = if row.state == StepState::Agreed {
        format!(
            "return it with `step review {}` and record this hand-back again, so its gate judges them",
            row.name
        )
    } else {
        "its merge is recorded, and nothing was changed".to_owned()
    };
    Err(format!(
        "step {} is {} at [{}] {}, and the hand-back names [{}] {}: {way}",
        row.name,
        row.state,
        row.mr.join(","),
        row.head.join(","),
        owner.mr.join(","),
        owner.head.join(",")
    ))
}

/// A state move's place on the way to `merged`.
const fn rank(state: StepState) -> u8 {
    match state {
        StepState::Review => 1,
        StepState::Agreed => 2,
        StepState::Merged => 3,
        _ => 0,
    }
}

/// Make one move of the table and lists from the state as it is now.
///
/// Says whether it was made: `false` when the state has it already, and for
/// a move that is not the table's (the approval row, the log, the forge's).
/// A landed verdict's move to `review`, `agreed` or `merged` is had when the
/// step is there or past it on the verdict's way; an `escalate` or `more`
/// moves to `review` only a step `doing` with a PR; an `already-done` or a
/// `done` is had by a step `done`. Nothing changes on a fault.
///
/// # Errors
/// Refuses a move the step's state does not allow.
pub fn make(
    table: &mut StateTable,
    lists: &mut RunLists,
    handback: &OwnerHandbackV2,
    next: &Move,
) -> Result<bool, String> {
    let owner = &handback.owner;
    let name = owner.step.as_str();
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    let landed = matches!(
        owner.verdict,
        Verdict::Agreed | Verdict::Merged | Verdict::ReviewRequired
    );
    let op = match next {
        Move::Fields => {
            let mut copy = table.clone();
            let row = copy.get_mut(name)?;
            set_kept_fields(row, owner);
            if handback.decided_alone > row.decided_alone.unwrap_or(0) {
                row.decided_alone = Some(handback.decided_alone);
            }
            // A lift that bypassed the review rules says so in the note
            // (#9199), and one that was restored too (#9200).
            for added in handback.approvals.iter().filter_map(|line| {
                super::super::lift::bypassed_note(line)
                    .or_else(|| super::super::lift::left::restored_note(line))
            }) {
                row.note = super::super::lift::with_note(&row.note, &added);
            }
            if let Some(merge) = merged_elsewhere(handback) {
                row.note = merge.noted(&row.note);
            }
            copy.validate()?;
            *table = copy;
            return Ok(true);
        }
        Move::Review | Move::Agreed | Move::Merged if landed => {
            let (target, op) = match next {
                Move::Review => (StepState::Review, Op::Review),
                Move::Agreed => (StepState::Agreed, Op::Agreed),
                _ => (StepState::Merged, Op::Merged),
            };
            let end = if owner.verdict == Verdict::Merged {
                StepState::Merged
            } else {
                StepState::Agreed
            };
            let at = rank(step.state);
            if at >= rank(target) && at <= rank(end) {
                return Ok(false);
            }
            op
        }
        Move::Review if step.state == StepState::Doing && !step.mr.is_empty() => Op::Review,
        Move::AlreadyDone(_) | Move::Done(_) if step.state == StepState::Done => return Ok(false),
        Move::AlreadyDone(pr) => Op::AlreadyDone(pr.clone()),
        Move::Done(why) => Op::Done(why.clone()),
        _ => return Ok(false),
    };
    apply(table, lists, name, &op)?;
    Ok(true)
}

/// What the closing move of an `already-done` asks of the child issue, from
/// the state as it is now, changing nothing: checked before any forge call,
/// so a move the state refuses posts no note.
///
/// # Errors
/// Refuses a move the step's state does not allow.
pub fn closing_effect(
    table: &StateTable,
    lists: &RunLists,
    handback: &OwnerHandbackV2,
) -> Result<Effect, String> {
    let op = handback.done_why.as_ref().map_or_else(
        || Op::AlreadyDone(handback.owner.done_by.clone().unwrap_or_default()),
        |why| Op::Done(why.clone()),
    );
    apply(
        &mut table.clone(),
        &mut lists.clone(),
        &handback.owner.step,
        &op,
    )
}

/// The approval row of a `review-required` hand-back, held since `since`.
#[must_use]
pub fn approval(handback: &OwnerHandbackV2, since: &str) -> WaitingRow {
    approval_row(&handback.owner, since)
}

/// The session's `approval <PR>` line for a review owed for `why`. A withdrawn
/// lift keeps its approval row and asks no lift question.
#[must_use]
pub fn approval_line(pr: &str, why: &str) -> Option<String> {
    (!why.starts_with("lift withdrawn:")).then(|| format!("approval {pr}"))
}

/// Once every move is made: `red_after` added, and the session's lines.
///
/// The step goes off the running list. The lines: `landed` per PR for `merged`,
/// `landing <line>` for an `agreed` that ended blocked, `approval <PR>` for a
/// `review-required` (as `land-record` prints it, so the session asks the
/// PR's lift question) unless its why is `lift withdrawn: <why>`, `escalate`
/// and `found` per line, then `next <verdict>`.
///
/// # Errors
/// Names a step the table does not hold.
pub fn finish(
    table: &mut StateTable,
    lists: &mut RunLists,
    handback: &OwnerHandbackV2,
) -> Result<Vec<String>, String> {
    let owner = &handback.owner;
    let step = table.get_mut(&owner.step)?;
    step.red_after = step.red_after.saturating_add(owner.red_after);
    remove(&mut lists.running, &owner.step);
    let mut lines = record_lines(owner);
    if let (Verdict::Agreed, Some(landing)) = (owner.verdict, &owner.landing)
        && landing.starts_with("blocked")
    {
        lines.insert(0, format!("landing {landing}"));
    }
    if owner.verdict == Verdict::ReviewRequired {
        let row = approval_row(owner, "");
        if let Some(line) = approval_line(&row.reference, &row.why) {
            lines.insert(0, line);
        }
    }
    Ok(lines)
}

/// One line of a step's `recorded.tsv`: a hand-back recorded whole.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordLine {
    /// `<sha256>/<size>` of the file's bytes.
    pub digest: String,
    /// The file's resolved path.
    pub path: String,
    pub verdict: String,
    /// When it was recorded, to the nanosecond.
    pub when: jiff::Timestamp,
}

impl RecordLine {
    /// The line, tab-separated, with its newline.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\n",
            self.digest,
            self.path,
            self.verdict,
            utc_nanos(self.when)
        )
    }

    /// Read one line; `None` for any other text.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let [digest, path, verdict, when] = line.split('\t').collect::<Vec<_>>()[..] else {
            return None;
        };
        Some(Self {
            digest: digest.to_owned(),
            path: path.to_owned(),
            verdict: verdict.to_owned(),
            when: when.trim().parse().ok()?,
        })
    }

    /// Whether a hand-back of `digest`, last written at `modified`, is the
    /// one this line recorded and not written since.
    #[must_use]
    pub fn replays(&self, digest: &str, modified: jiff::Timestamp) -> bool {
        self.digest == digest && modified <= self.when
    }
}

/// The last line of a `recorded.tsv`, when it is a record line.
#[must_use]
pub fn last_record(text: &str) -> Option<RecordLine> {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(RecordLine::parse)
}

/// A file's digest: the SHA-256 of its bytes and its size, `<sha256>/<size>`.
#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in Sha256::digest(bytes) {
        let _ = write!(text, "{byte:02x}");
    }
    let _ = write!(text, "/{}", bytes.len());
    text
}

/// A time as UTC to the nanosecond, `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`.
#[must_use]
pub fn utc_nanos(when: jiff::Timestamp) -> String {
    format!(
        "{}.{:09}Z",
        when.strftime("%Y-%m-%dT%H:%M:%S"),
        when.subsec_nanosecond()
    )
}

#[cfg(test)]
mod tests;
