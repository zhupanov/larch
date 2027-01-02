//! How a round's claims are settled on disk (#10751): who is asked what next, each
//! answer kept as it comes, and the settlement that they make.
//!
//! The claims and who settles them are on disk before the first call. The two voices
//! are asked at the same time, and no brief shows an answer before the other one of
//! its exchange is in. The same records always give the same next step, so a stopped
//! command goes on where it was, and no answer on record is asked for again.

use super::{
    covering::{Cover, Covered, cover},
    driving::{
        Brought, CONVERSATION, Ended, Ledger, Out, Work, answered, attempted, counting, is_renewed,
        keep, load, miss, missed, save,
    },
    keeping::{Keeper, restored},
};
use crate::{implement_epic_commands::programs::handed_on, run_and_debug_commands::review::held};
use larch_adapters::GixRepository;
use larch_core::{
    GitPath, ObjectId, RepositoryRead as _, Revision as GitRevision,
    review_engine::{
        call::{CallId, tally},
        claims::{Inventory, Sorting},
        conversation::{ALONE, ATTEMPTS, Launch, Launched, Missed, PASSED, RunsOn, Silence},
        panel::{Panel, Reviewer},
        posted::public,
        record::{RecordRef, write},
        settled::{Contest, Contested, Counts, Item, Settled as Outcome, Settlement},
        settling::{
            Ask, Done, Earlier, Given, Ground, Material, Next, Plan, Question, Table, files, plan,
        },
        subject::{ClaimId, Digest, ItemId, Party, Place, Revision},
        verdict::{CONTEST, EXCHANGES, Form, Verdicts, read_answer},
    },
};
use std::{
    collections::BTreeSet,
    fs,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

/// The undecided claims.
pub(super) const CLAIMS: &str = "claims.json";
/// The [`Plan`].
pub const PLAN: &str = "settling.json";
/// What the claims are settled by: [`Material::text`].
pub const MATERIAL: &str = "settling-material.txt";
/// The claims with what became of each.
pub const SORTED: &str = "sorted.json";
pub const SETTLEMENT: &str = "settlement.json";
/// What the owner contests of it.
pub const CONTESTED: &str = "contest.json";
/// The settlement after all that.
pub const SETTLED_ANEW: &str = "settlement-2.json";

/// Whether a file whose path ends in a name is there, by the most lines it has.
pub type Lines<'a> = dyn Fn(&str) -> Result<usize, String> + Sync + 'a;

/// What is to be settled, by whom and where.
pub struct Asked<'a> {
    /// The directory of the round's records.
    pub dir: &'a Path,
    pub keeper: &'a Keeper<'a>,
    /// The round's new claims, undecided.
    pub inventory: &'a Inventory,
    /// The defects that earlier rounds confirmed.
    pub earlier: &'a [Earlier],
    pub panel: &'a Panel,
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a (dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
    /// As in [`Work::holds`].
    pub holds: &'a (dyn Fn(&str) -> Result<bool, String> + Sync),
    /// As in [`Work::ledger`].
    pub ledger: Ledger<'a>,
    pub material: &'a Material<'a>,
    pub lines: &'a Lines<'a>,
    /// The launches to count as failed attempts, whose end nobody knows. Each is
    /// one that [`Settled::Uncertain`] named.
    pub lost: &'a [Launched],
    /// Asked before each batch of calls, at the moment it is due.
    pub begin: &'a Begin<'a>,
}

/// How the settling ended. Only the first is a result, and the others spend no
/// attempt: the same command again goes on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Settled {
    /// It is on disk.
    Done(Box<Held>),
    /// Neither voice answered for some claims, nor a stand-in: there is no review
    /// (contract 13).
    Nobody(Vec<Missed>),
    Stopped,
    /// This reviewer has no login.
    SignedOut(Party),
    NotLaunched(String),
    /// The caller lets no call begin, and why.
    Refused(String),
    /// These launches may have run and been paid for, and left no reply.
    Uncertain(Vec<Launched>),
}

