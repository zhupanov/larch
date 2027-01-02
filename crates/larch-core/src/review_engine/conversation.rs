//! One reviewer's conversation in one review, over all its rounds (#9830).
//!
//! Every call of the reviewer goes on in it. A new session begins only where
//! the open one can't go on, as a new generation of the same conversation, so
//! that it renews no assignment, round, decision or attempt. The choice is kept
//! before a call is launched. A stop at any point then leaves on record what
//! was chosen, what may have been paid for, and what was counted.

use super::{
    call::{CallId, Duty},
    panel::Setup,
    record::Record,
    subject::{Assignment, Party, Place, Unit, distinct, filled},
};
use crate::{
    implement_epic::{
        cost::prices::{Billing, Rate},
        is_token, parse_utc,
    },
    reviewer_panel::PanelUsage,
};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The attempts one reviewer has at one duty and part of a round.
pub const ATTEMPTS: u32 = 2;

/// Why one is [`Missed`] that had no attempt left at a work before it began. Nobody
/// waits for it: it isn't out.
pub const SPENT: &str = "it has no attempt left at this";

/// Why one is [`Missed`] that may not stand in. Nobody waits for it either.
pub const TAKES_PART: &str = "it takes part in this review already";

/// Begins why one is [`Missed`] that could not be called, where another may still stand
/// in. Nobody waits for it: a machine without it goes on as if it weren't there.
pub const PASSED: &str = "passed over: ";

/// Why one is [`Missed`] that answered that it declines a part of the work. What else it
/// said is no answer, and it is not asked for the same again.
pub const DECLINED: &str = "it declined a part of the work";

/// Why nobody waits for a voice that gave no answer: the other one did, and the claims
/// are settled by it alone (contract 7).
pub const ALONE: &str = "it gave no answer, and the other voice goes on alone";

/// Which of its [`ATTEMPTS`] the attempt number `attempt` is. The numbers go on
/// where an outage gave a reviewer new ones.
#[must_use]
pub const fn attempt_of(attempt: u32) -> u32 {
    match attempt % ATTEMPTS {
        0 if attempt > 0 => ATTEMPTS,
        left => left,
    }
}

/// Whose conversation, and of which review. No round is in it: a review has
/// one over all its rounds, and the checks of a cycle's repairs go on in the
/// one that searched the cycle.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationId {
    /// The review, as [`review_of`] gives it.
    review: Place,
    /// The role whose work it is, whoever does it.
    pub reviewer: Party,
    pub assignment: Assignment,
}

/// The review that `place` belongs to: its first round, and for a check of a
/// cycle's repairs that of the cycle.
#[must_use]
pub fn review_of(place: &Place) -> Place {
    Place {
        subject: place.subject.clone(),
        unit: match &place.unit {
            Unit::Repairs { cycle, .. } => Unit::Epic { cycle: *cycle },
            unit @ (Unit::Child { .. }
            | Unit::Epic { .. }
            | Unit::Resolution { .. }
            | Unit::Closing { .. }) => unit.clone(),
        },
        round: 1,
    }
}

/// The role a call works for.
pub(super) fn role(call: &CallId) -> &Party {
    call.stands_for.as_ref().unwrap_or(&call.reviewer)
}

impl ConversationId {
    /// That of `role` on `assignment` in the review that `place` belongs to.
    #[must_use]
    pub fn new(place: &Place, role: &Party, assignment: &Assignment) -> Self {
        Self {
            review: review_of(place),
            reviewer: role.clone(),
            assignment: assignment.clone(),
        }
    }

    /// The conversation that `call` belongs to.
    #[must_use]
    pub fn of(call: &CallId) -> Self {
        Self::new(&call.place, role(call), &call.assignment)
    }
}

impl AsRef<Place> for ConversationId {
    fn as_ref(&self) -> &Place {
        &self.review
    }
}

impl fmt::Display for ConversationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the conversation of {} on {}, from {}",
            self.reviewer, self.assignment, self.review
        )
    }
}

/// What a session runs on. It can't be continued on anything else.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunsOn {
    pub setup: Setup,
    /// The caller's own name for the login, never an address or a key: it is
    /// posted. Only a token is taken.
    pub account: String,
    /// How that login pays. The same name paid otherwise is another account.
    pub billing: Billing,
}

impl RunsOn {
    fn same_account(&self, other: &Self) -> bool {
        (&self.account, self.billing) == (&other.account, other.billing)
    }
}

/// The conversation's record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Conversation {
    pub id: ConversationId,
    /// The first and every new one, in order.
    pub generations: Vec<Generation>,
    pub calls: Vec<Call>,
    /// The highest running total seen of each thread that reports one.
    pub totals: Vec<ThreadTotal>,
    /// Who was out at which work, so that another took it or nobody did.
    pub missed: Vec<Missed>,
    /// The work that waits for its reviewer's login, found missing before a launch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awaits: Vec<CallId>,
}

/// A reviewer that gave no answer to its work, and why.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Missed {
    /// The first attempt at the work, launched or not.
    pub call: CallId,
    pub why: String,
    /// Set once a review waited because nobody who may do this work could be called.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outage: Option<Outage>,
    /// Set once its answers were refused, all those that it had attempts for (#10657).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refused>,
}

/// How a reviewer gave no answer to a work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Silence {
    /// It can't be called, or its calls fail.
    Out,
    /// It answered, and its answers were refused.
    Refused,
}

