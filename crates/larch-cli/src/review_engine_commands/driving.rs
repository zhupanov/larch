//! One reviewer's call at one duty, in its open conversation (#9830).
//!
//! Each step is on disk before the next one: the choice, the launch, the reply
//! and the conversation with what the call used. The same work asked for again
//! goes on where a stopped one ended. It launches no call that has a reply, and
//! none that may have run until its caller counts that one as lost.

use crate::{
    implement_epic_commands::round_files::write_durable, review_engine_commands::outages::causes,
    run_and_debug_commands::review::held,
};
use larch_adapters::vendor_reviewers::PanelCallResult;
use larch_core::{
    OrderedJson,
    implement_epic::{cost::prices::PriceTable, panel_answer::Fault},
    read_optional_text,
    review_engine::{
        call::{CallId, Duty},
        conversation::{
            Call, Conversation, ConversationId, DECLINED, End, Execution, Lack, Launch, Launched,
            Missed, Next, Ran, Reply, RunsOn, Silence, Spent, State, Terms,
        },
        ledger::bounded,
        material::{correction, earlier_file},
        record::{Record, read, take, write},
        searching::declines,
        subject::{Party, Unit},
    },
    reviewer_panel::Outcome,
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// A conversation's file in its reviewer's directory.
pub const CONVERSATION: &str = "conversation.json";
/// The files a call reads, in its directory.
pub const STAGE: &str = "stage";
/// What a call is bound to, in its directory.
pub const ASKED: &str = "asked.json";

/// The files of a call launched so, by their paths, beside those of
/// [`Launch::unseen`], which [`drive`] adds. The text says why the last
/// attempt's answer could not be read.
pub type Files<'a> = dyn Fn(&Launch, Option<&str>) -> Vec<(String, String)> + 'a;

/// What one reviewer is asked, and where its conversation is.
pub struct Work<'a, T> {
    /// The directory of the reviewer's conversation. One call at a time runs
    /// in it.
    pub dir: &'a Path,
    /// The first attempt.
    pub call: &'a CallId,
    /// What it runs on, or why it can't be called. That matters only once a
    /// launch is due: what is on record is taken first.
    pub runs_on: Result<&'a RunsOn, &'a Out>,
    /// What the answer will be about, such as commits. The same call for
    /// another text is refused.
    pub bound: &'a str,
    pub files: &'a Files<'a>,
    /// Read an answer. It gives the same for the same reply.
    pub read: &'a dyn Fn(&Reply) -> Result<T, Fault>,
    /// Count this launch, whose end nobody knows, as a failed attempt. It is
    /// one that [`Ended::Uncertain`] named, and holds for no other.
    pub lost: Option<&'a Launched>,
    /// Whether the account that calls are made under holds this session, by its
    /// private record. No other is resumed: a new one begins.
    pub holds: &'a dyn Fn(&str) -> Result<bool, String>,
    pub ledger: Ledger<'a>,
    /// The most attempts at it, where fewer than its reviewer has are left.
    pub most: u32,
    /// The answer of this launch when it came back from a comment, without the
    /// reply it was read from. It must be to the same question.
    pub restored: &'a dyn Fn(&Launched) -> Result<Option<T>, String>,
}

/// Whose calls are paid for, at which prices.
#[derive(Clone, Copy)]
pub struct Ledger<'a> {
    /// The key of the session that launches them.
    pub session: &'a str,
    /// The name of its run directory.
    pub run: &'a str,
    /// Those of the run's own installation.
    pub prices: &'a PriceTable,
    /// The time, `YYYY-MM-DDTHH:MM:SSZ`.
    pub now: &'a (dyn Fn() -> String + Sync),
    /// Waits until the call may start, before anything of its launch is on
    /// record. Its error means that nothing was launched.
    pub admit: &'a Admit<'a>,
    /// The call that `admit` let in is over, or was never launched. Called once
    /// for each, whatever became of it.
    pub leave: &'a (dyn Fn(&CallId) + Sync),
    /// Is told of each attempt without an answer that could be taken, and why, before the
    /// next one begins. It is told again when the work is taken up later, so that a stop
    /// in between loses nothing.
    pub retries: &'a Retries<'a>,
}

/// As [`Ledger::admit`]. Several calls ask at the same time.
pub type Admit<'a> = dyn Fn(&CallId, &Launch) -> Result<(), String> + Sync + 'a;