/// A round that is settled.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Held {
    /// The claims, with what became of each.
    pub claims: Inventory,
    pub settlement: Settlement,
    /// The defects of earlier rounds that the voices were shown.
    pub earlier: Vec<Earlier>,
    /// What the voices read and not everyone in the projects that are told can.
    pub closed: Vec<String>,
}

impl Held {
    /// How it was settled, in one line for a log: who gave way, what stayed open, and
    /// who was called how often.
    #[must_use]
    pub fn line(&self) -> String {
        line(&self.claims, Some(&self.settlement))
    }
}

/// As [`Held::line`]. Claims without a settlement are none.
#[must_use]
pub fn line(claims: &Inventory, settlement: Option<&Settlement>) -> String {
    let mut calls = match &claims.sorting {
        Sorting::Ended { calls, .. } => calls.clone(),
        Sorting::Pending => Vec::new(),
    };
    calls.extend(settlement.iter().flat_map(|it| it.calls.iter().cloned()));
    let counts = settlement.map_or_else(Counts::default, |it| it.counts.clone());
    let mut text = format!("settled {}", counts.line());
    if !calls.is_empty() {
        text.push_str(", ");
        text.push_str(&tally(&calls));
    }
    text
}

/// Let the calls of a batch begin, all that start together: the caller prices what
/// has ended, and records them before the first launch. It gives why none may
/// start. A call is named by who is to answer and by its part, at its first
/// attempt. A stand-in that takes over is a batch of its own, and several may ask
/// at the same time.
pub type Begin<'a> = dyn Fn(&[CallId]) -> Result<Option<String>, String> + Sync + 'a;

/// Runs one call, by whom it is, in the directory of its files. Several run at
/// the same time.
pub type Launcher<'a> = dyn Fn(&CallId, &Launch, &Path) -> Result<Brought, String> + Sync + 'a;

/// Have the round's claims settled to the end, what the owner contested included.
/// Without a claim it calls nobody. One command at a time settles a round.
///
/// # Errors
/// Claims, a plan or a result on disk that are not of this round's claims and
/// material, and what [`cover`] refuses.
pub fn settle(asked: &Asked<'_>, launch: &Launcher<'_>) -> Result<Settled, String> {
    let (dir, place) = (asked.dir, &asked.inventory.place);
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let _held = held(dir)?;
    let plan = frozen(asked)?;
    let mut scope = asked.material.scope.to_owned();
    if is_read_anew(dir, place, asked.material)? {
        scope = [&scope, READ_ANEW].join("\n\n");
    }
    let material = &Material {
        scope: &scope,
        ..*asked.material
    };
    let asked = &Asked { material, ..*asked };
    let mut held = match load::<Settlement>(dir, SETTLEMENT, place)? {
        Some(_) => again(asked.keeper, dir, place)?,
        None => match talk(asked, &plan, None, launch)? {
            Ok((given, done)) => keep_settled(asked, &plan, (&given, *done))?,
            Err(stop) => return Ok(stop),
        },
    };
    let Some(contest) = load::<Contest>(dir, CONTESTED, place)? else {
        return Ok(Settled::Done(Box::new(held)));
    };
    for count in covered(&contest, &held.settlement)? + 1..=contest.exchanges.len() {
        let now = contest.until(count);
        let (given, done) = match talk(asked, &plan, Some((&held.settlement, &now)), launch)? {
            Ok(ended) => ended,
            Err(stop) => return Ok(stop),
        };
        let calls = made(asked, &plan, CONTEST..=now.last().0)?;
        held.settlement = anew(&held.settlement, &now, (&given, *done), calls)?;
        save(dir, SETTLED_ANEW, &held.settlement)?;
    }
    Ok(Settled::Done(Box::new(held)))
}

/// What the voices are told where [`is_read_anew`].
const READ_ANEW: &str = "The texts of the epic and the issues were read anew since this settling began, and say something else by now. An earlier verdict may rest on the old words. Where the difference matters to a claim, say so, and judge by what stands now.";