/// How far it is with a reviewer that answers, and whose answers are refused. Time
/// doesn't repair them, so nobody waits for it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Refused {
    /// Its attempts are used up.
    Once,
    /// It has one more set of them, which counts from this number of
    /// [`Conversation::calls`] on.
    Again { from: usize },
    /// The answers of that set were refused too. Nobody asks it again before a person
    /// says so or another run begins.
    Twice,
    /// The operator was asked: what asks for it again has the answer.
    Asked,
}

impl Missed {
    /// Whether it can't be called, as far as anybody knows.
    const fn is_out(&self) -> bool {
        matches!(self.refused, None | Some(Refused::Again { .. }))
    }
}

/// That a review waits for a reviewer. It uses up no attempt for good.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Outage {
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub since: String,
    /// The number of [`Conversation::calls`] from which on its attempts count, once
    /// it has new ones. `None` while it waits for them.
    pub renewed: Option<usize>,
}

/// One session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    /// The role itself, or its stand-in.
    pub by: Party,
    pub runs_on: RunsOn,
    pub began: Began,
    /// The program's id of it, once a call has told it.
    pub session: Option<String>,
    /// Why it can't go on.
    pub lost: Option<String>,
}

/// Why a session was begun.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Began {
    /// The reviewer had none.
    First,
    /// The one before it is lost or can't be used.
    Lost,
    /// The one before it belongs to another account.
    OtherAccount,
    /// The one before it runs on another program, model or effort.
    OtherSetup,
    /// A stand-in took over.
    StandIn,
}

/// One call, from the choice to its end.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: CallId,
    /// Its place in [`Conversation::generations`], from 0.
    pub generation: usize,
    /// The session it continues, none for one that begins the generation's.
    pub resumes: Option<String>,
    /// Each launch of it, in order. One that was stopped, or never came to work,
    /// is no attempt, and what it used counts all the same.
    pub executions: Vec<Execution>,
    /// Whether a launch of it found no login. Until it has an end, no stand-in
    /// takes its work.
    pub signed_out: bool,
    pub state: State,
}

impl Call {
    /// Why its answer was refused, if that ended it.
    fn refusal(&self) -> Option<&str> {
        match &self.state {
            State::Ended {
                end: End::Refused { why, .. },
            } => Some(why),
            _ => None,
        }
    }

    fn declined(&self) -> bool {
        self.refusal() == Some(DECLINED)
    }
}

/// One launch of a call: what may be paid for. It is on record before the
/// launch, so a call that nobody heard of again is there with an unknown charge.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Execution {
    /// The key of the session that launched it. Another one that goes on with
    /// the conversation doesn't charge it again.
    pub session: String,
    /// The name of its run directory, of which a session can have several.
    pub run: String,
    /// The index of the generation it ran in. The call can be planned again in
    /// a later one.
    pub generation: usize,
    pub began: String,
    /// `None` until its end is known.
    pub ended: Option<String>,
    /// The price at its launch. No later price changes what it cost.
    pub rate: Rate,
    pub charge: Charge,
}

/// Who launches a call, when and at which price.
#[derive(Clone, Copy, Debug)]
pub struct Terms<'a> {
    /// As in [`Execution`].
    pub session: &'a str,
    pub run: &'a str,
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub at: &'a str,
    pub rate: Rate,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum State {
    /// Chosen, and to be launched.
    Planned,
    /// Its launch began. Until its end is known it may have run.
    Started,
    Ended {
        end: End,
    },
}

/// How a call ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum End {
    /// Its answer was taken.
    Answered,
    /// It gave no answer.
    Failed { why: String },
    /// It answered in a form that can't be read. The next attempt is told why.
    Refused {
        why: String,
        /// What of it was refused. An older record doesn't say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<Lack>,
    },
    /// Its session is gone or can't be used.
    SessionLost { why: String },
    /// Another attempt began first. An answer of it is never taken.
    Superseded,
}

/// What of an answer was refused.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lack {
    Form,
    /// Its form was right, and what it says does not hold.
    Content,
}

/// What a call used.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Charge {
    Known(PanelUsage),
    /// Of a call whose report is cut: it used this, and perhaps more.
    AtLeast(PanelUsage),
    /// The next whole total of its thread holds it, if one comes.
    Unknown,
}

/// The highest running total seen of one thread, field by field.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadTotal {
    pub thread: String,
    pub total: PanelUsage,
}

/// What a call's output says it used.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Spent {
    /// The call's own tokens, as the program reports them.
    pub usage: PanelUsage,
    /// Whether they are all of them.
    pub whole: bool,
    /// The thread they count against, for a program that reports running
    /// totals.
    pub thread: Option<String>,
    /// A resumed thread's running total.
    pub total: Option<PanelUsage>,
}

/// One launch of a call. A call whose launch was no attempt has several.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Launched {
    pub call: CallId,
    /// Which one, from 1.
    pub launch: u32,
}

impl AsRef<Place> for Launched {
    fn as_ref(&self) -> &Place {
        self.call.as_ref()
    }
}

impl fmt::Display for Launched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "launch {} of {}", self.launch, self.call)
    }
}

/// What one launched call brought, as it is kept before anything is made of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub of: Launched,
    pub ran: Ran,
    /// Its text, whatever became of the call.
    pub answer: String,
    pub session: Option<String>,
    pub spent: Spent,
    /// When it ended, `YYYY-MM-DDTHH:MM:SSZ`.
    pub ended: String,
}

/// How the program ended.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Ran {
    Answered,
    SessionLost {
        why: String,
    },
    Failed {
        why: String,
    },
    /// Someone stopped it.
    Stopped,
    /// The program is not signed in to its account.
    SignedOut,
    /// It was refused before anything ran.
    NotLaunched {
        why: String,
    },
}