/// As [`Ledger::retries`]. Several works go on at the same time.
pub type Retries<'a> = dyn Fn(&CallId, &str) -> Result<(), String> + Sync + 'a;

/// Why a reviewer can't be called, as the session's probe found it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Out {
    /// It has no login. Its calls wait for the same account, and nobody takes
    /// them (contract 13).
    SignedOut,
    /// Anything else, such as a program that isn't installed.
    Unavailable(String),
}

/// How the work ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ended<T> {
    Answered(T),
    /// Every attempt failed: why the last one did.
    Failed(String),
    /// The same where the last one brought an answer that was refused, and why.
    Refused(String),
    /// Someone stopped the call. The same work asked for again launches it
    /// again, as the same attempt. So it does after the next two.
    Stopped,
    /// The program is not signed in to the account chosen.
    SignedOut,
    /// The launch was refused before anything ran.
    NotLaunched(String),
    /// A launch is due, and the reviewer can't be called.
    Out(Out),
    /// This launch may have run and been paid for, and left no reply.
    Uncertain(Box<Launched>),
}

impl<T> Ended<T> {
    /// How and why the reviewer gave no answer, so that another may take the work.
    pub(super) fn silence(&self) -> Option<(Silence, &str)> {
        match self {
            Self::Failed(why) | Self::Out(Out::Unavailable(why)) => Some((Silence::Out, why)),
            Self::Refused(why) => Some((Silence::Refused, why)),
            _ => None,
        }
    }
}

/// What a launched call brought.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Brought {
    pub ran: Ran,
    pub answer: String,
    pub session: Option<String>,
    pub spent: Spent,
}

impl From<PanelCallResult> for Brought {
    fn from(result: PanelCallResult) -> Self {
        let why = result.outcome.reason();
        Self {
            ran: match result.outcome {
                Outcome::Answered => Ran::Answered,
                Outcome::SessionLost | Outcome::OtherSession => Ran::SessionLost { why },
                Outcome::Stopped => Ran::Stopped,
                Outcome::NotLoggedIn => Ran::SignedOut,
                Outcome::TimedOut { .. }
                | Outcome::RateLimited
                | Outcome::Capacity
                | Outcome::Failed { .. }
                | Outcome::RunnerError { .. }
                | Outcome::NoSession => Ran::Failed { why },
            },
            answer: result.answer,
            session: result.session_id,
            spent: Spent {
                usage: result.usage,
                whole: result.usage_whole,
                thread: result.codex_thread,
                total: result.codex_total,
            },
        }
    }
}

/// Calls [`Ledger::leave`] at the end of a call, also when it panics.
struct Over<'a>(&'a (dyn Fn(&CallId) + Sync), &'a CallId);

impl Drop for Over<'_> {
    fn drop(&mut self) {
        (self.0)(self.1);
    }
}

/// Runs one call, by the attempt that it is, in the directory of its files. Its
/// error means that nothing was launched.
pub type Launcher<'a> = dyn FnMut(&CallId, &Launch, &Path) -> Result<Brought, String> + 'a;

/// Why a call that ended so is made again, in words that a log may have: of a failure its
/// kind alone, which stands before the first colon. What follows is a program's own words,
/// or names a file here. The reason of a refusal can have words of the answer.
pub(super) fn untaken(end: &End) -> String {
    match end {
        End::Refused { why, .. } => format!("its answer was refused: {}", causes(&[why])),
        End::SessionLost { .. } => "its session was lost".to_owned(),
        End::Failed { why } => {
            let kind = why.split(": ").next().unwrap_or_default();
            format!("it gave no answer: {kind}")
        }
        End::Superseded | End::Answered => {
            "nobody knows how it ended, or its answer is gone".to_owned()
        }
    }
}

