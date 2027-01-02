//! `review-first` under protocol 3 (#9552, #9738): a child's whole review, by the
//! reviewers that `panel.tsv` names.
//!
//! The command fixes the inputs, starts one job at a time and says how to wait for
//! it, or what the owner is asked. Called again it goes on from the records
//! ([`super::child_review`]). Nobody names a reviewer, a stand-in or a round.

use super::{
    Outcome, ReviewFirstArgs, Run, Verb,
    child_inputs::{Inputs, adopt, cloned, fix, lock_file, opened, removed},
    child_older::{filed, unfiled},
    child_requests::Request,
    child_review::{Books, Hands, Searches, Stand, Stood, repairs_before},
    dispatch::{
        Effects, IN_JOB, LOCK, START_WAIT, go_on_with, newest_job, start, starting, tell,
        under_way, wait_line,
    },
};
use crate::{
    implement_epic_commands::{
        account::EpicAccount,
        admission::Places,
        binding::{job_pace, with_forge},
        bindings,
        cleaning::clones_dir,
        clone::Git,
        epic_driver,
        evidence_gate::{demands_at, put_on_record},
        lasting,
        ledger::not_cancelled,
        named_step,
        outage::Waiting,
        read_file,
        readers::reads_review,
        repair_children::reviewed_in_private,
        review_cli::{
            call_environment,
            launching::{Launching, stoppable},
            sorting::UNCERTAIN_EXIT,
        },
        reviewers::setups_bound,
        steps::note_once,
    },
    review_engine_commands::{
        child_rounds::Child,
        confirming::keep_demands,
        covering::UNASKED,
        driving::{Admit, Out, missed},
        keeping::{Keeper, REVIEWS, Shown},
        outages::{GivenUp, begins, calls_in, given_up, question, told},
        searching::{Asked, Ends, bound, first_call, lines as ended, search},
        settling::Launcher,
    },
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    HeldFile, VendorProgram, account_vendor,
    implement_epic::{
        brief::child_scope,
        cost::prices::Billing,
        forge::RunForge,
        settings::{cli_limits, probe_limits},
        table::one_line,
    },
    review_engine::{
        call::{CallId, Duty},
        conversation::{ATTEMPTS, Launched, RunsOn},
        division::Scope,
        figures::figures,
        panel::{Level, Panel, Reviewer, Right, SetupProbe},
        rounds::{Opens, ROUNDS, Round as Records},
        searching::{A_CLONE, KNOWN, Material},
        subject::{Assignment, Party, Place, Revision, Unit},
    },
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// How the line begins that names a reviewer whose account isn't signed in.
pub(in crate::implement_epic_commands) const SIGNED_OUT: &str = "signed out ";

/// Exit status when not every reviewer answered or is accounted for.
const UNANSWERED_EXIT: u8 = 2;
/// Exit status of a refusal that called nobody.
const REFUSED_EXIT: u8 = 1;
/// The job's longest time. A wait for a place has no limit of its own, and a job
/// that this ends is made again.
const BUDGET_SECONDS: u32 = 24 * 3600;

/// How often the review's records are posted before the job ends without it, and the
/// time between.
const POSTS: u32 = 3;
const POST_SECONDS: u64 = 5;

/// What the step has in [`lasting::keep`] of a review that its PR doesn't show whole.
pub const WHOLE_REVIEW: &str = "review.json";
/// How the line begins that says why the review can't go on.
pub(in super::super) const BLOCKED: &str = "blocked ";

/// How a call begins, ends and is made: [`Ledger::admit`], [`Ledger::leave`]
/// and the launch.
pub(super) type Calls<'a> = (
    &'a Admit<'a>,
    &'a (dyn Fn(&CallId) + Sync),
    &'a Launcher<'a>,
);

/// One child's review.
pub(super) struct Round<'a> {
    pub run: &'a Run,
    pub step: &'a str,
    /// The step's directory.
    pub dir: PathBuf,
    /// The first round.
    pub place: Place,
    pub panel: Panel,
}

/// Where one look left the review.
pub struct Looked {
    pub outcome: Outcome,
    /// What the owner is asked now.
    pub request: Option<Request>,
    /// Why the review can't go on by itself, `None` while a job of it works.
    pub stand: Option<Stand>,
}

impl Looked {
    const fn works(outcome: Outcome) -> Self {
        Self {
            outcome,
            request: None,
            stand: None,
        }
    }

    const fn over(outcome: Outcome, stand: Stand) -> Self {
        Self {
            outcome,
            request: None,
            stand: Some(stand),
        }
    }
}

/// Go on with the step's review, in its job or before it.
///
/// # Errors
/// As [`look`].
pub fn child_panel(run: &Run, args: &ReviewFirstArgs, root: &str, effects: &Effects<'_>) -> Verb {
    if args.in_job {
        refuse_added(args)?;
        return Round::of(run, &args.step)?.conduct();
    }
    look(run, args, root, effects).map(|looked| looked.outcome)
}