impl Record for Reply {
    const KIND: &'static str = "review-reply";
    const VERSION: u32 = 1;
    type Id = Launched;

    fn id(&self) -> Launched {
        self.of.clone()
    }

    fn check(&self) -> Result<(), String> {
        self.of.call.check()
    }
}

/// What is to be done about a call that was asked for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next {
    /// Launch it. The conversation is to be saved before.
    Launch(Launch),
    /// This launch at the same work may have run, whoever's it is: first its
    /// end has to be settled.
    Uncertain(Launched),
    /// The work has its answer, by this launch.
    Answered(Launched),
    /// It has ended without an answer.
    Ended(End),
}

/// How a call is launched.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Launch {
    pub runs_on: RunsOn,
    /// The session to continue. None starts one, with the complete material.
    pub resume: Option<String>,
    /// Why the call's session was begun.
    pub began: Began,
    /// The role's answers that the session doesn't know: a stand-in's, while
    /// the reviewer was out, or the reviewer's own before the session began.
    /// A judge is told of none: it knows no earlier decision.
    pub unseen: Vec<Launched>,
}

impl Conversation {
    /// The conversation of `call`, with nothing in it.
    #[must_use]
    pub fn new(call: &CallId) -> Self {
        Self {
            id: ConversationId::of(call),
            generations: Vec::new(),
            calls: Vec::new(),
            totals: Vec::new(),
            missed: Vec::new(),
            awaits: Vec::new(),
        }
    }

    /// Record that the reviewer of `id` had no login when it was to be called.
    pub fn await_login(&mut self, id: &CallId) {
        if !self.waits_for_login(id) {
            self.awaits.push(id.clone());
        }
    }

    /// What the record says of the work of `id`, `None` when a launch is due.
    #[must_use]
    pub fn known(&self, id: &CallId) -> Option<Next> {
        let work = || self.calls.iter().filter(|call| same_work(&call.id, id));
        if let Some(call) = work().find(|call| call.answered()) {
            return Some(Next::Answered(call.launched()));
        }
        if let Some(call) = work().find(|call| call.state == State::Started) {
            return Some(Next::Uncertain(call.launched()));
        }
        let own = work().find(|call| call.id == *id)?;
        match &own.state {
            State::Ended { end } => Some(Next::Ended(end.clone())),
            State::Planned | State::Started => None,
        }
    }

    /// Whether the reviewer of `id` was asked for that work and had no login: then
    /// nobody else takes it, however the reviewer is out by now.
    #[must_use]
    pub fn waits_for_login(&self, id: &CallId) -> bool {
        let own = |it: &CallId| it.reviewer == id.reviewer && same_work(it, id);
        self.awaits.iter().any(own)
            || (self.calls.iter())
                .any(|call| call.signed_out && call.state == State::Planned && own(&call.id))
    }

    /// Choose how `id` is called on `on`, or give the choice made before,
    /// whatever `on` is now. Only without a session it goes by another account,
    /// since it would be launched on that one and priced by the one before.
    ///
    /// It ends no call. One that may have run is named, and the caller settles
    /// it by [`Self::end`], as superseded where nothing tells how it ended.
    ///
    /// # Errors
    /// A call of another conversation, an attempt that is not the next or is
    /// past those that its reviewer has, one beside a planned call of the same
    /// reviewer, and any while another reviewer's at the same work waits for its
    /// login.
    pub fn plan(&mut self, id: &CallId, on: &RunsOn) -> Result<Next, String> {
        id.check()?;
        if ConversationId::of(id) != self.id {
            return Err(format!("{id} is no call of {}", self.id));
        }
        if let Some(known) = self.known(id) {
            return Ok(known);
        }
        // It can be called, so its login is there.
        (self.awaits).retain(|it| it.reviewer != id.reviewer || !same_work(it, id));
        let work = || self.calls.iter().filter(|call| same_work(&call.id, id));
        let own: Vec<&Call> = work()
            .filter(|call| call.id.reviewer == id.reviewer)
            .collect();
        // The reviewer's missing login holds against a stand-in, also for a call that
        // was planned before it. Nobody waits for a stand-in's.
        let barred = work()
            .find(|call| {
                call.state == State::Planned
                    && call.signed_out
                    && call.id.stands_for.is_none()
                    && id.stands_for.is_some()
            })
            .map(|call| {
                format!(
                    "{} is still to be launched once its account is signed in",
                    call.id
                )
            });
        if own.iter().any(|call| call.id == *id) {
            return barred.map_or_else(|| self.again_planned(id, on), Err);
        }
        let attempts = self.limit(id, ATTEMPTS);
        if id.attempt > attempts {
            return Err(format!("{id} is past the {attempts} attempts"));
        }
        let made = own.len();
        if usize::try_from(id.attempt) != Ok(made + 1) {
            return Err(format!("{id} is not the next attempt: {made} were made"));
        }
        if let Some(why) = barred {
            return Err(why);
        }
        if let Some(call) = own.iter().find(|call| call.state == State::Planned) {
            return Err(format!("{} is still to be launched", call.id));
        }
        let generation = self.generation(id, on);
        let call = Call {
            id: id.clone(),
            generation,
            resumes: self.generations[generation].session.clone(),
            executions: Vec::new(),
            signed_out: false,
            state: State::Planned,
        };
        let launch = self.launch(&call);
        self.calls.push(call);
        Ok(Next::Launch(launch))
    }