/// Have `work` answered, in as many calls of `launch` as its reviewer has attempts
/// left ([`Conversation::limit`]).
///
/// # Errors
/// Another call runs in the conversation, a record can't be read or written,
/// or the call was begun for something else.
pub fn drive<T>(work: &Work<'_, T>, launch: &mut Launcher<'_>) -> Result<Ended<T>, String> {
    if work.call.attempt != 1 {
        return Err(format!("{} is no first attempt", work.call));
    }
    // A role that only searched parts so far has no conversation on the whole yet.
    fs::create_dir_all(work.dir).map_err(|error| format!("{}: {error}", work.dir.display()))?;
    let _held = held(work.dir)?;
    let mut kept = Kept::open(work)?;
    is_bound(work)?;
    let mut id = work.call.clone();
    loop {
        let next = match work.runs_on {
            Ok(runs_on) => {
                (kept.conversation).disown(&id.reviewer, work.holds)?;
                kept.conversation.plan(&id, runs_on)?
            }
            Err(out) => match kept.conversation.known(&id) {
                Some(known) => known,
                None if *out == Out::SignedOut => {
                    kept.conversation.await_login(&id);
                    kept.save()?;
                    return Ok(Ended::Out(Out::SignedOut));
                }
                // Its account is awaited, whatever a later probe says of it.
                None if kept.conversation.waits_for_login(&id) => {
                    return Ok(Ended::Out(Out::SignedOut));
                }
                None => return Ok(Ended::Out(out.clone())),
            },
        };
        match next {
            Next::Launch(chosen) => {
                if let Err(why) = (work.ledger.admit)(&id, &chosen) {
                    return Ok(Ended::NotLaunched(why));
                }
                let _over = Over(work.ledger.leave, &id);
                kept.launch(work, (&id, &chosen), launch)?;
            }
            Next::Uncertain(open) => {
                let Some(reply) = reply(work.dir, &open)? else {
                    if work.lost != Some(&open) {
                        return Ok(Ended::Uncertain(Box::new(open)));
                    }
                    (kept.conversation).end(&open.call, End::Superseded, None)?;
                    kept.save()?;
                    continue;
                };
                if let Some(ended) = kept.settle(work, &reply)? {
                    return Ok(ended);
                }
            }
            Next::Answered(by) => {
                let answer = match reply(work.dir, &by)? {
                    Some(reply) => (work.read)(&reply).map_err(|fault| fault.to_string())?,
                    None => (work.restored)(&by)?.ok_or_else(|| format!("{by} has no reply"))?,
                };
                return Ok(Ended::Answered(answer));
            }
            Next::Ended(end) if id.attempt < kept.conversation.limit(&id, work.most) => {
                (work.ledger.retries)(&id, &untaken(&end))?;
                id.attempt += 1;
            }
            Next::Ended(end) => {
                let last = kept.conversation.last_end(&id).cloned();
                return Ok(match last.unwrap_or(end) {
                    End::Refused { why, .. } => Ended::Refused(why),
                    End::Failed { why } | End::SessionLost { why } => Ended::Failed(why),
                    End::Superseded | End::Answered => {
                        Ended::Failed("nobody knows how it ended".to_owned())
                    }
                });
            }
        }
    }
}

/// Have work answered by `drive`, with each launch of `lost` counted that it
/// meets. Whoever the work is asked of, the open launch may be another
/// reviewer's at the same work.
///
/// # Errors
/// Those of `drive`.
pub fn counting<T>(
    lost: &[Launched],
    mut drive: impl FnMut(Option<&Launched>) -> Result<Ended<T>, String>,
) -> Result<Ended<T>, String> {
    let mut counted = None;
    loop {
        let ended = drive(counted)?;
        let next = match &ended {
            Ended::Uncertain(open) => lost.iter().find(|it| **it == **open),
            _ => None,
        };
        if next.is_none() || next == counted {
            return Ok(ended);
        }
        counted = next;
    }
}

/// Record in the conversation in `dir` that the reviewer of `call` gave no answer to
/// that work, as [`Conversation::miss`] does.
///
/// # Errors
/// Another call runs in the conversation, or its record can't be read or
/// written.
pub fn miss(dir: &Path, call: &CallId, how: (Silence, &str)) -> Result<Missed, String> {
    let _held = held(dir)?;
    let kept = load(dir, CONVERSATION, &ConversationId::of(call))?;
    let mut conversation = kept.unwrap_or_else(|| Conversation::new(call));
    let missed = conversation.miss(call, how)?;
    save(dir, CONVERSATION, &conversation)?;
    Ok(missed)
}

