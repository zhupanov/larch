//! A role's work through an outage (#9555): the reviewer itself, then each one
//! that the panel's contract lets stand in, in order, or a gap on record.
//!
//! Every rule here is fixed. An owner chooses no retry and no stand-in, and
//! can't turn a missing answer into one.

use super::driving::{Ended, Out, last_to_answer, miss, missed};
use crate::implement_epic_commands::account::INFRASTRUCTURE;
use larch_core::review_engine::{
    call::CallId,
    conversation::{DECLINED, Launched, Missed, PASSED, RunsOn, SPENT, Silence, TAKES_PART},
    left::Gap,
    panel::{Panel, Reviewer, Right},
    subject::Party,
};
use std::path::Path;

/// Whom a role's work may go to.
pub struct Cover<'a> {
    /// The directory of the role's conversation, which a stand-in shares.
    pub dir: &'a Path,
    pub panel: &'a Panel,
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a dyn Fn(&Reviewer) -> Result<RunsOn, Out>,
    /// Who wrote the change, or judges it beside this role. None of them
    /// stands in: one answer is never two judgments.
    pub takes_part: &'a [Party],
    /// The attempts that are left for the reviewer and for each of its stand-ins, of
    /// [`ATTEMPTS`](larch_core::review_engine::conversation::ATTEMPTS) each. None is called without one.
    pub attempts: [u32; 2],
}

/// Why a proposer's part is missing, for everyone. What its program said stays on this
/// machine, with the call.
const GAP: &str = "it gave no answer";

/// Why a look that calls nobody passes over a stand-in before the last: whether that one
/// can be called, only a call's own job knows. What is on record of it stays.
pub const UNASKED: &str = "nobody looked whether it can be called";

/// What became of a role's work. Only the first is an answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Covered<T> {
    Answered {
        answer: T,
        /// Whose work a stand-in did, and why that one was out.
        instead_of: Option<Missed>,
    },
    /// A proposer is out. The round goes on, with this on record.
    Gap(Gap),
    /// No independent frontier reviewer answered, nor any stand-in. There is no
    /// review and no agreement. The caller waits with [`outages`](super::outages).
    NoReviewer(Vec<Missed>),
    /// This reviewer has no login.
    SignedOut(Party),
    /// The next three as [`Ended`] has them: the same work is asked for again.
    Stopped,
    NotLaunched(String),
    Uncertain(Box<Launched>),
}

/// Makes the attempts of the reviewer that a call names, as
/// [`super::driving::drive`] does.
pub type Drive<'a, T> = dyn FnMut(&CallId, Result<&RunsOn, &Out>) -> Result<Ended<T>, String> + 'a;

/// Have the work of `call` answered: by its reviewer in two attempts, else by
/// a stand-in in two, one stand-in after the other. `drive` makes the attempts of one
/// reviewer.
///
/// The reviewer's missing login stops the work, and so does that of the last stand-in.
/// One before the last that can't be called is passed over, with the reason on record.
///
/// All of it is one round, whoever answers. Asked for again it goes on from the
/// conversation's record before it looks at who can be called, so a finished
/// call isn't made again and its answer never becomes a gap.
///
/// # Errors
/// A reviewer without the right to the duty, a stand-in's call, and what `drive`
/// refuses.
pub fn cover<T: AsRef<CallId>>(
    call: &CallId,
    with: &Cover<'_>,
    drive: &mut Drive<'_, T>,
) -> Result<Covered<T>, String> {
    let first = with.panel.asked(call)?;
    if call.stands_for.is_some() {
        return Err(format!("{call}: not a reviewer's own work"));
    }
    let why = if with.attempts[0] == 0 {
        (Silence::Out, SPENT.to_owned())
    } else {
        match attempt(call, (with.runs_on)(first).as_ref(), with, drive)? {
            Ok(covered) => return Ok(covered),
            Err(missed) => missed,
        }
    };
    let declined = why.1 == DECLINED;
    let mut all = vec![record(with, call, why)?];
    // A stand-in covers only what it has a right to.
    let others = stand_ins(with.panel, (with.dir, call), with.attempts[0])?;
    let others: Vec<_> = (others
        .into_iter()
        .filter(|it| it.role.may(call.duty.right())))
    .collect();
    if others.is_empty() && call.duty.right() == Right::Propose {
        return Ok(Covered::Gap(Gap {
            reviewer: call.reviewer.clone(),
            assignment: call.assignment.clone(),
            what: None,
            why: if declined { DECLINED } else { GAP }.to_owned(),
        }));
    }
    for other in others {
        let stand_in = CallId {
            reviewer: Party::new(other.role.id)?,
            stands_for: Some(call.reviewer.clone()),
            ..call.clone()
        };
        with.panel.asked(&stand_in)?;
        let why = if with.takes_part.contains(&stand_in.reviewer) {
            (Silence::Out, TAKES_PART.to_owned())
        } else if with.attempts[1] == 0 {
            (Silence::Out, SPENT.to_owned())
        } else {
            let runs_on = (with.runs_on)(other);
            let pass = |out| Out::Unavailable(passed(out));
            let runs_on = if other.role.has_next() {
                runs_on.map_err(pass)
            } else {
                runs_on
            };
            match attempt(&stand_in, runs_on.as_ref(), with, drive)? {
                Ok(Covered::SignedOut(_)) if other.role.has_next() => {
                    (Silence::Out, passed(Out::SignedOut))
                }
                // Its login was lost since the command looked.
                Ok(Covered::NotLaunched(why))
                    if other.role.has_next() && why.starts_with(INFRASTRUCTURE) =>
                {
                    let why = "its login could not be used when it was to be called";
                    (Silence::Out, passed(Out::Unavailable(why.to_owned())))
                }
                Ok(covered) => return Ok(covered),
                Err(missed) => missed,
            }
        };
        all.push(if why.1 == passed(Out::Unavailable(UNASKED.to_owned())) {
            let known = missed(with.dir, &stand_in)?;
            known.unwrap_or(Missed {
                call: stand_in,
                why: why.1,
                outage: None,
                refused: None,
            })
        } else {
            record(with, &stand_in, why)?
        });
    }
    Ok(Covered::NoReviewer(all))
}