    /// The choice made before for `id`, or a new one when its session is lost, or
    /// when it has none yet and `on` is another account.
    fn again_planned(&mut self, id: &CallId, on: &RunsOn) -> Result<Next, String> {
        let generation = self.call(id)?.generation;
        let chosen = &self.generations[generation];
        let moved = chosen.session.is_none() && !chosen.runs_on.same_account(on);
        if chosen.lost.is_some() || moved {
            let generation = self.generation(id, on);
            let session = self.generations[generation].session.clone();
            let call = self.call(id)?;
            (call.generation, call.resumes) = (generation, session);
        }
        let call = self.call(id)?.clone();
        Ok(Next::Launch(self.launch(&call)))
    }

    fn launch(&self, call: &Call) -> Launch {
        let generation = &self.generations[call.generation];
        Launch {
            runs_on: generation.runs_on.clone(),
            resume: call.resumes.clone(),
            began: generation.began,
            unseen: self.unseen(call),
        }
    }

    fn unseen(&self, call: &Call) -> Vec<Launched> {
        let own = |it: &Call| it.answered() && it.generation == call.generation;
        let known = (call.resumes.as_ref())
            .and_then(|_| self.calls.iter().rposition(own))
            .map_or(0, |last| last + 1);
        (self.calls[known..].iter())
            .filter(|it| it.answered())
            .map(Call::launched)
            .collect()
    }

    /// The generation `id` goes on in: the caller's last one that runs on `on`
    /// and can go on, else a new one.
    fn generation(&mut self, id: &CallId, on: &RunsOn) -> usize {
        let own = |it: &&Generation| it.by == id.reviewer;
        let open = |it: &Generation| own(&it) && it.runs_on == *on && it.lost.is_none();
        if let Some(at) = self.generations.iter().rposition(open) {
            return at;
        }
        let began = match self.generations.iter().rev().find(own) {
            None if id.stands_for.is_some() => Began::StandIn,
            None => Began::First,
            Some(last) if last.lost.is_some() => Began::Lost,
            Some(last) if !last.runs_on.same_account(on) => Began::OtherAccount,
            Some(_) => Began::OtherSetup,
        };
        self.generations.push(Generation {
            by: id.reviewer.clone(),
            runs_on: on.clone(),
            began,
            session: None,
            lost: None,
        });
        self.generations.len() - 1
    }

    /// Record that a launch of `id` begins, to be saved before it does, and say
    /// which.
    ///
    /// # Errors
    /// Refuses a call that is not planned.
    pub fn start(&mut self, id: &CallId, terms: Terms<'_>) -> Result<Launched, String> {
        let call = self.call(id)?;
        if call.state != State::Planned {
            return Err(format!("{id} was launched before"));
        }
        call.executions.push(Execution {
            session: terms.session.to_owned(),
            run: terms.run.to_owned(),
            generation: call.generation,
            began: terms.at.to_owned(),
            ended: None,
            rate: terms.rate,
            charge: Charge::Unknown,
        });
        call.state = State::Started;
        Ok(call.launched())
    }

    /// Record that the launch of `reply` was no attempt, whether for want of a
    /// login, and what it spent: the call is to be launched again, as it was
    /// chosen.
    ///
    /// # Errors
    /// Refuses a call whose launch did not begin.
    pub fn again(&mut self, reply: &Reply) -> Result<(), String> {
        let id = &reply.of.call;
        let signed_out = reply.ran == Ran::SignedOut;
        if self.call(id)?.state != State::Started {
            return Err(format!("{id} was not launched"));
        }
        self.spend(reply)?;
        let call = self.call(id)?;
        call.signed_out |= signed_out;
        call.state = State::Planned;
        Ok(())
    }

    fn call(&mut self, id: &CallId) -> Result<&mut Call, String> {
        (self.calls.iter_mut().find(|call| call.id == *id))
            .ok_or_else(|| format!("{id} was never planned"))
    }

    /// Put the charge and the end of a launch on record.
    fn spend(&mut self, reply: &Reply) -> Result<(), String> {
        let charge = self.charge(&reply.spent);
        if let Some(last) = self.call(&reply.of.call)?.executions.last_mut() {
            last.charge = charge;
            last.ended = Some(reply.ended.clone());
        }
        Ok(())
    }

    /// Record how `id` ended, by the `reply` that tells its session and what it
    /// spent, None where nothing does. An end on record stays: the same call is
    /// counted once, and one that was superseded can only have its charge told.
    ///
    /// # Errors
    /// Refuses a call that was never launched.
    pub fn end(&mut self, id: &CallId, end: End, reply: Option<&Reply>) -> Result<(), String> {
        let call = self.call(id)?;
        let generation = call.generation;
        let end = match &call.state {
            State::Planned => return Err(format!("{id} was never launched")),
            State::Started => end,
            State::Ended {
                end: kept @ End::Superseded,
            } if call.executions.last().is_some_and(Execution::is_open) => kept.clone(),
            State::Ended { .. } => return Ok(()),
        };
        if let Some(reply) = reply {
            self.spend(reply)?;
        }
        let session = reply.and_then(|reply| reply.session.as_deref());
        let generation = &mut self.generations[generation];
        if generation.session.is_none() && end != End::Superseded {
            generation.session = session.map(str::to_owned);
        }
        if let End::SessionLost { why } = &end {
            generation.lost = Some(why.clone());
        }
        self.call(id)?.state = State::Ended { end };
        Ok(())
    }