/// Whether the round `place` in `dir` is settled by other texts than its settling began
/// with: these were lost with their machine.
///
/// # Errors
/// A plan that can't be read.
pub fn is_read_anew(dir: &Path, place: &Place, material: &Material<'_>) -> Result<bool, String> {
    let plan = load::<Plan>(dir, PLAN, place)?;
    Ok(plan.is_some_and(|it| it.material != Digest::of(&material.text())))
}

/// How many exchanges of `contest` the `settlement` has.
fn covered(contest: &Contest, settlement: &Settlement) -> Result<usize, String> {
    let Some(of) = &settlement.contest else {
        return Ok(0);
    };
    for count in 1..=contest.exchanges.len() {
        let before = contest.until(count);
        if RecordRef::of(&before, &write(&before)?) == *of {
            return Ok(count);
        }
    }
    Err(format!("{} settles another contest", settlement.place))
}

/// A settlement and what was contested of it next.
type Before<'a> = Option<(&'a Settlement, &'a Contest)>;

/// The settled round `place` in `dir`, made again from its answers, so that nobody can
/// write another one. What the owner contested counts once it is settled too.
///
/// # Errors
/// It isn't settled, or its records aren't what the answers give.
pub fn again(keeper: &Keeper<'_>, dir: &Path, place: &Place) -> Result<Held, String> {
    let gone = |name: &str| format!("{}: it isn't there", dir.join(name).display());
    let claims = load::<Inventory>(dir, SORTED, place)?.ok_or_else(|| gone(SORTED))?;
    let plan = load::<Plan>(dir, PLAN, place)?.ok_or_else(|| gone(PLAN))?;
    let kept = load::<Settlement>(dir, SETTLEMENT, place)?.ok_or_else(|| gone(SETTLEMENT))?;
    let undecided = Inventory {
        sorting: Sorting::Pending,
        ..claims.clone()
    };
    if !claims.claims.is_empty() && plan.claims != RecordRef::of(&undecided, &write(&undecided)?) {
        return Err(format!(
            "{}: it is of other claims",
            dir.join(PLAN).display()
        ));
    }
    let altered = |name: &str| {
        let path = dir.join(name);
        format!("{} isn't what the reviewers' answers give", path.display())
    };
    // Who was silent, the settlement tells: later one may have got new attempts.
    let replayed = |of: &Settlement, contest: Before<'_>| -> Result<(Vec<Given>, Done), String> {
        let last = contest.map_or(EXCHANGES, |(_, contest)| contest.last().0);
        let mut given = given(keeper, &plan, last)?;
        given.retain(|it| of.verdicts.contains(&it.record));
        let silent = asks(&plan, last)
            .filter(|ask| !given.iter().any(|it| is_to(ask, &it.voice, &it.verdicts)))
            .collect();
        let table = Table {
            inventory: &claims,
            plan: &plan,
            given: &given,
            silent: &silent,
            contest,
        };
        match table.next()? {
            Next::Settled(done) => Ok((given, *done)),
            Next::Ask(_) | Next::Nobody(_) => Err(altered(SETTLEMENT)),
        }
    };
    let (given, mut done) = replayed(&kept, None)?;
    let groups = std::mem::take(&mut done.groups);
    let decided = matches!(&claims.sorting, Sorting::Ended { groups: of, .. } if *of == groups);
    if !decided {
        return Err(altered(SORTED));
    }
    if settlement(&claims, &given, done)? != kept {
        return Err(altered(SETTLEMENT));
    }
    let mut held = Held {
        claims: claims.clone(),
        settlement: kept,
        earlier: plan.earlier.clone(),
        closed: plan.closed.clone(),
    };
    if let Some(last) = load::<Settlement>(dir, SETTLED_ANEW, place)? {
        let contest = load::<Contest>(dir, CONTESTED, place)?.ok_or_else(|| gone(CONTESTED))?;
        for count in 1..=covered(&contest, &last)? {
            let now = contest.until(count);
            let (given, done) = replayed(&last, Some((&held.settlement, &now)))?;
            let calls = last.calls.clone();
            held.settlement = anew(&held.settlement, &now, (&given, done), calls)?;
        }
        if held.settlement != last {
            return Err(altered(SETTLED_ANEW));
        }
    }
    Ok(held)
}