/// How the work `now` ended, which was asked for as `first`. Where that has an answer
/// to another question, `now` is a later part of it, and a miss of its own: a review
/// waits for the part that has no answer.
///
/// # Errors
/// As [`miss`].
pub(super) fn ended_as<T>(
    dir: &Path,
    (first, now): (&CallId, &CallId),
    ended: Ended<T>,
) -> Result<Ended<T>, String> {
    if first != now
        && let Some(how) = ended.silence()
    {
        miss(dir, now, how)?;
    }
    Ok(ended)
}

/// Let `act` change the conversation in `dir`, whose record is there.
///
/// # Errors
/// As [`miss`].
pub(super) fn change<T>(dir: &Path, act: impl FnOnce(&mut Conversation) -> T) -> Result<T, String> {
    let _held = held(dir)?;
    let path = dir.join(CONVERSATION);
    let kept = written::<Conversation>(&path)?;
    let mut conversation = kept.ok_or_else(|| format!("{}: it is gone", path.display()))?;
    let before = conversation.clone();
    let given = act(&mut conversation);
    if conversation != before {
        save(dir, CONVERSATION, &conversation)?;
    }
    Ok(given)
}

/// Why the reviewer of `call` was out at that work, if it is on record.
///
/// # Errors
/// The record can't be read.
pub fn missed(dir: &Path, call: &CallId) -> Result<Option<Missed>, String> {
    let kept: Option<Conversation> = load(dir, CONVERSATION, &ConversationId::of(call))?;
    Ok(kept.and_then(|kept| kept.missed.into_iter().find(|it| it.call == *call)))
}

/// Whether the reviewer of `call` gave no answer to that work, and has attempts at it
/// again.
///
/// # Errors
/// The record can't be read.
pub(super) fn is_renewed(dir: &Path, call: &CallId) -> Result<bool, String> {
    let kept: Option<Conversation> = load(dir, CONVERSATION, &ConversationId::of(call))?;
    Ok(kept.is_some_and(|kept| kept.is_renewed(call)))
}

/// The attempts at the work of `call` that the conversation in `dir` records.
///
/// # Errors
/// The record can't be read.
pub fn attempted(dir: &Path, call: &CallId) -> Result<Vec<CallId>, String> {
    let kept: Option<Conversation> = load(dir, CONVERSATION, &ConversationId::of(call))?;
    Ok(kept.map_or_default(|kept| kept.attempted(call)))
}

/// Whether the work of `call` has an answer in the conversation in `dir`, by
/// whomever.
///
/// # Errors
/// The record can't be read.
pub(super) fn answered(dir: &Path, call: &CallId) -> Result<bool, String> {
    let kept: Option<Conversation> = load(dir, CONVERSATION, &ConversationId::of(call))?;
    let known = kept.and_then(|kept| kept.known(call));
    Ok(matches!(known, Some(Next::Answered(_))))
}

/// Who gave the last answer in the conversation of `call`, which is in `dir`.
///
/// # Errors
/// The record can't be read.
pub(super) fn last_to_answer(dir: &Path, call: &CallId) -> Result<Option<Party>, String> {
    let kept: Option<Conversation> = load(dir, CONVERSATION, &ConversationId::of(call))?;
    Ok(kept.and_then(|kept| kept.last_to_answer().cloned()))
}

/// The call that answered the work of `call`, what it wrote, and the directory of the
/// files that it read. `None` where this machine didn't make it.
///
/// # Errors
/// The record or the reply can't be read.
pub(super) fn wrote(
    dir: &Path,
    call: &CallId,
) -> Result<Option<(CallId, String, PathBuf)>, String> {
    let kept: Option<Conversation> = load(dir, CONVERSATION, &ConversationId::of(call))?;
    let Some(Next::Answered(by)) = kept.and_then(|kept| kept.known(call)) else {
        return Ok(None);
    };
    Ok(reply(dir, &by)?.map(|reply| {
        let read = dir.join(call_dir(&by.call)).join(STAGE);
        (by.call, reply.answer, read)
    }))
}

/// The conversation and where it is kept.
struct Kept<'a> {
    dir: &'a Path,
    conversation: Conversation,
}