    /// Count a call's own tokens and keep its thread's total (#9783). A report
    /// that is cut, or a total below the thread's own, is no baseline: the
    /// thread's next whole total then counts those tokens once (#9794).
    fn charge(&mut self, spent: &Spent) -> Charge {
        let Some(thread) = &spent.thread else {
            return if spent.whole {
                Charge::Known(spent.usage)
            } else if spent.usage.is_zero() {
                Charge::Unknown
            } else {
                Charge::AtLeast(spent.usage)
            };
        };
        let at = (self.totals.iter()).position(|kept| kept.thread == *thread);
        let baseline = at.map_or_else(PanelUsage::default, |at| self.totals[at].total);
        if !spent.whole || spent.total.is_some_and(|total| total.fell_below(&baseline)) {
            return Charge::Unknown;
        }
        let usage = (spent.total).map_or(spent.usage, |total| total.less_baseline(&baseline));
        let total = spent.total.unwrap_or(spent.usage);
        if !total.is_zero() {
            let total = total.highest(&baseline);
            match at {
                Some(at) => self.totals[at].total = total,
                None => self.totals.push(ThreadTotal {
                    thread: thread.clone(),
                    total,
                }),
            }
        }
        Charge::Known(usage)
    }

    /// Record that the reviewer of `call` gave no answer to that work, `how` and `why`.
    /// Of several reasons the last one stands.
    ///
    /// # Errors
    /// Refuses a call of another conversation.
    pub fn miss(&mut self, call: &CallId, (how, why): (Silence, &str)) -> Result<Missed, String> {
        if ConversationId::of(call) != self.id {
            return Err(format!("{call} is no call of {}", self.id));
        }
        let before = self.missed.iter().find(|it| it.call == *call);
        let outage = before.and_then(|it| it.outage.clone());
        let refused = match (before.and_then(|it| it.refused), how) {
            (None | Some(Refused::Once), Silence::Refused) if why == DECLINED => {
                Some(Refused::Twice)
            }
            (None, Silence::Refused) => Some(Refused::Once),
            (Some(Refused::Again { .. }), Silence::Refused) => Some(Refused::Twice),
            (before, _) => before,
        };
        self.missed.retain(|it| it.call != *call);
        let missed = Missed {
            call: call.clone(),
            why: why.to_owned(),
            // It is out again, or still.
            outage: outage.map(|it| Outage {
                renewed: None,
                ..it
            }),
            refused,
        };
        self.missed.push(missed.clone());
        Ok(missed)
    }

    /// Who gave no answer to work that still has none and waits for one.
    fn unanswered(&self) -> impl Iterator<Item = &Missed> {
        self.missed.iter().filter(|it| {
            ![SPENT, TAKES_PART, ALONE].contains(&it.why.as_str())
                && !it.why.starts_with(PASSED)
                && self.answered_by(&it.call).is_none()
        })
    }

    /// Who is out at work that has no answer, and has no new attempts at it.
    #[must_use]
    pub fn outages(&self) -> Vec<&Missed> {
        let waits = |it: &&Missed| {
            it.is_out() && (it.outage.as_ref()).is_none_or(|outage| outage.renewed.is_none())
        };
        self.unanswered().filter(waits).collect()
    }

    /// Whose answers were refused at work that has none, where nobody who may do that
    /// work is out.
    fn refusals(&self) -> impl Iterator<Item = &Missed> {
        self.unanswered().filter(|it| {
            let mut all = self.unanswered();
            !all.any(|other| other.is_out() && same_work(&other.call, &it.call))
        })
    }

    /// Those of them whose one more set of attempts was refused too, as far as their
    /// whole work is given up.
    #[must_use]
    pub fn given_up(&self) -> Vec<&Missed> {
        let once = |it: &Missed| it.refused == Some(Refused::Once);
        self.refusals()
            .filter(|it| {
                let mut all = self.refusals();
                !all.any(|other| once(other) && same_work(&other.call, &it.call))
            })
            .collect()
    }

    /// Give one more set of attempts to each whose answers were refused, as far as its
    /// work `holds` the review and nobody who may do it is out. Each goes on in a new
    /// session. Whether there is one.
    pub fn ask_again(&mut self, holds: impl Fn(&CallId) -> bool) -> bool {
        let once = self
            .refusals()
            .filter(|it| it.refused == Some(Refused::Once) && holds(&it.call));
        let once: Vec<CallId> = once.map(|it| it.call.clone()).collect();
        self.afresh(&once);
        !once.is_empty()
    }

    /// The same for work that was given up, as far as it [`Self::may_go_on`] in `run`.
    pub fn take_up(&mut self, run: &str, holds: impl Fn(&CallId) -> bool) {
        let all = self.given_up().into_iter();
        let all = all.filter(|it| self.may_go_on(it, run) && holds(&it.call));
        let all: Vec<CallId> = all.map(|it| it.call.clone()).collect();
        self.afresh(&all);
    }

    /// Whether what was given up as `one` may be asked for again in `run`: the operator
    /// has answered, or another run asked last. One that declined is never asked again.
    #[must_use]
    pub fn may_go_on(&self, one: &Missed, run: &str) -> bool {
        let own = self.calls.iter().rev();
        let mut own = own.filter(|call| same_work(&call.id, &one.call));
        let last = own.find_map(|call| call.executions.last());
        one.why != DECLINED
            && (one.refused == Some(Refused::Asked) || last.is_some_and(|last| last.run != run))
    }