/// Keep what the owner contests of the settled round, each item with a fact that the
/// discussion didn't have. The same again changes nothing.
///
/// # Errors
/// A fact that names nothing which is there, an item that isn't to be repaired or was
/// contested before, and a contest that isn't settled yet.
pub fn contest(
    (keeper, dir, place): (&Keeper<'_>, &Path, &Place),
    ground: &Ground<'_>,
    items: Vec<Contested>,
) -> Result<(), String> {
    let _held = held(dir)?;
    let now = again(keeper, dir, place)?;
    let before = load::<Contest>(dir, CONTESTED, place)?;
    if let Some(before) = &before {
        if before.exchanges.contains(&items) {
            return Ok(());
        }
        let twice = items.iter().map(|it| &it.item);
        let twice: Vec<&str> = twice
            .filter(|it| before.items().any(|one| one.item == **it))
            .map(ItemId::as_str)
            .collect();
        if !twice.is_empty() {
            let twice = twice.join(", ");
            return Err(format!(
                "{twice}: contested already, and its owner does it once"
            ));
        }
        if covered(before, &now.settlement)? < before.exchanges.len() {
            return Err("what was contested last isn't settled yet".to_owned());
        }
    }
    let settled = &now.settlement;
    let is_due = |id: &ItemId| {
        let of = |it: &&Item| it.id == *id && matches!(it.outcome, Outcome::Repair { .. });
        settled.items.iter().find(of)
    };
    let mut faults = Vec::new();
    for one in &items {
        match is_due(&one.item) {
            None => faults.push(format!("{} isn't to be repaired by this round", one.item)),
            Some(item) if !ground.shows(&one.fact)? => faults.push(format!(
                "{}: the fact names no file and line that is there, and quotes no requirement",
                item.id
            )),
            Some(item)
                if item
                    .said
                    .iter()
                    .any(|it| it.verdict.why.contains(&one.fact)) =>
            {
                faults.push(format!("{}: the discussion had this fact", item.id));
            }
            Some(_) => {}
        }
    }
    if !faults.is_empty() {
        return Err(faults.join("\n"));
    }
    let mut record = match before {
        Some(before) => before,
        None => Contest {
            place: place.clone(),
            settlement: RecordRef::of(settled, &write(settled)?),
            exchanges: Vec::new(),
        },
    };
    record.exchanges.push(items);
    let record = public(&record).map_err(|fault| fault.to_string())?;
    save(dir, CONTESTED, &record)
}

/// Every answer that can be due up to the exchange `last`, in the order in which they are.
fn asks(plan: &Plan, last: u32) -> impl Iterator<Item = Ask> + '_ {
    (0..=last).flat_map(move |exchange| {
        (1..).zip(&plan.parts).flat_map(move |(part, _)| {
            plan.voices.iter().map(move |voice| Ask {
                exchange,
                part,
                voice: voice.clone(),
            })
        })
    })
}

fn is_to(ask: &Ask, voice: &Party, verdicts: &Verdicts) -> bool {
    let call = &verdicts.call;
    *voice == ask.voice
        && verdicts.exchange() == ask.exchange
        && (ask.call(&call.place)).is_ok_and(|it| it.assignment == call.assignment)
}

/// The answers that are kept, up to the exchange `last`.
fn given(keeper: &Keeper<'_>, plan: &Plan, last: u32) -> Result<Vec<Given>, String> {
    let mut all = Vec::new();
    for ask in asks(plan, last) {
        if let Some(verdicts) = keeper.given::<Verdicts>(&ask.call(&plan.place)?)? {
            all.push(Given {
                record: RecordRef::of(&verdicts, &write(&verdicts)?),
                voice: ask.voice,
                verdicts,
            });
        }
    }
    Ok(all)
}

/// How a fact is looked up in `material` and in the trees that `lines` knows.
pub fn ground<'a>(material: &Material<'a>, lines: &'a Lines<'a>) -> Ground<'a> {
    Ground {
        lines,
        spec: material.spec_texts(),
        files: material.files,
    }
}