/// Whether the review of `step` has fixed what it is about.
///
/// # Errors
/// A record that can't be read.
pub fn is_begun(run: &Run, step: &str) -> Result<bool, String> {
    let round = Round::of(run, step)?;
    Ok(Inputs::of(&round.dir, &round.place)?.is_some())
}

/// Whether the review of `step` goes on without the owner's clones: a run before may
/// have what this one lacks, and a review that came back from its PR needs them.
///
/// # Errors
/// As [`is_begun`].
pub fn is_whole(run: &Run, step: &str) -> Result<bool, String> {
    let round = Round::of(run, step)?;
    let inputs = Inputs::of(&round.dir, &round.place)?;
    Ok(inputs.is_some_and(|it| it.is_whole()))
}

/// What waits for the reviewers of `step`.
fn what(step: &str) -> String {
    format!("the review of step {step}")
}

/// Record, where the kept `handback` of `step` asks the operator about what its review gave
/// up, that it does: what goes on after that has the answer.
///
/// # Errors
/// A record that can't be read or written.
pub fn asked_operator(run: &Run, step: &str, handback: &str) -> Result<(), String> {
    let begins = format!("escalate: infra {}", begins(&what(step)));
    if !handback.lines().any(|line| line.starts_with(&begins)) {
        return Ok(());
    }
    let round = Round::of(run, step)?;
    let all = round.given_up()?;
    let asks = !all.is_empty() && handback.contains(&one_line(&round.question(&all)?));
    if asks { told(&all) } else { Ok(()) }
}

fn refuse_added(args: &ReviewFirstArgs) -> Result<(), String> {
    if !args.add.is_empty() || args.context_file.is_some() {
        return Err(
            "protocol 3's reviewers and their briefs are the same for every child: give no --add and no --context-file"
                .to_owned(),
        );
    }
    Ok(())
}

/// Go on with the step's review outside of its job: take the answer that `args`
/// has, start the next job, and say what the owner is asked.
///
/// # Errors
/// What `args` lacks or a round of protocol 3 doesn't have, and a record, a
/// forge or a clone that can't be read or written.
pub fn look(
    run: &Run,
    args: &ReviewFirstArgs,
    root: &str,
    effects: &Effects<'_>,
) -> Result<Looked, String> {
    refuse_added(args)?;
    let round = Round::of(run, &args.step)?;
    let _starting = starting(&round.dir, START_WAIT)?;
    let (known, mut lines) = round.taken(args, effects)?;
    let waits = round.waits(args, known.as_ref(), effects)?;
    if !waits.is_empty() {
        lines.extend(waits);
        return Ok(Looked::works(Outcome::ok(lines)));
    }
    let (inputs, told, counts) = round.inputs(args, effects)?;
    lines.extend(round.panel_lines());
    lines.extend(told);
    for change in &inputs.fixed.changes {
        let revision = &change.revision;
        lines.push(format!(
            "reads {} {} {}",
            revision.of, revision.base, revision.head
        ));
    }
    let lost = round.lost(&inputs, args)?;
    let mut said = Vec::new();
    let child = Child::load(&round.dir, &round.place)?;
    let begun = child.rounds().first().is_some_and(|it| it.claims.is_some());
    if begun && !counts {
        // What was reviewed isn't what is there, so nothing more is paid for.
        let outcome = Outcome::with_code(lines, REFUSED_EXIT);
        return Ok(Looked::over(outcome, Stand::Unopened));
    }
    if begun && child.rounds().len() == 1 {
        let searches = |hands: &Hands<'_>| round.first_searches(&inputs, hands);
        let (finders, ends) = round.on_record(searches, (&lost, counts))?;
        said = ended(&finders, &ends);
    }
    let mut stood =
        round.on_record(|hands| round.go(&inputs, hands, &mut said), (&lost, counts))?;
    stood.stand = round.or_refused(stood.stand)?;
    lines.extend(said);
    if let Some(request) = &stood.request {
        lines.extend(request.lines(args, &inputs));
    }
    lines.extend(round.unposted(&stood.stand, &inputs));
    let code = match &stood.stand {
        // The next look tells whether somebody has to be called.
        Stand::Due(_) | Stand::Stopped | Stand::SignedOut(_) | Stand::NoReviewer(_) => {
            let (outcome, started) = round.start(args, root, effects, lines)?;
            return Ok(Looked {
                outcome,
                request: stood.request,
                stand: (!started).then_some(stood.stand),
            });
        }
        Stand::Uncertain(open) => {
            lines.extend(open.iter().map(|it| {
                format!(
                    "uncertain {}: nobody knows whether {it} ran. Count it as a failed attempt with `--spent {}`",
                    it.call.reviewer, it.call.reviewer
                )
            }));
            UNCERTAIN_EXIT
        }
        Stand::Refused(why) | Stand::Unread(why) => {
            lines.push(format!("no review: {}", one_line(why)));
            UNANSWERED_EXIT
        }
        Stand::Unopened => {
            for change in inputs.fixed.changes.iter().filter(|it| it.pr.is_none()) {
                lines.push(format!(
                    "unopened {}: the answers count once its PR is open",
                    change.revision.of
                ));
            }
            if counts { 0 } else { REFUSED_EXIT }
        }
        Stand::Asks => 0,
        Stand::Blocked(why) => {
            lines.push(format!("{BLOCKED}{}", one_line(why)));
            REFUSED_EXIT
        }
        Stand::Agreed(number) => match round.ended(&inputs, *number) {
            Ok(ended) => {
                lines.extend(ended);
                0
            }
            Err(why) => {
                lines.push(format!("{BLOCKED}{}", one_line(&why)));
                let outcome = Outcome::with_code(lines, REFUSED_EXIT);
                return Ok(Looked::over(outcome, Stand::Blocked(why)));
            }
        },
    };
    Ok(Looked {
        outcome: Outcome::with_code(lines, code),
        request: stood.request,
        stand: Some(stood.stand),
    })
}