    fn afresh(&mut self, whose: &[CallId]) {
        let from = self.calls.len();
        for one in self.missed.iter_mut().filter(|it| whose.contains(&it.call)) {
            one.refused = Some(Refused::Again { from });
        }
        for one in self.generations.iter_mut().filter(|it| it.lost.is_none()) {
            if whose.iter().any(|it| it.reviewer == one.by) {
                one.lost = Some("its answers were refused".to_owned());
            }
        }
    }

    /// Record that the operator was asked about the work that was given up.
    pub fn told(&mut self) {
        let all: Vec<CallId> = (self.given_up().into_iter())
            .map(|it| it.call.clone())
            .collect();
        for one in self.missed.iter_mut().filter(|it| all.contains(&it.call)) {
            one.refused = Some(Refused::Asked);
        }
    }

    /// Record at the time `at` that the review waits for the reviewers in `out`, some
    /// of [`Self::outages`]. One that waited before does so since then.
    pub fn wait_for(&mut self, out: &[CallId], at: &str) {
        for one in self.missed.iter_mut().filter(|it| out.contains(&it.call)) {
            one.outage.get_or_insert_with(|| Outage {
                since: at.to_owned(),
                renewed: None,
            });
        }
    }

    /// Give each reviewer that the review waits for its attempts again.
    pub fn renew(&mut self) {
        let waits: Vec<CallId> = (self.outages().into_iter())
            .filter(|it| it.outage.is_some())
            .map(|it| it.call.clone())
            .collect();
        for one in self.missed.iter_mut().filter(|it| waits.contains(&it.call)) {
            if let Some(outage) = &mut one.outage {
                outage.renewed = Some(self.calls.len());
            }
        }
    }

    /// Whether the reviewer of `id` gave no answer to that work and has new attempts.
    #[must_use]
    pub fn is_renewed(&self, id: &CallId) -> bool {
        self.renewed(id).is_some()
    }

    fn renewed(&self, id: &CallId) -> Option<usize> {
        (self.missed.iter())
            .find(|it| it.call.reviewer == id.reviewer && same_work(&it.call, id))
            .and_then(|it| {
                let again = match it.refused {
                    Some(Refused::Again { from }) => Some(from),
                    _ => None,
                };
                again.max(it.outage.as_ref().and_then(|outage| outage.renewed))
            })
    }

    /// The number of the last attempt that the reviewer of `id` has at that work, by
    /// `most` where fewer than [`ATTEMPTS`] are left. Those from before
    /// it got new ones don't count. Where it declined, it has no other one.
    #[must_use]
    pub fn limit(&self, id: &CallId, most: u32) -> u32 {
        let (before, since) = self.calls.split_at(self.renewed(id).unwrap_or(0));
        let own = |it: &&Call| it.id.reviewer == id.reviewer && same_work(&it.id, id);
        if let Some(last) = since.iter().filter(own).find(|it| it.declined()) {
            return last.id.attempt;
        }
        let before = before.iter().filter(own).count();
        ATTEMPTS.min(most) + u32::try_from(before).unwrap_or(u32::MAX - ATTEMPTS)
    }

    /// Why the answer of the attempt before `id` could not be read, if that is
    /// what ended it. In the one more set of a reviewer whose answers were refused, all
    /// the reasons at that work, whoever answered.
    #[must_use]
    pub fn refused_before(&self, id: &CallId) -> Option<String> {
        let mut own = self.missed.iter().filter(|it| same_work(&it.call, id));
        let again = own.any(|it| {
            it.call.reviewer == id.reviewer && matches!(it.refused, Some(Refused::Again { .. }))
        });
        if !again {
            let before =
                |call: &&Call| same_work(&call.id, id) && call.id.attempt + 1 == id.attempt;
            return self
                .calls
                .iter()
                .rfind(before)?
                .refusal()
                .map(str::to_owned);
        }
        let mut all = self.reasons(id);
        all.retain(|why| *why != DECLINED);
        (!all.is_empty()).then(|| all.join("; and another one: "))
    }

    /// Why the answer before the call `id`, which is chosen, was refused, where that
    /// call goes on in the session that gave it, and so has only to correct it.
    #[must_use]
    pub fn corrects(&self, id: &CallId) -> Option<&str> {
        let now = self.calls.iter().find(|it| it.id == *id)?;
        let before = self.before(id)?;
        let goes_on = now.resumes.is_some() && now.generation == before.generation;
        before.refusal().filter(|_| goes_on)
    }

    /// Whether the call `id` is made again since the answer before it was refused for
    /// its form.
    #[must_use]
    pub fn repeats_for_form(&self, id: &CallId) -> bool {
        self.before(id).is_some_and(|it| {
            matches!(
                it.state,
                State::Ended {
                    end: End::Refused {
                        of: Some(Lack::Form),
                        ..
                    }
                }
            )
        })
    }

    /// The attempt of the same reviewer before `id`.
    fn before(&self, id: &CallId) -> Option<&Call> {
        let attempt = id.attempt.checked_sub(1)?;
        self.calls.iter().find(|it| {
            it.id.reviewer == id.reviewer && it.id.attempt == attempt && same_work(&it.id, id)
        })
    }

    /// The different reasons for which answers to the work of `id` were refused, whoever
    /// gave them. They hold no text of an answer.
    #[must_use]
    pub fn reasons(&self, id: &CallId) -> Vec<&str> {
        let mut all = Vec::new();
        for call in self.calls.iter().filter(|call| same_work(&call.id, id)) {
            all.extend(call.refusal().filter(|why| !all.contains(why)));
        }
        all
    }