impl<'a> Kept<'a> {
    /// The conversation as it is on disk, with the charge of every late reply.
    fn open<T>(work: &Work<'a, T>) -> Result<Self, String> {
        let id = ConversationId::of(work.call);
        let conversation = load(work.dir, CONVERSATION, &id)?;
        let mut kept = Self {
            dir: work.dir,
            conversation: conversation.unwrap_or_else(|| Conversation::new(work.call)),
        };
        let superseded = State::Ended {
            end: End::Superseded,
        };
        let is_open = |call: &&Call| call.executions.last().is_some_and(Execution::is_open);
        let late: Vec<Launched> = (kept.conversation.calls.iter())
            .filter(|call| call.state == superseded)
            .filter(is_open)
            .map(Call::launched)
            .collect();
        for of in late {
            if let Some(reply) = reply(kept.dir, &of)? {
                (kept.conversation).end(&of.call, End::Superseded, Some(&reply))?;
                kept.save()?;
            }
        }
        Ok(kept)
    }

    fn save(&self) -> Result<(), String> {
        save(self.dir, CONVERSATION, &self.conversation)
    }

    /// Launch the call `id` as `chosen` and keep its reply. What it was is
    /// settled from the reply alone.
    fn launch<T>(
        &mut self,
        work: &Work<'_, T>,
        (id, chosen): (&CallId, &Launch),
        launch: &mut Launcher<'_>,
    ) -> Result<(), String> {
        if !is_bound(work)? {
            keep(self.dir, &asked(work.call), work.bound.as_bytes())?;
        }
        self.save()?;
        let refused = self.conversation.refused_before(id);
        let mut files = (work.files)(chosen, refused.as_deref());
        for of in &chosen.unseen {
            let answer = match reply(self.dir, of)? {
                Some(earlier) => earlier.answer,
                None => text(&self.dir.join(restored_file(&of.call)))?
                    .ok_or_else(|| format!("{of} has no reply"))?,
            };
            files.push((earlier_file(of), answer));
        }
        if let Some(why) = self.conversation.corrects(id)
            && let Some((_, brief)) = files.iter_mut().find(|(name, _)| name == "brief.md")
        {
            *brief = correction(why);
        }
        let stage = stage(self.dir, id, &files)?;
        // One without a price is never launched.
        let on = &chosen.runs_on;
        let terms = Terms {
            session: work.ledger.session,
            run: work.ledger.run,
            at: &(work.ledger.now)(),
            rate: (work.ledger.prices).lookup(&on.setup.model, on.billing)?,
        };
        let of = self.conversation.start(id, terms)?;
        self.save()?;
        let brought = launch(id, chosen, &stage).unwrap_or_else(|why| Brought {
            ran: Ran::NotLaunched { why },
            answer: String::new(),
            session: None,
            spent: Spent {
                whole: true,
                ..Spent::default()
            },
        });
        let reply = Reply {
            of,
            ran: brought.ran,
            answer: brought.answer,
            session: brought.session,
            spent: brought.spent,
            ended: (work.ledger.now)(),
        };
        save(self.dir, &reply_file(&reply.of), &reply)
    }

    /// Record what became of the call of `reply`, with what it used, at once.
    /// One that was no attempt ends the work for now.
    fn settle<T>(&mut self, work: &Work<'_, T>, reply: &Reply) -> Result<Option<Ended<T>>, String> {
        let end = match &reply.ran {
            Ran::Answered if declines(&reply.answer) => End::Refused {
                why: DECLINED.to_owned(),
                of: Some(Lack::Content),
            },
            Ran::Answered => match (work.read)(reply) {
                Ok(_) => End::Answered,
                Err(fault) => End::Refused {
                    why: fault.correction(),
                    of: Some(if fault.is_of_content() {
                        Lack::Content
                    } else {
                        Lack::Form
                    }),
                },
            },
            Ran::SessionLost { why } => End::SessionLost { why: why.clone() },
            Ran::Failed { why } => End::Failed { why: why.clone() },
            Ran::Stopped => return self.halted(reply, Ended::Stopped),
            Ran::SignedOut => return self.halted(reply, Ended::SignedOut),
            Ran::NotLaunched { why } => {
                return self.halted(reply, Ended::NotLaunched(why.clone()));
            }
        };
        (self.conversation).end(&reply.of.call, end, Some(reply))?;
        self.save()?;
        Ok(None)
    }

    /// Leave the call of `reply` to be launched again, what it used counted.
    fn halted<T>(&mut self, reply: &Reply, ended: Ended<T>) -> Result<Option<Ended<T>>, String> {
        self.conversation.again(reply)?;
        self.save()?;
        Ok(Some(ended))
    }
}