/// The calls of a voice and of its stand-ins for `ask`, and where they are kept.
fn calls(asked: &Asked<'_>, ask: &Ask) -> Result<(PathBuf, Vec<CallId>), String> {
    let own = ask.call(&asked.inventory.place)?;
    let dir = asked.keeper.conversation(&own.reviewer, &own.assignment);
    let mut all = vec![own.clone()];
    for other in asked.panel.substitutes(&own.reviewer) {
        all.push(CallId {
            reviewer: Party::new(other.role.id)?,
            stands_for: Some(own.reviewer.clone()),
            ..own.clone()
        });
    }
    Ok((dir, all))
}

/// Who of a voice and its stand-ins gave no answer to `ask` after all attempts, `None`
/// where one may still.
fn silent(asked: &Asked<'_>, ask: &Ask) -> Result<Option<Vec<Missed>>, String> {
    let (dir, calls) = calls(asked, ask)?;
    let mut all = Vec::new();
    for call in calls.iter().rev() {
        let Some(one) = missed(&dir, call)? else {
            // An older larch had fewer stand-ins, and its record lacks the one before the
            // last.
            if call.stands_for.is_some() && !all.is_empty() {
                continue;
            }
            return Ok(None);
        };
        if one.why != ALONE && is_renewed(&dir, call)? {
            return Ok(None);
        }
        all.insert(0, one);
    }
    Ok(Some(all))
}

/// The answers of a settled round, and what they come to.
type Talked = (Vec<Given>, Box<Done>);

/// Why neither voice of `plan` answered `ask`.
fn failures(asked: &Asked<'_>, plan: &Plan, ask: &Ask) -> Result<Vec<Missed>, String> {
    let mut all = Vec::new();
    for voice in &plan.voices {
        let own = Ask {
            voice: voice.clone(),
            ..ask.clone()
        };
        let (dir, calls) = calls(asked, &own)?;
        for call in &calls {
            all.extend(missed(&dir, call)?);
        }
    }
    Ok(all)
}

/// Have both voices asked until nothing is open, or say what holds that.
fn talk(
    asked: &Asked<'_>,
    plan: &Plan,
    contest: Before<'_>,
    launch: &Launcher<'_>,
) -> Result<Result<Talked, Settled>, String> {
    let last = contest.map_or(EXCHANGES, |(_, contest)| contest.last().0);
    // Those found silent here. A record can say that they have attempts again.
    let mut gone: BTreeSet<Ask> = BTreeSet::new();
    loop {
        let given = given(asked.keeper, plan, last)?;
        let mut quiet = gone.clone();
        for ask in asks(plan, last) {
            let is_in = given.iter().any(|it| is_to(&ask, &it.voice, &it.verdicts));
            if !is_in && silent(asked, &ask)?.is_some() {
                quiet.insert(ask);
            } else if is_in {
                quiet.remove(&ask);
            }
        }
        for ask in &quiet {
            let other = |it: &&Given| {
                it.voice != ask.voice
                    && is_to(
                        &Ask {
                            voice: it.voice.clone(),
                            ..ask.clone()
                        },
                        &it.voice,
                        &it.verdicts,
                    )
            };
            if given.iter().any(|it| other(&it)) {
                let (dir, calls) = calls(asked, ask)?;
                for call in &calls {
                    if missed(&dir, call)?
                        .is_some_and(|it| it.why != ALONE && !it.why.starts_with(PASSED))
                    {
                        miss(&dir, call, (Silence::Out, ALONE))?;
                    }
                }
            }
        }
        let table = Table {
            inventory: asked.inventory,
            plan,
            given: &given,
            silent: &quiet,
            contest,
        };
        let due = match table.next()? {
            Next::Settled(done) => return Ok(Ok((given, done))),
            Next::Nobody(ask) => return Ok(Err(Settled::Nobody(failures(asked, plan, &ask)?))),
            Next::Ask(due) => due,
        };
        let mut batch = Vec::new();
        for ask in &due {
            let (dir, calls) = calls(asked, ask)?;
            fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            if !answered(&dir, &calls[0])? {
                batch.push(calls[0].clone());
            }
        }
        if !batch.is_empty()
            && let Some(why) = (asked.begin)(&batch)?
        {
            return Ok(Err(Settled::Refused(why)));
        }
        let ends = at_once(&due, |ask| {
            one(
                asked,
                (plan, ask),
                &table.question(ask, asked.material)?,
                launch,
            )
        });
        let (mut uncertain, mut halted) = (Vec::new(), None);
        for (ask, end) in due.iter().zip(ends) {
            let stop = match end? {
                Covered::Answered { .. } => continue,
                Covered::NoReviewer(_) | Covered::Gap(_) => {
                    gone.insert(ask.clone());
                    continue;
                }
                Covered::Uncertain(open) => {
                    uncertain.push(*open);
                    continue;
                }
                Covered::SignedOut(party) => Settled::SignedOut(party),
                Covered::Stopped => Settled::Stopped,
                Covered::NotLaunched(why) => Settled::NotLaunched(why),
            };
            halted = halted.or(Some(stop));
        }
        if !uncertain.is_empty() {
            return Ok(Err(Settled::Uncertain(uncertain)));
        }
        if let Some(halted) = halted {
            return Ok(Err(halted));
        }
    }
}