/// Who stands in for the reviewer of `call` in its conversation in `dir`, in order. One that
/// has no attempts `left` was out there before: whoever answered then goes on, and nobody
/// before that one is asked.
///
/// # Errors
/// The conversation can't be read.
pub(super) fn stand_ins<'a>(
    panel: &'a Panel,
    (dir, call): (&Path, &CallId),
    left: u32,
) -> Result<Vec<&'a Reviewer>, String> {
    let mut all: Vec<_> = panel.substitutes(&call.reviewer).collect();
    if left == 0
        && let Some(last) = last_to_answer(dir, call)?
        && let Some(at) = all.iter().position(|it| it.role.id == last.as_str())
    {
        all.drain(..at);
    }
    Ok(all)
}

/// Why a stand-in that can't be called is passed over, where another one is left.
fn passed(out: Out) -> String {
    let why = match out {
        Out::SignedOut => "it has no login".to_owned(),
        Out::Unavailable(why) => why,
    };
    format!("{PASSED}{why}")
}

fn record(
    with: &Cover<'_>,
    call: &CallId,
    (how, why): (Silence, String),
) -> Result<Missed, String> {
    miss(with.dir, call, (how, &why))
}

/// How the work went, or that it gave no answer, so that another may take the work: how
/// and why.
type Tried<T> = Result<Covered<T>, (Silence, String)>;

fn attempt<T: AsRef<CallId>>(
    call: &CallId,
    runs_on: Result<&RunsOn, &Out>,
    with: &Cover<'_>,
    drive: &mut Drive<'_, T>,
) -> Result<Tried<T>, String> {
    let signed_out = || Ok(Covered::SignedOut(call.reviewer.clone()));
    Ok(match drive(call, runs_on)? {
        // It may be a stand-in's from before, when the reviewer is back.
        Ended::Answered(answer) => {
            let role = answer.as_ref().stands_for.clone();
            let instead_of = role.map_or(Ok(None), |reviewer| {
                let first = CallId {
                    reviewer,
                    stands_for: None,
                    ..call.clone()
                };
                missed(with.dir, &first)
            })?;
            Ok(Covered::Answered { answer, instead_of })
        }
        Ended::Failed(why) | Ended::Out(Out::Unavailable(why)) => Err((Silence::Out, why)),
        Ended::Refused(why) => Err((Silence::Refused, why)),
        Ended::SignedOut | Ended::Out(Out::SignedOut) => signed_out(),
        Ended::Stopped => Ok(Covered::Stopped),
        Ended::NotLaunched(why) => Ok(Covered::NotLaunched(why)),
        Ended::Uncertain(open) => Ok(Covered::Uncertain(open)),
    })
}