/// The directory of one duty and part of a round, below the conversation's.
fn below(id: &CallId) -> String {
    let duty = match id.duty {
        Duty::Search => "search",
        Duty::Position => "position",
        Duty::Discuss => "discuss",
        Duty::Check => "check",
        Duty::Confirm => "confirm",
    };
    let below = match &id.place.unit {
        Unit::Repairs { check, .. } => format!("repairs/{check}/"),
        Unit::Child { .. } | Unit::Epic { .. } | Unit::Resolution { .. } | Unit::Closing { .. } => {
            String::new()
        }
    };
    format!("{below}{duty}-{}-{}", id.place.round, id.part)
}

fn call_dir(id: &CallId) -> String {
    format!("{}/{}-{}", below(id), id.reviewer, id.attempt)
}

/// Each launch has its own, so that no stop makes an earlier one's reply its.
fn reply_file(of: &Launched) -> String {
    format!("{}/reply-{}.json", call_dir(&of.call), of.launch)
}

fn reply(dir: &Path, of: &Launched) -> Result<Option<Reply>, String> {
    load(dir, &reply_file(of), of)
}

/// Whether the reply of the launch `of` is here.
///
/// # Errors
/// It can't be read.
pub(super) fn replied(dir: &Path, of: &Launched) -> Result<bool, String> {
    Ok(reply(dir, of)?.is_some())
}

/// Whether what the call is about is on record here. One that was begun for
/// something else is refused: its reply would answer that.
///
/// # Errors
/// That refusal, or the record can't be read.
pub(super) fn is_bound<T>(work: &Work<'_, T>) -> Result<bool, String> {
    match begun_for(work.dir, work.call, work.bound)? {
        None => Ok(false),
        Some(true) => Ok(true),
        Some(false) => Err(format!("{} was begun for something else", work.call)),
    }
}

/// Whether `call` was begun in `dir` for `bound`, `None` when it wasn't begun.
///
/// # Errors
/// The record can't be read.
pub(super) fn begun_for(dir: &Path, call: &CallId, bound: &str) -> Result<Option<bool>, String> {
    Ok(text(&dir.join(asked(call)))?.map(|before| before == bound))
}

pub(super) fn asked(call: &CallId) -> String {
    format!("{}/{ASKED}", below(call))
}

/// Where the answer of `id` is, below the conversation's directory, that came
/// back from a comment, without the reply it was read from.
pub(super) fn restored_file(id: &CallId) -> String {
    format!("{}/restored.json", call_dir(id))
}

/// Write the files of a call anew, and give their directory.
fn stage(dir: &Path, id: &CallId, files: &[(String, String)]) -> Result<PathBuf, String> {
    let stage = dir.join(call_dir(id)).join(STAGE);
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", stage.display());
    match fs::remove_dir_all(&stage) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(failed(&error)),
        _ => {}
    }
    for (name, text) in files {
        let path = Path::new(name);
        if !path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(failed(&format!("`{name}` is no path below it")));
        }
        let path = stage.join(path);
        let parent = path.parent().unwrap_or(&stage);
        fs::create_dir_all(parent).map_err(|error| failed(&error))?;
        fs::write(&path, text).map_err(|error| failed(&error))?;
    }
    Ok(stage)
}

pub fn text(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub fn load<T: Record>(dir: &Path, name: &str, id: &T::Id) -> Result<Option<T>, String> {
    let text = text(&dir.join(name))?;
    read(name, text.as_deref(), id).map_err(|fault| fault.to_string())
}

/// The record at `path`, whichever it is.
pub fn written<T: Record>(path: &Path) -> Result<Option<T>, String> {
    let Some(text) = read_optional_text(path)? else {
        return Ok(None);
    };
    let name = path.display().to_string();
    // A key that is there twice could hide what the first one says.
    OrderedJson::parse_unique(&text)
        .map_err(|error| format!("{name}: {}", bounded(&error.to_string())))?;
    let record = take(&name, &text).map_err(|why| why.to_string())?;
    Ok(Some(record))
}

pub fn save<T: Record>(dir: &Path, name: &str, record: &T) -> Result<(), String> {
    keep(dir, name, write(record)?.as_bytes())
}

pub fn keep(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    write_durable(dir, name, bytes, None)
}