/// Have the review of `step` here for the gate, in a run that has nothing of it: a new one
/// after the loop's folder was lost. The inner error is as [`Round::brought_back`]'s.
///
/// # Errors
/// The forge, or a file of the step, can't be read or written.
pub(in super::super) async fn restored(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
) -> Result<Result<(), String>, String> {
    let round = Round::of(run, step)?;
    let is_here = || Inputs::of(&round.dir, &round.place).map(|it| it.is_some());
    if is_here()? {
        return Ok(Ok(()));
    }
    let _held = round.held()?;
    if is_here()? {
        return Ok(Ok(()));
    }
    Ok(round.brought_back(forge, &[]).await?.map(drop))
}

/// Bring the review of `step` back from `pr` into `dir`, which is made anew: what is in
/// the step's own directory may be a part of it that goes on no more. As
/// [`Round::brought_back`] otherwise.
///
/// # Errors
/// The forge, or a file, can't be read or written.
pub async fn brought_into(
    dir: &Path,
    forge: &dyn RunForge,
    (run, step): (&Run, &str),
    pr: &String,
) -> Result<Result<bool, String>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
    let mut round = Round::of(run, step)?;
    let _held = round.held()?;
    // Only the whole of it gets the name: a stop leaves nothing that is read.
    let new = dir.with_extension("new");
    for old in [&new, dir] {
        if old.exists() {
            fs::remove_dir_all(old).map_err(failed)?;
        }
    }
    fs::create_dir_all(&new).map_err(failed)?;
    new.clone_into(&mut round.dir);
    let there = round.from(forge, &[pr], &new.join(REVIEWS)).await?;
    if there == Ok(true) {
        fs::rename(&new, dir).map_err(failed)?;
    }
    Ok(there)
}

/// The log's line on why the third check came.
pub(super) fn third(why: &Opens) -> String {
    format!("third check, since {why}")
}

impl<'a> Round<'a> {
    pub(super) fn of(run: &'a Run, step: &'a str) -> Result<Self, String> {
        let panel = Panel::shipped()?;
        Ok(Self {
            run,
            step,
            dir: run.step_dir(step)?,
            place: Place {
                subject: run.epic(),
                unit: Unit::Child {
                    step: step.to_owned(),
                },
                round: 1,
            },
            panel,
        })
    }

    /// The searches of the first round: the reviewer that checks later makes one for each
    /// part of the change, and every other finder one of the whole. The last of a large
    /// change's comes after the others, and is the first one's again.
    pub(super) fn finders(&self, inputs: &Inputs) -> Result<Vec<(Party, Assignment)>, String> {
        let mut all = Vec::new();
        let missed = inputs.fixed.division.informed()?;
        for one in self.panel.finders(Level::Child) {
            let finder = Party::new(one.role.id)?;
            let assignments = if one.role.may(Right::Check) {
                inputs.fixed.division.assignments(Scope::Whole)?
            } else {
                vec![Assignment::whole()]
            };
            all.extend(assignments.into_iter().map(|it| (finder.clone(), it)));
        }
        if let Some(missed) = missed {
            all.push((self.frontier(Right::Check)?, missed));
        }
        Ok(all)
    }

    /// The review in words, for the operator.
    fn what(&self) -> String {
        what(self.step)
    }

    /// The operator's question about what was given up, `all`.
    fn question(&self, all: &[GivenUp]) -> Result<String, String> {
        let root = self.root();
        let calls = calls_in(&self.keeper(&root).conversations()?)?;
        Ok(question(&self.what(), (&root, calls), all))
    }

    fn has_stand_in(&self, who: &Party) -> bool {
        self.panel.substitutes(who).next().is_some()
    }

    /// Whether the work of `call` holds the review. It goes on without a proposer.
    fn holds(&self, call: &CallId) -> bool {
        call.stands_for.is_some() || self.has_stand_in(&call.reviewer)
    }

    /// `stand`, or the question for the operator where nobody reviews since every answer
    /// was refused and nobody has answered yet.
    fn or_refused(&self, stand: Stand) -> Result<Stand, String> {
        if !matches!(stand, Stand::NoReviewer(_)) {
            return Ok(stand);
        }
        let all = self.given_up()?;
        Ok(if all.iter().any(|it| !it.goes_on) {
            Stand::Refused(self.question(&all)?)
        } else {
            stand
        })
    }