/// Have one voice answer `question`, or its stand-in.
fn one(
    asked: &Asked<'_>,
    (plan, ask): (&Plan, &Ask),
    question: &Question,
    launch: &Launcher<'_>,
) -> Result<Covered<Verdicts>, String> {
    let (dir, calls) = calls(asked, ask)?;
    let bound = format!(
        "{}\n{}\n",
        Digest::of(&write(plan)?),
        Digest::of(&question.text)
    );
    let all: BTreeSet<ClaimId> = (asked.inventory.claims.iter())
        .map(|it| it.id.clone())
        .collect();
    let earlier: BTreeSet<ItemId> = plan.earlier.iter().map(|it| it.id.clone()).collect();
    let ground = ground(asked.material, asked.lines);
    let form = Form {
        asked: &question.items,
        all: &all,
        earlier: &earlier,
        shows: &|text| ground.shows(text),
    };
    let fits = |answer: &Verdicts| {
        let items = answer.items.iter().map(|it| &it.claim);
        let same = items.eq(question.items.iter().map(|(claim, _)| claim));
        if same && answer.claims == plan.claims && answer.shown == question.shown {
            Ok(())
        } else {
            Err(format!("{} answered another question", answer.call))
        }
    };
    let with = Cover {
        dir: &dir,
        panel: asked.panel,
        runs_on: asked.runs_on,
        takes_part: &[],
        attempts: [ATTEMPTS; 2],
    };
    cover(&calls[0], &with, &mut |call, runs_on| {
        if call.stands_for.is_some()
            && !answered(&dir, call)?
            && let Some(why) = (asked.begin)(std::slice::from_ref(call))?
        {
            return Ok(Ended::NotLaunched(why));
        }
        counting(asked.lost, |lost| {
            let work = Work {
                dir: &dir,
                call,
                runs_on,
                bound: &bound,
                files: &|chosen, refused| files(question, asked.material, chosen, refused),
                read: &|reply| {
                    let (items, same, back) = read_answer(&form, &reply.answer)?;
                    public(&Verdicts {
                        call: reply.of.call.clone(),
                        claims: plan.claims.clone(),
                        shown: question.shown.clone(),
                        items,
                        same,
                        back,
                    })
                },
                lost,
                holds: asked.holds,
                ledger: asked.ledger,
                most: ATTEMPTS,
                restored: &|of| {
                    let answer = restored::<Verdicts>(&dir, &of.call)?;
                    answer.as_ref().map_or(Ok(()), fits)?;
                    Ok(answer)
                },
            };
            asked
                .keeper
                .answer(&work, &fits, &mut |call, chosen, stage| {
                    launch(call, chosen, stage)
                })
        })
    })
}