    /// How the last attempt of the reviewer of `id` at that work ended.
    #[must_use]
    pub fn last_end(&self, id: &CallId) -> Option<&End> {
        let own = |call: &&Call| call.id.reviewer == id.reviewer && same_work(&call.id, id);
        match &self.calls.iter().rfind(own)?.state {
            State::Ended { end } => Some(end),
            State::Planned | State::Started => None,
        }
    }

    /// The attempts at the work of `id` on record, and those that never came to a
    /// launch because the reviewer was out.
    #[must_use]
    pub fn attempted(&self, id: &CallId) -> Vec<CallId> {
        let launched = self.calls.iter().filter(|call| !call.executions.is_empty());
        let mut all: Vec<CallId> = launched.map(|call| call.id.clone()).collect();
        for missed in &self.missed {
            if !all.contains(&missed.call) {
                all.push(missed.call.clone());
            }
        }
        all.retain(|call| same_work(call, id));
        all
    }

    /// The call that answered the work of `id`, by whomever.
    #[must_use]
    pub fn answered_by(&self, id: &CallId) -> Option<&CallId> {
        (self.calls.iter())
            .find(|call| same_work(&call.id, id) && call.answered())
            .map(|call| &call.id)
    }

    /// Who gave the conversation's last answer.
    #[must_use]
    pub fn last_to_answer(&self) -> Option<&Party> {
        let call = self.calls.iter().rev().find(|call| call.answered())?;
        Some(&call.id.reviewer)
    }

    /// Take the answer of the attempt `id` itself.
    ///
    /// # Errors
    /// Another attempt replaced it, or no answer of it is on record.
    pub fn takes(&self, id: &CallId) -> Result<(), String> {
        if (self.calls.iter()).any(|call| call.id == *id && call.answered()) {
            Ok(())
        } else if self.is_superseded(id) {
            Err(format!("{id} was replaced before it answered"))
        } else {
            Err(format!("{} has no answer of {id}", self.id))
        }
    }

    /// It as others may read it: why a call failed or was refused, a session was
    /// lost or a reviewer was out can quote what the program printed, which stays
    /// on its machine.
    #[must_use]
    pub fn without_output(&self) -> Self {
        const LOCAL: &str = "the reason stayed on the machine that it ran on";
        // What the record itself goes by quotes nothing.
        let local = |why: &mut String| {
            if why.starts_with(PASSED) {
                *why = format!("{PASSED}{LOCAL}");
            } else if why != DECLINED {
                LOCAL.clone_into(why);
            }
        };
        let mut shown = self.clone();
        for call in &mut shown.calls {
            if let State::Ended {
                end: End::Failed { why } | End::Refused { why, .. } | End::SessionLost { why },
            } = &mut call.state
            {
                local(why);
            }
        }
        for lost in shown
            .generations
            .iter_mut()
            .filter_map(|it| it.lost.as_mut())
        {
            LOCAL.clone_into(lost);
        }
        for one in &mut shown.missed {
            local(&mut one.why);
        }
        shown
    }

    /// Count every answered call whose answer `is_here` denies as superseded,
    /// its charge kept: it was lost with the machine it was given on. Its work
    /// is due again, and should that answer come later, it is refused.
    pub fn lose_answers(&mut self, is_here: impl Fn(&CallId) -> bool) {
        for call in &mut self.calls {
            if let State::Ended {
                end: end @ End::Answered,
            } = &mut call.state
                && !is_here(&call.id)
            {
                *end = End::Superseded;
            }
        }
    }

    /// Go on in no session of `by` that `holds` denies: it isn't shown to be the
    /// account's here. A call that was planned in one goes on in a new one.
    ///
    /// # Errors
    /// What `holds` fails with.
    pub fn disown(
        &mut self,
        by: &Party,
        holds: impl Fn(&str) -> Result<bool, String>,
    ) -> Result<(), String> {
        for one in self.generations.iter_mut().filter(|one| one.by == *by) {
            if let Some(session) = &one.session
                && one.lost.is_none()
                && !holds(session)?
            {
                one.lost = Some("it isn't shown to be this account's".to_owned());
            }
        }
        Ok(())
    }

    /// Whether `earlier` is a state that this conversation has been in, so that
    /// nothing of it is missing here.
    #[must_use]
    pub fn goes_on_from(&self, earlier: &Self) -> bool {
        let session = |now: &Generation, then: &Generation| {
            (&now.by, &now.runs_on, now.began) == (&then.by, &then.runs_on, then.began)
                && (then.session.is_none() || now.session == then.session)
                && (then.lost.is_none() || now.lost.is_some())
        };
        let call = |now: &Call, then: &Call| {
            // Only a call still to be launched may move to another session.
            let same = (now.generation, &now.resumes) == (then.generation, &then.resumes);
            now.id == then.id
                && (same || then.state == State::Planned)
                && now.signed_out >= then.signed_out
                && now.executions.len() >= then.executions.len()
                && (now.executions.iter().zip(&then.executions))
                    .all(|(now, then)| now.goes_on_from(then))
                // What has ended is launched no more.
                && (!matches!(then.state, State::Ended { .. })
                    || now.executions.len() == then.executions.len())
                && (now.state).goes_on_from(
                    &then.state,
                    now.executions.len() > then.executions.len(),
                )
        };
        let totals = |then: &ThreadTotal| {
            (self.totals.iter())
                .any(|now| now.thread == then.thread && now.total.highest(&then.total) == now.total)
        };
        self.id == earlier.id
            && self.generations.len() >= earlier.generations.len()
            && (self.generations.iter().zip(&earlier.generations))
                .all(|(now, then)| session(now, then))
            && self.calls.len() >= earlier.calls.len()
            && (self.calls.iter().zip(&earlier.calls)).all(|(now, then)| call(now, then))
            && earlier.totals.iter().all(totals)
            && (earlier.missed.iter())
                .all(|then| self.missed.iter().any(|now| now.call == then.call))
            && (earlier.awaits.iter()).all(|then| {
                let own = |now: &CallId| now.reviewer == then.reviewer && same_work(now, then);
                self.awaits.iter().any(own) || self.calls.iter().any(|call| own(&call.id))
            })
    }