    /// The work that was given up, since every answer to it was refused.
    ///
    /// # Errors
    /// The review's folder can't be read.
    fn given_up(&self) -> Result<Vec<GivenUp>, String> {
        let root = self.root();
        let all = self.keeper(&root).conversations()?;
        given_up(all, &epic_driver::name_of(self.run), &|call| {
            self.holds(call)
        })
    }

    /// The reviewers by id, each with what it runs on, then the stand-ins.
    fn panel_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for one in self.panel.finders(Level::Child) {
            let finder = one.role.id;
            lines.push(format!("panel {finder} {}", one.setup));
            let party = Party::new(finder).ok();
            for other in party.iter().flat_map(|it| self.panel.substitutes(it)) {
                lines.push(format!(
                    "stand-in {} for {finder} {}",
                    other.role.id, other.setup
                ));
            }
        }
        lines
    }

    /// Take over what an earlier run has of the review, unless it is here.
    fn adopted(&self, effects: &Effects<'_>) -> Result<(), String> {
        if let Some((from, to)) = adopt(self.run, self.step, &self.place, effects)? {
            removed(&to)?;
            let runtime = larch_adapters::runtime::LarchRuntime::current_thread();
            let runtime = runtime.map_err(|error| error.to_string())?;
            runtime.block_on(cloned(&from, &to, self.step))?;
        }
        Ok(())
    }

    /// Take the answer that `args` has, and give the inputs that the round has before
    /// this call fixes any.
    fn taken(
        &self,
        args: &ReviewFirstArgs,
        effects: &Effects<'_>,
    ) -> Result<(Option<Inputs>, Vec<String>), String> {
        let mut known = Inputs::of(&self.dir, &self.place)?;
        let (Some(id), Some(answer)) = (&args.request, &args.answer) else {
            return Ok((known, Vec::new()));
        };
        if known.as_ref().is_none_or(|it| !it.is_whole()) {
            // It may be the first call of a run, to what the one before it asked.
            known = Some(self.inputs(args, effects)?.0);
        }
        let inputs = known.as_ref().ok_or("the review has asked nothing yet")?;
        let mut told = self.accept(args, inputs, (id, answer))?;
        told.push(format!("accepted {id}"));
        Ok((known, told))
    }

    /// The round's inputs, fixed now if they weren't, a line for each PR that
    /// isn't as it was reviewed, and whether the answers count for all of them.
    fn inputs(
        &self,
        args: &ReviewFirstArgs,
        effects: &Effects<'_>,
    ) -> Result<(Inputs, Vec<String>, bool), String> {
        let _held = self.held()?;
        self.adopted(effects)?;
        with_forge(&self.run.epic(), async |forge, _| {
            let mut known = Inputs::of(&self.dir, &self.place)?;
            if known.is_none() && self.brought_back(forge, &args.prs).await?? {
                known = Inputs::of(&self.dir, &self.place)?;
            }
            let mut inputs = match known {
                Some(inputs) if inputs.is_whole() => inputs,
                Some(inputs) => {
                    let known = Some(&inputs.fixed);
                    fix(forge, self.run, args, &self.place, known).await?.0
                }
                None => {
                    let (fixed, told) = fix(forge, self.run, args, &self.place, None).await?;
                    return Ok((fixed, told, true));
                }
            };
            let now = opened(forge, self.run, args, &inputs.fixed.prs()).await?;
            let now: Vec<_> = now.into_iter().map(|(opened, _)| opened).collect();
            // Its owner may write there what the review changed.
            let mut told = inputs.fixed.described_anew(&now);
            for pr in &mut told {
                pr.insert_str(0, "changed ");
                pr.push_str(": its title or description isn't the one that was reviewed");
            }
            let Some((joined, kept)) = inputs.fixed.joined(&now) else {
                return Ok((inputs, told, true));
            };
            if joined != inputs.fixed {
                // Cut off here, the next call does all of it again.
                for (finder, assignment) in &self.finders(&inputs)? {
                    self.read_anew(finder, assignment, &joined.revisions())?;
                }
                inputs.replace(joined)?;
            }
            told.extend(kept.iter().map(|why| {
                format!("differs {why}. The answers don't count until the PR is as it was reviewed")
            }));
            Ok((inputs, told, kept.is_empty()))
        })
    }

    /// Put the review that round `number` ended on record, and have filed what it sends
    /// to be filed. Its lines, the agreement last. The same again repeats nothing.
    fn ended(&self, inputs: &Inputs, number: u8) -> Result<Vec<String>, String> {
        let table = self.run.table()?;
        let step = named_step(&table, self.step)?;
        self.posted(inputs)?;
        with_forge(&self.run.epic(), async |forge, _| {
            put_on_record(forge, self.run, step).await
        })?;
        // The next call files what this one can't, and nothing waits for it.
        let mut lines = filed(self.run, self.step, &[]).unwrap_or_else(|why| {
            let why = one_line(&why);
            // The session's agent has it made again.
            let kept = unfiled(&self.dir, &why);
            let kept = kept.map_or_else(
                |why| format!(", and nobody is told: {}", one_line(&why)),
                |()| String::new(),
            );
            vec![format!("note not every older defect is filed: {why}{kept}")]
        });
        self.counted()?;
        lines.push(format!("agreed round {number}"));
        Ok(lines)
    }

    /// Put in the step's log what its repairs came to. An agreement that is reached
    /// again after more of them adds a line.
    fn counted(&self) -> Result<(), String> {
        let child = Child::load(&self.dir, &self.place)?;
        self.log_settled(&child)?;
        let rounds = child.rounds();
        let pushes = rounds.iter().flat_map(|it| &it.repairs);
        let repairs: Vec<_> = pushes.map(|it| it.repairs.clone()).collect();
        let checks: Vec<_> = (rounds.iter())
            .filter_map(|it| it.checked.clone())
            .collect();
        let stand: Vec<_> = (rounds.iter())
            .filter_map(|it| it.verdicts().cloned())
            .collect();
        let judged: Vec<_> = rounds.iter().filter_map(Records::as_settled).collect();
        // A machine that made no third check itself lacks this line.
        if let Some(why) = child.history(|it| it.opened(ROUNDS)) {
            self.tell_log(&third(&why));
        }
        let line = figures(&repairs, (&checks, &stand), &judged)?.line();
        line.map_or(Ok(()), |line| note_once(self.run, self.step, &line))
    }

    /// Whether the review came back from the comments of one of the step's PRs, on a
    /// machine that has nothing of it. `prs` are more of them than the table has. The
    /// inner error is a review that is only on the machine that ran it.
    async fn brought_back(
        &self,
        forge: &dyn RunForge,
        prs: &[String],
    ) -> Result<Result<bool, String>, String> {
        let table = self.run.table()?;
        let own = (table.get(self.step)).map_or_else(Vec::new, |step| step.mr.clone());
        let more = prs.iter().filter(|pr| !own.contains(pr));
        let all: Vec<_> = own.iter().chain(more).collect();
        self.from(forge, &all, &self.root()).await
    }

    /// The same from `prs` alone, with the answers in `root`.
    async fn from(
        &self,
        forge: &dyn RunForge,
        prs: &[&String],
        root: &Path,
    ) -> Result<Result<bool, String>, String> {
        let keeper = self.keeper(root);
        let kept = lasting::kept(self.run, self.step)?;
        let whole = kept.iter().find(|it| it.ends_with(WHOLE_REVIEW));
        let whole = whole.map(|it| read_file(it)).transpose()?;
        for pr in prs {
            match (keeper.bring_back(forge, pr, &self.dir, whole.as_deref())).await? {
                Ok(false) => {}
                there => return Ok(there),
            }
        }
        Ok(Ok(false))
    }

    /// Post what is here before `stand` waits for somebody, else say why not. A job does
    /// so itself when it begins, and an agreement before it is given.
    fn unposted(&self, stand: &Stand, inputs: &Inputs) -> Option<String> {
        let by_others = matches!(
            stand,
            Stand::Due(_)
                | Stand::Stopped
                | Stand::SignedOut(_)
                | Stand::NoReviewer(_)
                | Stand::Agreed(_)
        );
        let why = (!by_others).then(|| self.posted(inputs).err()).flatten()?;
        Some(format!("note {}", one_line(&why)))
    }

    /// Have on the review's first PR what of it isn't there yet, once each change has
    /// one.
    ///
    /// # Errors
    /// It isn't confirmed to be there: nobody is called then, and nothing is agreed.
    pub(super) fn posted(&self, inputs: &Inputs) -> Result<(), String> {
        let prs = inputs.fixed.prs();
        let Some(pr) = prs
            .first()
            .filter(|_| prs.len() == inputs.fixed.changes.len())
        else {
            return Ok(());
        };
        let root = self.root();
        let keeper = self.keeper(&root);
        let table = self.run.table()?;
        let step = named_step(&table, self.step)?;
        with_forge(&self.run.epic(), async |forge, pace| {
            let post = async || {
                let private = reviewed_in_private(forge, self.run, (&table, step)).await?;
                let shown = if private || !reads_review(forge, self.run, (step, &prs), pr).await? {
                    Shown::NamesAlone
                } else {
                    Shown::ToReaders
                };
                let keep =
                    |text: &str| lasting::keep(self.run, self.step, (WHOLE_REVIEW, text)).map(drop);
                (keeper.post_all(forge, pr, &self.dir, shown, &keep)).await
            };
            let mut left = POSTS;
            loop {
                left -= 1;
                not_cancelled(self.run)?;
                match post().await {
                    Err(_) if left > 0 => pace.sleep(POST_SECONDS).await,
                    ended => {
                        return ended.map_err(|why| {
                            format!("the review's records aren't on its PR yet: {why}")
                        });
                    }
                }
            }
        })
    }

    /// A line for each job to wait for, then the calls that keep a place of this run
    /// though nobody knows whether they run: those may be what the job waits for.
    fn waits(
        &self,
        args: &ReviewFirstArgs,
        known: Option<&Inputs>,
        effects: &Effects<'_>,
    ) -> Result<Vec<String>, String> {
        let mut waits = under_way(self.run, self.step, &self.dir, effects)?;
        if waits.is_empty() {
            return Ok(waits);
        }
        let has = |known: &Inputs| {
            let prs = known.fixed.prs();
            known.is_whole() && args.prs.iter().all(|pr| prs.contains(pr))
        };
        if !known.is_some_and(has) {
            go_on_with(args, &mut waits)?;
        }
        for cli in [VendorProgram::Codex, VendorProgram::Claude] {
            let Some(places) = Places::of(&self.place.subject, cli)? else {
                continue;
            };
            waits.extend((places.uncertain()?).iter().map(|call| {
                format!("kept: nobody knows whether {call} runs, and it keeps its place. The review-first of its step frees it with --spent")
            }));
        }
        Ok(waits)
    }

    /// One command at a time fixes the inputs or runs the panel.
    fn held(&self) -> Result<HeldFile, String> {
        let failed = |error| format!("{}: {error}", self.dir.join(LOCK).display());
        HeldFile::lock(lock_file(&self.dir, LOCK)?).map_err(failed)
    }

    /// Have the answers of `finder` read again from its replies as answers about
    /// `revisions`, which are the same commits under other names.
    fn read_anew(
        &self,
        finder: &Party,
        assignment: &Assignment,
        revisions: &[Revision],
    ) -> Result<(), String> {
        let call = first_call(&self.place, finder, assignment, 1);
        let mut by = vec![call.clone()];
        for other in self.panel.substitutes(finder) {
            by.push(CallId {
                reviewer: Party::new(other.role.id)?,
                stands_for: Some(finder.clone()),
                ..call.clone()
            });
        }
        let root = self.root();
        self.keeper(&root).read_anew(&by, &bound(revisions)?)
    }

    /// What the review covers, and where `files` says that it is written.
    pub(super) fn scope(&self, files: &str) -> Result<String, String> {
        let table = self.run.table()?;
        let row = table.get(self.step);
        let row = row.ok_or_else(|| format!("no step `{}`", self.step))?;
        let issue =
            (row.issue.as_ref()).ok_or_else(|| format!("step {} has no issue", self.step))?;
        let scope = child_scope(self.step, &self.run.epic(), issue);
        Ok(format!("{}\n\n{files}", scope.trim()))
    }

    pub(super) fn root(&self) -> PathBuf {
        self.run.dir.join(REVIEWS)
    }

    pub(super) const fn keeper<'b>(&'b self, root: &'b Path) -> Keeper<'b> {
        Keeper {
            root,
            subject: self.place.subject.as_str(),
            unit: &self.place.unit,
        }
    }

    /// The launches that `--spent` counts as failed attempts. Their places are
    /// free from now on, unless a process of theirs still runs.
    fn lost(&self, inputs: &Inputs, args: &ReviewFirstArgs) -> Result<Vec<Launched>, String> {
        if args.spent.is_empty() {
            return Ok(Vec::new());
        }
        let stood = self.on_record(|hands| self.go(inputs, hands, &mut Vec::new()), (&[], true))?;
        let open = match stood.stand {
            Stand::Uncertain(open) => open,
            _ => Vec::new(),
        };
        let mut lost = Vec::new();
        for name in &args.spent {
            let mut own = (open.iter().filter(|it| it.call.reviewer.as_str() == name)).peekable();
            if own.peek().is_none() {
                return Err(format!("no call of {name} is uncertain"));
            }
            for one in own {
                let cli = self.panel.reviewer(&one.call.reviewer)?.setup.cli;
                if let Some(places) = Places::of(&self.place.subject, cli)? {
                    places.forget(&one.call.to_string())?;
                }
                lost.push(one.clone());
            }
        }
        Ok(lost)
    }

    /// Have `ask` go by the records alone, with the launches of `lost` counted. A
    /// call that it needs is `NotLaunched`.
    fn on_record<T>(
        &self,
        ask: impl FnOnce(&Hands<'_>) -> Result<T, String>,
        (lost, counts): (&[Launched], bool),
    ) -> Result<T, String> {
        let nobody = "it is to be called".to_owned();
        let root = self.root();
        let keeper = self.keeper(&root);
        // Without a stand-in the round goes on without a reviewer that was out.
        let given_up = |one: &Reviewer| {
            let finder = Party::new(one.role.id).ok().filter(|_| one.role.finds())?;
            if self.has_stand_in(&finder) {
                return None;
            }
            // Only the one with a stand-in has parts.
            let whole = Assignment::whole();
            let dir = keeper.conversation(&finder, &whole);
            missed(&dir, &first_call(&self.place, &finder, &whole, 1)).transpose()
        };
        let anyone = |one: &Reviewer| {
            if one.role.has_next() {
                return Err(Out::Unavailable(UNASKED.to_owned()));
            }
            given_up(one).map_or_else(
                || Ok(runs_on(one, Billing::Subscription)),
                |found| {
                    let why = found.map_or_else(|why| why, |it| it.why);
                    Err(Out::Unavailable(why))
                },
            )
        };
        ask(&Hands {
            runs_on: &anyone,
            calls: (&|_, _| Err(nobody.clone()), &|_| (), &|_, _, _| {
                Err(nobody.clone())
            }),
            lost,
            counts,
            works: false,
        })
    }

    /// Have the searches `of` the round `place` made, by the `scope` and the texts and
    /// rules beside their briefs.
    pub(super) fn search(
        &self,
        (place, of): (&Place, &Searches),
        (scope, [files, rules]): (&str, &[Vec<(String, String)>; 2]),
        hands: &Hands<'_>,
    ) -> Result<Ends, String> {
        let revisions = &of.revisions;
        let is_informed = files.iter().any(|(name, _)| name == KNOWN);
        let demands = (hands.works).then(|| demands_at(self.run, self.step, revisions));
        // Of several searches none is the one that confirms: it is asked for that alone.
        let demands = demands
            .flatten()
            .filter(|_| place.round == 1 && of.division.parts.is_empty() && !is_informed);
        if let Some(demands) = &demands {
            keep_demands(&self.dir, place, demands)?;
        }
        let books = Books::of(self)?;
        let root = self.root();
        let (_, _, launch) = hands.calls;
        Ok(search(
            &Asked {
                attempts: [ATTEMPTS; 2],
                begin: None,
                demands: demands.as_ref(),
                keeper: &self.keeper(&root),
                place,
                finders: &of.finders,
                part: 1,
                division: Some(&of.division),
                material: &Material {
                    scope,
                    files,
                    rules,
                    rule_lists: "",
                    revisions,
                    holds: A_CLONE,
                    owes: &[],
                },
                panel: &self.panel,
                runs_on: hands.runs_on,
                takes_part: &[],
                holds: &|id| books.account.holds(id),
                ledger: books.ledger(hands.calls),
                lost: hands.lost,
            },
            launch,
        ))
    }

    /// Start the round's job, or tell first how the last one ended. Whether one
    /// started.
    fn start(
        &self,
        args: &ReviewFirstArgs,
        root: &str,
        effects: &Effects<'_>,
        mut lines: Vec<String>,
    ) -> Result<(Outcome, bool), String> {
        let round = u32::from(self.place.round);
        let (newest, next) = newest_job(&self.dir, round)?;
        if args.spent.is_empty()
            && let Some(number) = newest
            && let Some(told) = tell(&self.dir, &format!("first-{round}-{number}"))?
            // One that did its part ends well, and another does the next.
            && told.lines.first().is_none_or(|line| !line.ends_with(" 0"))
        {
            lines.extend(told.lines);
            lines.push("again: run the same review-first once what the lines above say is put right: it calls only who still owes an answer".to_owned());
            return Ok((Outcome::with_code(lines, told.code), false));
        }
        let job = format!("first-{round}-{next}");
        let run = self.run.dir.display().to_string();
        let words = [
            &format!("{root}/scripts/larch.sh"),
            "implement-epic",
            "review-first",
            "--run",
            &run,
            "--step",
            self.step,
            IN_JOB,
        ];
        let words = words.map(str::to_owned);
        lines.push(start(&self.dir, effects, (&job, &words, BUDGET_SECONDS))?);
        lines.push(wait_line(self.run, self.step, &job));
        Ok((Outcome::ok(lines), true))
    }

    /// Call who still owes an answer, and end with one line a reviewer.
    fn conduct(&self) -> Verb {
        let _held = self.held()?;
        let inputs = Inputs::of(&self.dir, &self.place)?
            .ok_or("the round has no inputs: run review-first outside of its job")?;
        let account = EpicAccount::of(self.run)?;
        let mut setups = Vec::new();
        for one in self.panel.reviewers() {
            if one.role.level == Level::Child && !setups.contains(&one.setup) {
                setups.push(one.setup.clone());
            }
        }
        let probing = probe_limits(bindings::env)?;
        let limits = cli_limits(bindings::env)?;
        let given = call_environment();
        let one_by_one = Mutex::new(());
        let clone = |call: &CallId| {
            let _held = one_by_one.lock().unwrap_or_else(PoisonError::into_inner);
            self.clone(call, &inputs)
        };
        let mut said = Vec::new();
        let root = self.root();
        let keeper = self.keeper(&root);
        let waiting = Waiting {
            run: self.run,
            key: self.step,
            what: &self.what(),
            pace: &job_pace(),
            conversations: &|| keeper.conversations(),
            holds: &|call| self.holds(call),
            stirs: &|| Ok(false),
        };
        let is_out = |stood: &Stood| matches!(stood.stand, Stand::NoReviewer(_));
        let (stood, waits) = waiting.through(is_out, || {
            said.clear();
            let (probes, admission) = setups_bound(Some(&account), &setups, &probing)?;
            stoppable(|stop| {
                let with = (&limits, &given);
                let cancelled = || not_cancelled(self.run).err();
                let mut launching = Launching::new((self.run, self.step), &clone, with, stop);
                launching.over = Some(&cancelled);
                self.go(
                    &inputs,
                    &Hands {
                        runs_on: &|one| called_as(one, &probes, &admission.signed_out),
                        calls: (
                            &|call, launch| launching.admit(call, launch),
                            &|call| launching.leave(call),
                            &|call, launch, stage| launching.launch(call, launch, stage),
                        ),
                        lost: &[],
                        counts: true,
                        works: true,
                    },
                    &mut said,
                )
            })?
        })?;
        // The owner may take long, and nothing is to be paid for again.
        self.posted(&inputs)?;
        let code = match stood.stand {
            Stand::Unopened | Stand::Asks | Stand::Blocked(_) | Stand::Agreed(_) => 0,
            Stand::Uncertain(_) => UNCERTAIN_EXIT,
            // It waited, and its session or its time is over. The next job goes on.
            Stand::NoReviewer(why) if waits => {
                said.push(format!("waits {}", one_line(&why)));
                0
            }
            // It did its part. The next look asks the operator.
            Stand::NoReviewer(why) if !self.given_up()?.is_empty() => {
                said.push(format!("refused {}", one_line(&why)));
                0
            }
            Stand::Due(why) | Stand::NoReviewer(why) | Stand::Refused(why) | Stand::Unread(why) => {
                said.push(format!("uncalled {}", one_line(&why)));
                UNANSWERED_EXIT
            }
            Stand::Stopped => UNANSWERED_EXIT,
            Stand::SignedOut(who) => {
                said.push(format!("{SIGNED_OUT}{who}"));
                UNANSWERED_EXIT
            }
        };
        Ok(Outcome::with_code(said, code))
    }

    /// The clone that the reviewer of `call` reads, at the head that its round is
    /// about, made of the review's own copy. The step's cleaning removes it: until
    /// then its session may go on in it.
    fn clone(&self, call: &CallId, inputs: &Inputs) -> Result<PathBuf, String> {
        let child = Child::load(&self.dir, &self.place)?;
        let read = if call.duty == Duty::Confirm {
            child.history(|it| it.revisions().map(<[Revision]>::to_vec))
        } else if call.place.round > 1 {
            Some(repairs_before(&child, call.place.round)?.revisions.clone())
        } else {
            None
        };
        let read = read.unwrap_or_else(|| inputs.fixed.revisions());
        let head = &read.last().ok_or("nothing is to be reviewed")?.head;
        let clones = clones_dir(&self.dir)?;
        // The searches of the parts run at the same time, and no clone is for two calls.
        let name = if call.assignment == Assignment::whole() {
            format!("review-{}", call.reviewer)
        } else {
            format!("review-{}-{}", call.reviewer, call.assignment)
        };
        let path = clones.join(&name);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(async {
            let git = Git::new(&path);
            if !path.is_dir() {
                cloned(&inputs.commits, &path, &name).await?;
            } else if call.place.round > 1 || call.duty == Duty::Confirm {
                git.bring_all().await?;
            }
            git.detach(head.as_str()).await
        })?;
        Ok(path)
    }
}