/// The settlement of the `claims`, which were settled by the answers `given`.
fn settlement(claims: &Inventory, given: &[Given], done: Done) -> Result<Settlement, String> {
    let first = given.iter().filter(|it| it.verdicts.exchange() < CONTEST);
    Ok(Settlement {
        place: claims.place.clone(),
        claims: RecordRef::of(claims, &write(claims)?),
        verdicts: first.map(|it| it.record.clone()).collect(),
        contest: None,
        calls: Vec::new(),
        counts: done.counts,
        items: done.items,
    })
}

/// `before` with what `contest` reopened.
fn anew(
    before: &Settlement,
    contest: &Contest,
    (given, done): (&[Given], Done),
    calls: Vec<CallId>,
) -> Result<Settlement, String> {
    Ok(Settlement {
        calls,
        counts: done.counts,
        verdicts: given.iter().map(|it| it.record.clone()).collect(),
        contest: Some(RecordRef::of(contest, &write(contest)?)),
        items: done.items,
        ..before.clone()
    })
}

/// Every call that was made in the `exchanges`, the failed ones too.
fn made(
    asked: &Asked<'_>,
    plan: &Plan,
    exchanges: RangeInclusive<u32>,
) -> Result<Vec<CallId>, String> {
    let mut made = Vec::new();
    let all = asks(plan, *exchanges.end());
    for ask in all.filter(|it| exchanges.contains(&it.exchange)) {
        let (dir, all) = calls(asked, &ask)?;
        for call in &all {
            for one in attempted(&dir, call)? {
                if !made.contains(&one) {
                    made.push(one);
                }
            }
        }
    }
    Ok(made)
}

/// Keep what the voices came to: the claims, then the settlement, with which the round
/// is settled.
fn keep_settled(
    asked: &Asked<'_>,
    plan: &Plan,
    (given, mut done): (&[Given], Done),
) -> Result<Held, String> {
    let claims = Inventory {
        sorting: Sorting::Ended {
            calls: made(asked, plan, 0..=EXCHANGES)?,
            groups: std::mem::take(&mut done.groups),
        },
        ..asked.inventory.clone()
    };
    let settlement = settlement(&claims, given, done)?;
    save(asked.dir, SORTED, &claims)?;
    save(asked.dir, SETTLEMENT, &settlement)?;
    Ok(Held {
        claims,
        settlement,
        earlier: plan.earlier.clone(),
        closed: plan.closed.clone(),
    })
}

/// Keep the round's claims and how they are to be settled, or go on with what was kept.
fn frozen(asked: &Asked<'_>) -> Result<Plan, String> {
    let (dir, inventory) = (asked.dir, asked.inventory);
    let place = &inventory.place;
    if !inventory.claims.is_empty() && inventory.sorting != Sorting::Pending {
        return Err(format!("the claims of {place} were settled"));
    }
    let now = plan(
        (inventory, RecordRef::of(inventory, &write(inventory)?)),
        asked.material,
        asked.earlier.to_vec(),
    )?;
    let here = load::<Plan>(dir, PLAN, place)?;
    match load::<Inventory>(dir, CLAIMS, place)? {
        // Another machine has the plan, and the claims only as its answers give them.
        None if (here.as_ref()).is_some_and(|it| it.claims != now.claims) => {
            return Err(format!(
                "{} is gone, and the round's answers hold other claims than it did",
                dir.join(CLAIMS).display()
            ));
        }
        None => save(dir, CLAIMS, inventory)?,
        Some(before) if before == *inventory => {}
        Some(_) => {
            return Err(format!(
                "{} holds other claims than the round's answers do",
                dir.join(CLAIMS).display()
            ));
        }
    }
    // Where a repository moves, its present name goes into this and into the plan.
    let keep_material = || keep(dir, MATERIAL, asked.material.text().as_bytes());
    if here.as_ref() == Some(&now) {
        if !dir.join(MATERIAL).is_file() {
            keep_material()?;
        }
        return Ok(now);
    }
    for ask in asks(&now, 0) {
        let (conversation, _) = calls(asked, &ask)?;
        if conversation.join(CONVERSATION).exists() {
            // The machine that asked them kept beside the plan what they read. Without it
            // that is made again, and the epic or an issue can say something else by now.
            let is_lost = !dir.join(MATERIAL).is_file();
            if let Some(here) = here.filter(|_| is_lost) {
                let same = Plan {
                    material: here.material.clone(),
                    ..now.clone()
                };
                if same == here {
                    return Ok(here);
                }
            }
            return Err(format!(
                "{}: the settling was begun with other claims, another brief or material",
                dir.join(PLAN).display()
            ));
        }
    }
    // Nobody was asked by another one here, so this takes its place.
    keep_material()?;
    save(dir, PLAN, &now)?;
    Ok(now)
}