    /// Whether another attempt began before the end of `id` was known, so that
    /// an answer of it is never taken.
    #[must_use]
    pub fn is_superseded(&self, id: &CallId) -> bool {
        let superseded = |state: &State| {
            matches!(
                state,
                State::Ended {
                    end: End::Superseded,
                }
            )
        };
        (self.calls.iter()).any(|call| call.id == *id && superseded(&call.state))
    }
}

impl State {
    /// Whether a call can come to it from `earlier`, `again` where it was
    /// launched since. An end stays, but an answer can be lost.
    fn goes_on_from(&self, earlier: &Self, again: bool) -> bool {
        match (earlier, self) {
            (Self::Planned, Self::Planned) | (Self::Started, _) => true,
            (Self::Planned, _) => again,
            (Self::Ended { end }, Self::Ended { end: now }) => {
                now == end || (end, now) == (&End::Answered, &End::Superseded)
            }
            (Self::Ended { .. }, _) => false,
        }
    }
}

impl Execution {
    /// Whether nothing told yet how it ended.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.ended.is_none()
    }

    /// Whether it is `earlier`, of which its end and charge alone can come late.
    fn goes_on_from(&self, earlier: &Self) -> bool {
        let told = Self {
            ended: self.ended.clone(),
            charge: self.charge,
            ..earlier.clone()
        };
        self == earlier || (earlier.is_open() && *self == told)
    }
}

impl Call {
    /// Its last launch.
    #[must_use]
    pub fn launched(&self) -> Launched {
        Launched {
            call: self.id.clone(),
            launch: u32::try_from(self.executions.len()).unwrap_or(u32::MAX),
        }
    }

    /// Whether its answer was taken.
    #[must_use]
    pub const fn answered(&self) -> bool {
        matches!(self.state, State::Ended { end: End::Answered })
    }
}

/// Whether two calls of one conversation are at the same duty and part of the
/// same round.
fn same_work(one: &CallId, other: &CallId) -> bool {
    let work = |call: &CallId| -> (Place, Duty, u32) { (call.place.clone(), call.duty, call.part) };
    work(one) == work(other)
}

impl Record for Conversation {
    const KIND: &'static str = "review-conversation";
    const VERSION: u32 = 1;
    type Id = ConversationId;

    fn id(&self) -> ConversationId {
        self.id.clone()
    }

    fn check(&self) -> Result<(), String> {
        if review_of(&self.id.review) != self.id.review {
            return Err("it is named by a round or a check, not by its review".to_owned());
        }
        for one in &self.generations {
            let what = format!("a session of {}", one.by);
            filled(&what, "model", &one.runs_on.setup.model)?;
            if !is_token(&one.runs_on.account) {
                return Err(format!("{what}: its account is no plain name"));
            }
            if let Some(session) = &one.session {
                filled(&what, "id", session)?;
            }
        }
        distinct("a call", self.calls.iter().map(|call| &call.id))?;
        for call in &self.calls {
            call.id.check()?;
            if ConversationId::of(&call.id) != self.id {
                return Err(format!("{} is no call of it", call.id));
            }
            let Some(generation) = self.generations.get(call.generation) else {
                return Err(format!("{} is of no session", call.id));
            };
            if generation.by != call.id.reviewer {
                return Err(format!(
                    "{} is in the session of {}",
                    call.id, generation.by
                ));
            }
            if call.executions.is_empty() && call.state != State::Planned {
                return Err(format!("{} ran and was never launched", call.id));
            }
            for one in &call.executions {
                let times = std::iter::once(&one.began).chain(&one.ended);
                let named = is_token(&one.session) && is_token(&one.run);
                if !named || !times.map(|at| parse_utc(at)).all(|at| at.is_some()) {
                    return Err(format!("a launch of {} names no run or time", call.id));
                }
                let ran_in = self.generations.get(one.generation);
                if ran_in.is_none_or(|it| it.by != call.id.reviewer) {
                    return Err(format!("a launch of {} is of no session", call.id));
                }
            }
            if call.resumes.is_some() && call.resumes != generation.session {
                return Err(format!("{} continues another session", call.id));
            }
        }
        distinct(
            "work that was missed",
            self.missed.iter().map(|it| &it.call),
        )?;
        for one in &self.missed {
            one.call.check()?;
            filled(&one.call.to_string(), "reason", &one.why)?;
            if ConversationId::of(&one.call) != self.id {
                return Err(format!("{} is no call of it", one.call));
            }
            if let Some(outage) = &one.outage
                && (parse_utc(&outage.since).is_none()
                    || outage.renewed.is_some_and(|from| from > self.calls.len()))
            {
                return Err(format!("the outage at {} is damaged", one.call));
            }
        }
        for call in &self.awaits {
            call.check()?;
            if ConversationId::of(call) != self.id {
                return Err(format!("{call} is no call of it"));
            }
        }
        distinct("a thread's total", self.totals.iter().map(|it| &it.thread))
    }
}