fn runs_on(one: &Reviewer, billing: Billing) -> RunsOn {
    RunsOn {
        setup: one.setup.clone(),
        // `--replace-account` ends what the account before held, by its record.
        account: "epic".to_owned(),
        billing,
    }
}

/// What `one` runs on, or why it can't be called, by the job's probes and the
/// vendors in `signed_out`.
pub(in crate::implement_epic_commands) fn called_as(
    one: &Reviewer,
    probes: &[SetupProbe],
    signed_out: &BTreeSet<&'static str>,
) -> Result<RunsOn, Out> {
    if signed_out.contains(account_vendor(one.setup.cli).key()) {
        return Err(Out::SignedOut);
    }
    let probe = probes.iter().find(|probe| probe.setup == one.setup);
    let probe = probe.ok_or_else(|| Out::Unavailable("not probed".to_owned()))?;
    match &probe.unavailable {
        None => Ok(runs_on(one, probe.billing)),
        Some(why) if why.starts_with("not logged in") => Err(Out::SignedOut),
        Some(why) => Err(Out::Unavailable(why.clone())),
    }
}

#[cfg(test)]
mod called_as_tests {
    use super::*;

    /// A login that nobody is signed in to stops the review, by whatever words
    /// it was refused. Another refusal is an outage.
    #[test]
    fn a_missing_login_is_no_outage() {
        let panel = Panel::shipped().expect("the panel");
        let one = (panel.finders(Level::Child).next()).expect("a finder");
        let key = account_vendor(one.setup.cli).key();
        let found = |why: &str, signed_out: &[&'static str]| {
            let probe = SetupProbe {
                setup: one.setup.clone(),
                unavailable: Some(why.to_owned()),
                billing: Billing::Subscription,
            };
            let signed_out = signed_out.iter().copied().collect();
            called_as(one, &[probe], &signed_out).expect_err("refused")
        };
        let refusal = format!("account {key} signed-out: sign in");
        assert_eq!(found(&refusal, &[key]), Out::SignedOut);
        assert_eq!(found("not logged in (codex): none", &[]), Out::SignedOut);
        assert!(matches!(
            found("not installed", &["other"]),
            Out::Unavailable(_)
        ));
    }
}