/// Make the calls for `all` at the same time. One that panics fails alone.
pub fn at_once<I: Sync, T: Send>(
    all: &[I],
    call: impl Fn(&I) -> Result<T, String> + Sync,
) -> Vec<Result<T, String>> {
    let call = &call;
    std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for one in all {
            threads.push(scope.spawn(handed_on(move || call(one))));
        }
        let ended = threads.into_iter().map(|thread| {
            let ended = thread.join();
            ended.unwrap_or_else(|_| Err("a reviewer's call panicked".to_owned()))
        });
        ended.collect()
    })
}

/// The files of the reviewed and base revisions, by which evidence is looked
/// up.
pub struct Trees {
    trees: Vec<Tree>,
}

struct Tree {
    repository: GixRepository,
    commit: ObjectId,
    paths: Vec<GitPath>,
}

/// More files than any repository that larch reviews has.
const MOST_FILES: usize = 1_000_000;

impl Trees {
    /// Those of each revision, in the clone that has it.
    ///
    /// # Errors
    /// A commit that can't be read.
    pub fn new(revisions: &[(&Path, &Revision)]) -> Result<Self, String> {
        let mut trees = Vec::new();
        for (clone, revision) in revisions {
            for commit in [&revision.head, &revision.base] {
                let failed = |error: &dyn std::fmt::Display| {
                    format!("cannot read the files of {commit}: {error}")
                };
                let repository = GixRepository::open(clone).map_err(|error| failed(&error))?;
                let commit = repository
                    .resolve_revision(&GitRevision::new(commit.as_str()))
                    .map_err(|error| failed(&error))?;
                let paths = repository
                    .files_at_commit(&commit, MOST_FILES)
                    .map_err(|error| failed(&error))?;
                trees.push(Tree {
                    repository,
                    commit,
                    paths,
                });
            }
        }
        Ok(Self { trees })
    }

    /// The most lines of a file whose path is `name` or ends in it, 0 where there
    /// is none. A reviewer may write the whole path on its machine too.
    ///
    /// # Errors
    /// A file that is there and can't be read.
    pub fn lines(&self, name: &str) -> Result<usize, String> {
        let below = |whole: &[u8], end: &[u8]| {
            whole
                .strip_suffix(end)
                .is_some_and(|it| it.is_empty() || it.ends_with(b"/"))
        };
        self.most(name, |own| {
            below(own, name.as_bytes()) || (name.starts_with('/') && below(name.as_bytes(), own))
        })
    }

    /// The same of the file whose whole path is `name`.
    ///
    /// # Errors
    /// As [`Self::lines`].
    pub fn exactly(&self, name: &str) -> Result<usize, String> {
        self.most(name, |own| own == name.as_bytes())
    }

    /// The most lines of a file whose path `is` one of them.
    fn most(&self, name: &str, is: impl Fn(&[u8]) -> bool) -> Result<usize, String> {
        let mut most = 0;
        for tree in &self.trees {
            for path in &tree.paths {
                if !is(path.as_bytes()) {
                    continue;
                }
                let text = tree
                    .repository
                    .blob_at_commit(&tree.commit, path)
                    .map_err(|error| format!("cannot read {name}: {error}"))?
                    .unwrap_or_default();
                most = most.max(text.split_inclusive(|byte| *byte == b'\n').count());
            }
        }
        Ok(most)
    }
}
