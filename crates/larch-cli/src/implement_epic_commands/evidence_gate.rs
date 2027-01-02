//! The `reviewed` gate of protocol 3 (#9557): what lands is what a reviewer
//! read, and each change since is accounted for.
//!
//! [`Agreed`] says from the review's records alone whether it ended. The rest is
//! verified here: each push since the last reading against the commits, what it
//! repairs against larch's own record of the failure, where each PR stands on its
//! target, and what the review left against its file on the PR. The owner's word
//! opens nothing.

use super::{
    Run, all_file_names,
    cleaning::clones_of,
    landed::in_git,
    landing::CI_UNSTARTED,
    lasting,
    lift_carry::{Bare, target_of},
    one_owner, programs, read_file,
    readers::reads_review,
    recovering::earlier_dirs,
    red_round, relocating, remainders,
    repair_children::is_kept_private,
    review_cli::ReviewClone,
    review_first::{
        child_inputs::{description, goes_elsewhere, unsaid},
        child_panel,
    },
    same::LocalGit,
    write_atomic,
};
use crate::review_engine_commands::{
    checks::recorded,
    child_rounds::{Child, touched},
    confirming::{self, Stands},
    driving::save,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    RepositoryRead as _, Revision as GitRevision, balanced_fence_line_indices,
    checked_run::{CheckState, Subject, Verdict as CheckVerdict},
    implement_epic::{
        ci::{Check, CheckState as CiState, Conclusion},
        forge::{ChangeRequest, ChangeState, Failure, FailureKind, Gate, RunForge},
        identity::{ObjectSource, StackResult, Target, same_change, stack_change},
        inputs::{self, Inputs, PrInput},
        landing::Outcome as Landed,
        last_line, read_optional,
        red_round::{End, is_label},
        relocation::rename_values,
        remainder_record::{self, Named},
        requests::{Cause as Owed, Due},
        reviewed::Verdict,
        same::{self, SameGit as _},
        table::{Step, epic_digest, one_line, project_of},
        timeline::is_full_sha,
    },
    review_engine::{
        confirmed::{Demands, LeftToCi},
        gate::{Agreed, Permitted},
        landing::Landing,
        left::{Cause, Left, Touched},
        record::Record as _,
        remainder::remainder,
        repairs::{Failed, OwnRun, Push},
        subject::{Commit, Digest, Place, Revision, Unit},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

/// The evidence for the landing, in the step directory.
const EVIDENCE: &str = "review-landing.json";
/// What [`lasting::keep`] has of a step whose demanded checks were met.
const MET: &str = "demands-met.json";
/// What it has of one whose last repair no reviewer read: what larch saw fail.
const SEEN: &str = "seen-failed.json";
/// How the file of a red that a landing met begins; its round follows.
const LANDING_RED: &str = "landing-red-";
/// How the files of CI that a landing waited for in vain begin; what tells it apart follows.
pub(super) const CI_NEVER_CAME: &str = "ci-unstarted-";
/// How the file of a conflict that larch met begins; its round follows.
const CONFLICT: &str = "conflict-";
/// The directory of a step's checks, in the step directory.
const CHECKS: &str = "checks";

/// What the gate asks of a PR's commits.
pub(super) trait Commits {
    /// What the PR changed itself between two revisions, and whether it is the
    /// same change on a newer commit of the target.
    fn touched(&self, before: &Revision, now: &Revision) -> Result<Option<Touched>, String>;
    /// Whether `commit` is there to be read.
    fn holds(&self, commit: &str) -> bool;
    /// `head` of the PR `pr`, from where it left the target.
    fn revision(&self, pr: &str, head: &str) -> Result<Revision, String>;
    /// Whether `base` is a commit that `head` stands on, and the target's or
    /// one of `others`, the other PRs' heads.
    fn stands_on(&self, base: &str, head: &str, others: &[&str]) -> Result<bool, String>;
    /// The commits from `before` on to `now` that change something themselves, the oldest
    /// first: none of the target's, and no merge that is what git makes of its parents.
    fn made(&self, before: &str, now: &Revision) -> Result<Vec<String>, String>;
    /// Whether `head` makes the change of `before`.
    fn same(&self, before: &str, head: &str) -> Result<bool, String>;
    /// The commit the target is at, when `head` conflicts with it, or with
    /// the target's commit `with`.
    fn conflict(&self, head: &str, with: Option<&str>) -> Result<Option<String>, String>;
}

/// Everything that judging one step takes.
struct Judge<'a> {
    agreed: &'a Agreed,
    seen: &'a [Failed],
    open: OpenCommits,
}

/// A PR whose head isn't where the review left it.
struct Moved {
    pr: String,
    head: String,
    /// It makes the change that the review left.
    same: bool,
}

/// The PRs of a step as they are now, in its order, and the head of each that is
/// judged.
struct Now<'a> {
    prs: &'a [String],
    heads: Vec<String>,
    changes: BTreeMap<String, ChangeRequest>,
}

impl<'a> Now<'a> {
    async fn read(
        forge: &dyn RunForge,
        prs: &'a [String],
        heads: &[String],
    ) -> Result<Self, String> {
        let (mut now, mut changes) = (Vec::new(), BTreeMap::new());
        for (pr, head) in prs.iter().zip(heads) {
            let change = forge.read_change(pr).await;
            let mut change = change.map_err(|failure| failure.to_string())?;
            // One that merged is judged at the head it merged at.
            if head != "-" {
                change.head = head.to_ascii_lowercase();
            }
            now.push(change.head.clone());
            changes.insert(pr.clone(), change);
        }
        Ok(Self {
            prs,
            heads: now,
            changes,
        })
    }
}

/// What the forge answered about commits that the review's records name. The
/// inner error is one that it doesn't have: that is no failure to try again.
fn there<T>(found: Result<T, Failure>) -> Result<Result<T, String>, String> {
    match found {
        Ok(found) => Ok(Ok(found)),
        Err(failure)
            if matches!(
                failure.kind,
                FailureKind::NotFound | FailureKind::RelatedNotFound
            ) =>
        {
            Ok(Err(format!(
                "a commit that the review's records name can't be read: {failure}"
            )))
        }
        Err(failure) => Err(failure.to_string()),
    }
}

/// Judge `step` landing `heads` on `prs`, by the evidence of its review alone.
/// With `keep`, the evidence for a landing is kept in the step directory.
///
/// # Errors
/// A forge read that fails, and a commit that can't be read. A record that can't
/// be read blocks.
pub(super) async fn judge(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    (prs, heads): (&[String], &[String]),
    keep: bool,
) -> Result<Verdict, String> {
    let dir = run.step_dir(&step.name)?;
    let now = Now::read(forge, prs, heads).await?;
    let blocked = |why: String| {
        Ok(Verdict::Blocked {
            head: now.heads.join(","),
            why,
        })
    };
    let agreed = match agreed(run, step)? {
        Ok(agreed) => agreed,
        Err(why) => return blocked(why),
    };
    let left = &agreed.left.revisions;
    if prs.is_empty() || left.len() != prs.len() || !prs.iter().all(|pr| agreed.at(pr).is_some()) {
        let read: Vec<&str> = left.iter().map(|it| it.of.as_str()).collect();
        return blocked(format!(
            "the review is of [{}], not of [{}]",
            read.join(","),
            prs.join(",")
        ));
    }
    // A change that nothing accounts for comes first: what the review left is put
    // on record only where it left the PR.
    let (landing, repaired) = match accounted(forge, (run, step), &agreed, &now).await? {
        Ok(found) => found,
        Err(why) => return blocked(why),
    };
    if let Some(why) = unpublished(forge, run, step, prs, &agreed).await? {
        return blocked(why);
    }
    if let Err(why) = demanded(run, step, &agreed, &repaired) {
        // The outcome of a landing is one line, and the reviewer's reason may be more.
        return blocked(one_line(&why));
    }
    if keep {
        landing.check()?;
        save(&dir, EVIDENCE, &landing)?;
    }
    Ok(Verdict::Reviewed(format!(
        "round {} read it last, and each change since is accounted for",
        agreed.place().round
    )))
}

/// Whether every check that the repository demands passed where the review left the
/// PRs, or was left to CI ([`left_lost`]), and the reviewer confirmed the lists and the
/// owner's word. A head that is proven to make the same change is asked nothing again:
/// its CI runs anew.
///
/// # Errors
/// What is missing, or can't be read.
fn demanded(run: &Run, step: &Step, agreed: &Agreed, repaired: &[String]) -> Result<(), String> {
    let dir = run.step_dir(&step.name)?;
    let demands = match demands_of(run, &step.name, &agreed.left.revisions, repaired) {
        Ok(Some(demands)) => demands,
        Ok(None) => return Ok(()),
        Err(why) => match met_before(run, step, agreed)? {
            Some(met) if met.repaired == repaired => return Ok(()),
            _ => return Err(why),
        },
    };
    confirming::confirmed(&dir, agreed.place(), &demands)?;
    let met = serde_json::to_string(&demands).map_err(|error| error.to_string())?;
    lasting::keep(run, &step.name, (MET, &met)).map(drop)
}

/// The demands of `step` that an earlier run found met where the review left it, for a run
/// that has neither its lists nor its clones, since the loop's folder was lost. `None` once
/// this run has lists of its own: then they count.
///
/// # Errors
/// The reviewer, by the review that is here, doesn't confirm these.
fn met_before(run: &Run, step: &Step, agreed: &Agreed) -> Result<Option<Demands>, String> {
    let dir = run.step_dir(&step.name)?;
    if confirming::has_lists(&dir)? {
        return Ok(None);
    }
    let kept = lasting::kept(run, &step.name)?;
    let Some(file) = kept.iter().find(|it| it.ends_with(MET)) else {
        return Ok(None);
    };
    let met: Demands = of_json(file)?;
    if met.revisions != agreed.left.revisions {
        return Ok(None);
    }
    confirming::confirmed(&dir, agreed.place(), &met)?;
    Ok(Some(met))
}

fn of_json<T: serde::de::DeserializeOwned>(file: &Path) -> Result<T, String> {
    serde_json::from_str(&read_file(file)?).map_err(|error| format!("{}: {error}", file.display()))
}

/// The demanded checks of `step` where its review left it; `None` in a test that
/// has none.
///
/// # Errors
/// As [`confirming::demands`].
fn demands_of(
    run: &Run,
    step: &str,
    revisions: &[Revision],
    repaired: &[String],
) -> Result<Option<Demands>, String> {
    #[cfg(test)]
    let Some(found) = TEST_DEMANDS.with_borrow(std::clone::Clone::clone) else {
        return Ok(None);
    };
    #[cfg(not(test))]
    let found = confirming::demands;
    let (clones, unread) = clones_of(run, step);
    found(&Stands {
        step_dir: &run.step_dir(step)?,
        clones: &clones,
        unread: &unread,
        revisions,
        repaired,
    })
    .map(Some)
}

/// The demanded checks of `step` at `revisions`, for a call to be asked about beside its
/// own work. `None` while they can't be told: then they are asked about by themselves
/// once the review has ended.
pub(super) fn demands_at(run: &Run, step: &str, revisions: &[Revision]) -> Option<Demands> {
    demands_of(run, step, revisions, &[]).ok().flatten()
}

/// What the reviewer has still to confirm of `step`, whose review ended; `None` once
/// it did. The inner error is what holds the landing before that.
///
/// # Errors
/// As [`judge`].
pub(super) async fn unconfirmed(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
) -> Result<Result<Option<Demands>, String>, String> {
    let dir = run.step_dir(&step.name)?;
    let agreed = match agreed(run, step)? {
        Ok(agreed) => agreed,
        Err(why) => return Ok(Err(why)),
    };
    // Where the PRs are now: a push since the review is to be accounted for.
    let left = agreed.left.revisions.iter();
    let prs: Vec<String> = left.map(|it| it.of.clone()).collect();
    let now = Now::read(forge, &prs, &vec!["-".to_owned(); prs.len()]).await?;
    let repaired = match accounted(forge, (run, step), &agreed, &now).await? {
        Ok((_, repaired)) => repaired,
        Err(why) => return Ok(Err(why)),
    };
    let demands = match demands_of(run, &step.name, &agreed.left.revisions, &repaired) {
        Ok(Some(demands)) => demands,
        none => return Ok(none),
    };
    if let Some(why) = not_green(forge, &now, &demands.left, When::Agreed).await? {
        return Ok(Err(why));
    }
    // Before anybody is asked about them, and beside an answer that came back.
    confirming::keep_demands(&dir, agreed.place(), &demands)?;
    let open = confirming::confirmed(&dir, agreed.place(), &demands).is_err();
    Ok(Ok(open.then_some(demands)))
}

/// When the CI checks are asked for that judge what was left to them.
#[derive(Clone, Copy)]
pub(super) enum When<'a> {
    /// Before the step is agreed. The review may end while the CI of an open PR still
    /// runs: the landing waits for it.
    Agreed,
    /// Just before the merge of this PR. The other open PRs wait for their own.
    Merges(&'a str),
    /// All PRs merged, by whomever.
    Merged,
}

/// Why a check of `step` that was left to CI holds it back ([`not_green`]), at the heads
/// of its row, or for a merge at those that the PRs have.
///
/// # Errors
/// As [`not_green`].
pub(super) async fn left_lost(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    when: When<'_>,
) -> Result<Option<String>, String> {
    let agreed = match agreed(run, step)? {
        Ok(agreed) => agreed,
        Err(why) => return Ok(Some(why)),
    };
    let present = vec!["-".to_owned(); step.mr.len()];
    let heads = if matches!(when, When::Merges(_)) {
        &present
    } else {
        &step.head
    };
    let now = Now::read(forge, &step.mr, heads).await?;
    left_on(forge, run, step, &agreed, &now, when).await
}

async fn left_on(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    agreed: &Agreed,
    now: &Now<'_>,
    when: When<'_>,
) -> Result<Option<String>, String> {
    match demands_of(run, &step.name, &agreed.left.revisions, &[]) {
        Ok(Some(demands)) => not_green(forge, now, &demands.left, when).await,
        Ok(None) => Ok(None),
        Err(why) => match met_before(run, step, agreed)? {
            Some(met) => not_green(forge, now, &met.left, when).await,
            None => Ok(Some(one_line(&why))),
        },
    }
}

/// Why a check that was left to CI holds a step back: its CI check ended without success,
/// or CI ended without it.
///
/// # Errors
/// CI that can't be read, and a check that has yet to end where a merge rests on it.
async fn not_green(
    forge: &dyn RunForge,
    now: &Now<'_>,
    left: &[LeftToCi],
    when: When<'_>,
) -> Result<Option<String>, String> {
    let is_open = |it: &ChangeRequest| it.state == ChangeState::Open;
    for LeftToCi { of, check, by, .. } in left {
        let at = (now.prs.iter().position(|pr| pr == of))
            .ok_or_else(|| format!("{of} isn't among the step's PRs"))?;
        let (head, change) = (&now.heads[at], now.changes.get(of));
        if matches!(when, When::Merges(pr) if pr != of) && change.is_some_and(is_open) {
            continue;
        }
        let may_run = matches!(when, When::Agreed) && change.is_some_and(is_open);
        let gate = forge.gating_ci(of, head).await;
        let checks = match gate.map_err(|failure| failure.to_string())? {
            Gate::Ours { checks, .. } => checks,
            Gate::Absent(_) => Vec::new(),
            // As one that runs: the review can end soon after a push.
            Gate::NotYet if may_run => continue,
            Gate::NotYet | Gate::NoHead => return Err(format!("{of} shows no CI of {head} yet")),
        };
        // One that is required and that nobody gave yet isn't there.
        let there = |it: &&Check| it.state != CiState::Missing;
        let (named, others): (Vec<_>, Vec<_>) =
            (checks.iter().filter(there)).partition(|it| it.name == *by || it.label() == *by);
        let ended = |it: &&Check| matches!(it.state, CiState::Done(_));
        let lost = |it: &&Check| ended(it) && it.state != CiState::Done(Conclusion::Success);
        // A job that waits for another may show only when that one has ended, and one of a
        // PR on another of the step only when that one has merged.
        let on_another = change.is_some_and(|it| {
            (now.changes.values()).any(|lower| {
                is_open(lower)
                    && lower.source_project.as_deref() == project_of(of)
                    && lower.branch == it.base
            })
        });
        let may_come = on_another || !others.iter().all(ended);
        if named.iter().any(lost) || named.is_empty() && !may_come {
            return Ok(Some(format!(
                "{check} was left to CI, and its check `{by}` isn't green at {head}: repair what CI names, or run the check here"
            )));
        }
        let is_green = !named.is_empty() && named.iter().all(ended);
        if !is_green && !may_run {
            return Err(format!("the CI check `{by}` has yet to end at {head}"));
        }
    }
    Ok(None)
}

/// What the review of `step` ended with. The inner error is a review that didn't
/// end, or whose records can't be read.
fn agreed(run: &Run, step: &Step) -> Result<Result<Agreed, String>, String> {
    Ok(agreed_in(run, step, &run.step_dir(&step.name)?))
}

/// Why the review of `step` doesn't show that a reviewer read `pr` at `head`, and that
/// nothing serious is open there. `None` where it does.
///
/// # Errors
/// A review that didn't end, or whose records can't be read: nobody knows yet.
pub(super) fn unread_at(
    run: &Run,
    step: &str,
    pr: &str,
    head: &str,
) -> Result<Option<String>, String> {
    let place = remainders::place(run, step, 1);
    let agreed = Child::load(&run.step_dir(step)?, &place)?.history(Agreed::of)?;
    let is_read = |it: &Revision| it.of == pr && it.head.as_str() == head;
    let is_there = agreed.reviewed.iter().any(is_read);
    Ok((!is_there).then(|| format!("no reviewer of the step has read {head}")))
}

/// [`agreed`], by the step's directory `dir` of this run or an earlier one.
fn agreed_in(run: &Run, step: &Step, dir: &Path) -> Result<Agreed, String> {
    let first = Place {
        subject: run.epic(),
        unit: Unit::Child {
            step: step.name.clone(),
        },
        round: 1,
    };
    Child::load(dir, &first)?.history(Agreed::of)
}

/// Whether `named` is the file of `left`.
fn is_of(named: &Named, left: &Left) -> Result<bool, String> {
    let mut elsewhere = left.clone();
    elsewhere.place.subject = epic_digest(&left.place.subject);
    for left in [left, &elsewhere] {
        let texts = remainder(left)?;
        let digests = texts.iter().map(|text| Digest::of(text).to_string());
        if digests.eq(named.digests.iter().cloned()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `named` is the file of what `agreed` left, as any reader may see it. One put
/// on record before one of `moves` names the epic and its changes as they were.
fn is_any_of(named: &Named, agreed: &Agreed, moves: &[(String, String)]) -> Result<bool, String> {
    for left in [&agreed.left, &agreed.shown, &agreed.left.without_words()] {
        if is_of(named, left)? {
            return Ok(true);
        }
        let mut text = serde_json::to_string(left).map_err(|error| error.to_string())?;
        for (from, to) in moves.iter().rev() {
            text = rename_values(&text, to, from);
            let before: Left = serde_json::from_str(&text).map_err(|error| error.to_string())?;
            if is_of(named, &before)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether `child` ended with the file `named`, which its step names.
///
/// # Errors
/// What it left can't be written.
pub(super) fn has_ended_as(
    named: &Named,
    child: &Child,
    moves: &[(String, String)],
) -> Result<bool, String> {
    let Ok(agreed) = child.history(Agreed::of) else {
        return Ok(false);
    };
    is_any_of(named, &agreed, moves)
}

/// What the review of `step` left, with the words that a project which anyone may read
/// doesn't show, from the review's own records. `shown` where this machine has none.
///
/// # Errors
/// The runs or their records can't be read, or the forge.
pub(super) async fn with_words(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    shown: Left,
) -> Result<Left, String> {
    let Some(named) = remainder_record::of(step).filter(|_| shown.lacks_words()) else {
        return Ok(shown);
    };
    let moves = relocating::moves(run)?;
    let mut dirs = earlier_dirs(run, &step.name)?;
    dirs.push(run.step_dir(&step.name)?);
    for dir in dirs.iter().rev() {
        if let Ok(agreed) = agreed_in(run, step, dir)
            && is_any_of(&named, &agreed, &moves)?
        {
            return Ok(agreed.left);
        }
    }
    // Where the folder of those runs is lost, the machine may still have the review.
    if child_panel::restored(forge, run, &step.name).await?.is_ok()
        && let Ok(agreed) = agreed(run, step)?
        && is_any_of(&named, &agreed, &moves)?
    {
        return Ok(agreed.left);
    }
    Ok(shown)
}

/// What lands, each change of it since the last reading accounted for, and the
/// failed checks of the step that account for one ([`Demands::repaired`]). The
/// inner error says what isn't.
async fn accounted(
    forge: &dyn RunForge,
    (run, step): (&Run, &Step),
    agreed: &Agreed,
    now: &Now<'_>,
) -> Result<Result<(Landing, Vec<String>), String>, String> {
    let dir = &run.step_dir(&step.name)?;
    let moved = match moved(forge, now, agreed).await? {
        Ok(moved) => moved,
        Err(why) => return Ok(Err(why)),
    };
    let landing = if moved.is_empty() && agreed.pushes.is_empty() {
        (agreed.landing(&[])?, Vec::new())
    } else {
        let mut seen = match failed(dir) {
            Ok(seen) => seen,
            Err(why) => return Ok(Err(why)),
        };
        // What an earlier run of a loop whose folder is lost saw fail.
        let kept = lasting::kept(run, &step.name)?;
        let mut before: Vec<Failed> = (kept.iter().find(|it| it.ends_with(SEEN)))
            .map_or_else(|| Ok(Vec::new()), |file| of_json(file))?;
        // And what came with the review, as to another machine.
        before.extend(agreed.pushes.iter().flat_map(|it| it.seen.iter().cloned()));
        if !before.is_empty() {
            // A list that is here says itself which of the step's own checks count.
            let listed = confirming::has_lists(dir)?;
            let demanded = confirming::listed(dir)?;
            let named = |it: &Failed| {
                // The same words in another directory are another check.
                it.run.as_ref().is_some_and(|ran| {
                    let ran = (&ran.words, &ran.directory);
                    demanded.iter().any(|it| (&it.words, &it.directory) == ran)
                })
            };
            before.retain(|it| it.of.is_some() || !listed || named(it));
            for it in before {
                if !seen.contains(&it) {
                    seen.push(it);
                }
            }
        }
        let judge = Judge {
            agreed,
            seen: &seen,
            open: opener(),
        };
        let mut sources = Vec::new();
        for pr in now.prs {
            let mut source = target_of(forge, pr).await?;
            // The branch that a merged one went into can be gone.
            let merged = now.changes.get(pr);
            let merged = merged.filter(|it| it.state == ChangeState::Merged);
            if let Some(base) = merged.and_then(|it| it.base_commit.clone()) {
                source.target = Target::Commit(base);
            }
            sources.push((pr.as_str(), source));
        }
        match in_git(|| judge.prove(&sources, &moved))? {
            Ok((proven, repaired)) => {
                if !agreed.pushes.is_empty() {
                    let seen = serde_json::to_string(&seen).map_err(|error| error.to_string())?;
                    lasting::keep(run, &step.name, (SEEN, &seen))?;
                }
                (agreed.landing(&proven)?, repaired)
            }
            Err(why) => return Ok(Err(why)),
        }
    };
    let off = off_target(forge, dir, now, agreed).await?;
    Ok(off.map_or(Ok(landing), Err))
}

/// Why a PR of `step` may bring in commits that nobody read, though its own head
/// is as reviewed, or what was left to CI isn't green there, and the heads. It is asked
/// once more just before the merge of `pr`.
///
/// # Errors
/// As [`judge`].
pub(super) async fn target_lost(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
) -> Result<Option<(String, String)>, String> {
    let heads = vec!["-".to_owned(); step.mr.len()];
    let now = Now::read(forge, &step.mr, &heads).await?;
    let why = match agreed(run, step)? {
        Ok(agreed) => {
            let dir = run.step_dir(&step.name)?;
            match off_target(forge, &dir, &now, &agreed).await? {
                Some(why) => Some(why),
                None => left_on(forge, run, step, &agreed, &now, When::Merges(pr)).await?,
            }
        }
        Err(why) => Some(why),
    };
    Ok(why.map(|why| (now.heads.join(","), why)))
}

/// Why a target no longer holds what a PR was read on, at any reading or answer
/// of the review: an answer's base takes the place of no reviewer's. Or why a
/// description lacks what its last check read.
async fn off_target(
    forge: &dyn RunForge,
    dir: &Path,
    now: &Now<'_>,
    agreed: &Agreed,
) -> Result<Option<String>, String> {
    let open = (now.changes.values()).filter(|it| it.state != ChangeState::Merged);
    let goes: Vec<_> = open
        .map(|it| (it.reference.as_str(), it.base.as_str()))
        .collect();
    if let Some(why) = goes_elsewhere(dir, agreed.place(), &goes)? {
        return Ok(Some(why));
    }
    let open = (now.changes.values()).filter(|it| it.state != ChangeState::Merged);
    let said = |it: &ChangeRequest| description(&it.title, &it.description);
    let said: Vec<_> = open.map(|it| (it.reference.as_str(), said(it))).collect();
    if let Some(why) = unsaid(dir, agreed.place(), &agreed.pushes, &said)? {
        return Ok(Some(why));
    }
    let left = &agreed.left.revisions;
    let mut held: Vec<&Vec<Revision>> = Vec::new();
    for stood in &agreed.stood {
        let same = |one: &&Vec<Revision>| {
            let bases =
                |of: &[Revision]| -> Vec<Commit> { of.iter().map(|it| it.base.clone()).collect() };
            bases(one) == bases(stood)
        };
        if held.iter().any(same) {
            continue;
        }
        let mut lost = lost_base(forge, now, stood, stood).await?;
        // A lower PR of the step that was repaired since merged as it was left.
        if lost.is_some() && stood != left {
            lost = lost_base(forge, now, stood, left).await?;
        }
        if lost.is_some() {
            return Ok(lost);
        }
        held.push(stood);
    }
    Ok(None)
}

/// Why a PR's target doesn't hold its base in `stood`, by protocol 2's rule. A
/// PR on another one of the step is judged by that one's head in `heads`.
async fn lost_base(
    forge: &dyn RunForge,
    now: &Now<'_>,
    stood: &[Revision],
    heads: &[Revision],
) -> Result<Option<String>, String> {
    let mut inputs = Inputs::default();
    for it in stood {
        let change = now.changes.get(&it.of).ok_or("a PR was not read")?;
        let head = heads.iter().find(|head| head.of == it.of).unwrap_or(it);
        let (head, base) = (head.head.as_str(), it.base.as_str());
        let mut input = PrInput::of(change, Some(head), Some(base), None);
        input.merged = false;
        match there(stands_on_pr(forge, now, stood, it).await)? {
            Ok(Some(branch)) => input.target = branch,
            Ok(None) => {}
            Err(why) => return Ok(Some(why)),
        }
        inputs.prs.push(input);
    }
    let found = match there(inputs::retargeted(forge, &inputs, &now.changes).await)? {
        Ok(found) => found,
        Err(why) => return Ok(Some(why)),
    };
    Ok(found.map(|pr| {
        let base = stood.iter().find(|it| it.of == pr);
        let base = base.map_or("-", |it| it.base.as_str());
        let target = now.changes.get(&pr).map_or("-", |it| it.base.as_str());
        format!(
            "{pr} was read on {base}, which its target {target} doesn't hold now, so it can bring in commits that nobody read: give it a target that holds {base}"
        )
    }))
}

/// The branch of the other PR of the step that `upper` was on: its base is a
/// commit of that one's own. The review's records don't name a target.
async fn stands_on_pr(
    forge: &dyn RunForge,
    now: &Now<'_>,
    stood: &[Revision],
    upper: &Revision,
) -> Result<Option<String>, Failure> {
    let project = project_of(&upper.of).unwrap_or_default();
    let base = upper.base.as_str();
    for lower in stood.iter().filter(|lower| lower.of != upper.of) {
        let (head, start) = (lower.head.as_str(), lower.base.as_str());
        let own = base == head
            || (forge.merge_base(project, base, head).await?.as_deref() == Some(base)
                && forge.merge_base(project, base, start).await?.as_deref() != Some(base));
        if own {
            return Ok(now.changes.get(&lower.of).map(|it| it.branch.clone()));
        }
    }
    Ok(None)
}

/// Why what the review left isn't on the PR as the records have it.
async fn unpublished(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    prs: &[String],
    agreed: &Agreed,
) -> Result<Option<String>, String> {
    let file = "what the review left isn't on record: publish it";
    let Some(named) = remainder_record::of(step) else {
        return Ok(Some(file.to_owned()));
    };
    let mut known = named.round == u32::from(agreed.place().round);
    if known {
        // Who may read the project can have changed since.
        known = is_any_of(&named, agreed, &relocating::moves(run)?)?;
    }
    if !known {
        return Ok(Some(format!(
            "the step names another record of what the review left than its rounds give: {file}"
        )));
    }
    let pr = step.mr.first().or_else(|| prs.first());
    let pr = pr.ok_or("the step has no PR")?;
    let shown = remainders::read_named(forge, run, (&step.name, pr), &named).await?;
    Ok(shown.err())
}

/// Put what the ended review of `step` left on its PR, unless it is there.
///
/// # Errors
/// As [`remainders::publish`].
pub(super) async fn put_on_record(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
) -> Result<(), String> {
    let agreed = agreed(run, step)??;
    let left = agreed.left.revisions.iter();
    let prs: Vec<String> = left.map(|it| it.of.clone()).collect();
    if (unpublished(forge, run, step, &prs, &agreed).await?).is_none() {
        return Ok(());
    }
    let first = step.mr.first().unwrap_or(&prs[0]);
    let left = for_readers(forge, run, (step, first), &agreed).await?;
    let put = remainders::publish(forge, run, (&step.name, first), &left).await;
    put.map(drop).map_err(|why| why.to_string())
}

/// What the review of `step` left, as those who read the project of `pr` may see it.
async fn for_readers<'a>(
    forge: &dyn RunForge,
    run: &Run,
    (step, pr): (&Step, &str),
    agreed: &'a Agreed,
) -> Result<Cow<'a, Left>, String> {
    let table = run.table()?;
    let prs: Vec<String> = agreed
        .left
        .revisions
        .iter()
        .map(|it| it.of.clone())
        .collect();
    if is_kept_private(forge, (&run.epic(), Some(run)), (&table, step)).await?
        || !reads_review(forge, run, (step, &prs), pr).await?
    {
        return Ok(Cow::Owned(agreed.left.without_words()));
    }
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` is no PR reference"))?;
    let settings = forge.settings(project).await;
    let settings = settings.map_err(|why| format!("cannot read {project}'s settings: {why}"))?;
    if !settings.public_files {
        return Ok(Cow::Borrowed(&agreed.left));
    }
    let dir = run.step_dir(&step.name)?;
    Ok(if confirming::told_in_private(&dir, agreed.place())? {
        Cow::Owned(agreed.left.without_words())
    } else {
        Cow::Borrowed(&agreed.shown)
    })
}

/// Name what the ended review of `step` left again, where a session that broke off
/// took the name with it: the epic had the state before. Nothing is posted. A review
/// that hasn't ended, and one whose PR doesn't show it, are left to the gate.
///
/// # Errors
/// As [`remainders::name_again`].
pub(super) async fn name_again(forge: &dyn RunForge, run: &Run, step: &Step) -> Result<(), String> {
    let (None, Some(pr)) = (remainder_record::of(step), step.mr.first()) else {
        return Ok(());
    };
    let Ok(agreed) = agreed(run, step)? else {
        return Ok(());
    };
    let left = for_readers(forge, run, (step, pr), &agreed).await?;
    remainders::name_again(forge, run, (&step.name, pr), &left).await
}

/// The PRs whose heads aren't where the review left them. The inner error is a
/// push that is called the same and is not, or a commit that isn't there.
async fn moved(
    forge: &dyn RunForge,
    now: &Now<'_>,
    agreed: &Agreed,
) -> Result<Result<Vec<Moved>, String>, String> {
    for push in &agreed.pushes {
        for it in push.changes.iter().filter(|it| it.equivalent) {
            let (pr, from, to) = (&it.change.pr, &it.change.from, &it.change.to);
            match there(same_change(forge, pr, from.as_str(), to.as_str()).await)? {
                Ok(true) => {}
                Ok(false) => {
                    return Ok(Err(format!(
                        "{pr}: {to} is on record as the change of {from}, and isn't"
                    )));
                }
                Err(why) => return Ok(Err(why)),
            }
        }
    }
    let step = remainders::step_prs(&agreed.left);
    let mut moved = Vec::new();
    for (pr, head) in now.prs.iter().zip(&now.heads) {
        let Some(last) = agreed.at(pr).filter(|it| it.head.as_str() != head) else {
            continue;
        };
        let found = stack_change(forge, &step, pr, last.head.as_str(), head).await;
        let same = match there(found)? {
            Ok(found) => found != StackResult::Differs,
            Err(why) => return Ok(Err(why)),
        };
        moved.push(Moved {
            pr: pr.clone(),
            head: head.clone(),
            same,
        });
    }
    Ok(Ok(moved))
}

/// Each PR with its commits.
type Opened<'a> = Vec<(&'a str, Box<dyn Commits>)>;

/// The revisions that moved PRs land at, and what [`Judge::pushes`] gives.
type Proven = (Vec<(Revision, Digest)>, Vec<String>);

impl Judge<'_> {
    /// The revisions that the PRs of `moved` land at. The inner error says what
    /// nothing accounts for.
    fn prove(
        &self,
        sources: &[(&str, ObjectSource)],
        moved: &[Moved],
    ) -> Result<Result<Proven, String>, String> {
        let mut opened = Vec::new();
        for (pr, source) in sources {
            opened.push((*pr, (self.open)(source)?));
        }
        for (pr, commits) in &opened {
            if let Some(gone) = self.gone(pr, &**commits) {
                return Ok(Err(format!(
                    "{pr}: {gone}, which the review's records name, can't be read"
                )));
            }
        }
        let repaired = match self.pushes(&opened)? {
            Ok(repaired) => repaired,
            Err(why) => return Ok(Err(why)),
        };
        let mut proven = Vec::new();
        for (pr, commits) in &opened {
            let Some(of) = moved.iter().find(|it| it.pr == *pr) else {
                continue;
            };
            let last = (self.agreed.at(pr)).ok_or_else(|| format!("{pr} was never reviewed"))?;
            let now = commits.revision(pr, &of.head)?;
            let change = commits.touched(last, &now)?;
            let change = change.ok_or_else(|| format!("{pr} didn't move"))?;
            if !of.same {
                return Ok(Err(self.unaccounted(&**commits, last, &change)?));
            }
            proven.push((now, change.change.digest));
        }
        Ok(Ok((proven, repaired)))
    }

    /// A commit of `pr` that the records name and that isn't there.
    fn gone(&self, pr: &str, commits: &dyn Commits) -> Option<&Commit> {
        let since = self.agreed.pushes.iter();
        let since = since.flat_map(|it| it.repairs.revisions.iter());
        (self.agreed.reviewed.iter().chain(since))
            .filter(|it| it.of == pr)
            .flat_map(|it| [&it.base, &it.head])
            .find(|commit| !commits.holds(commit.as_str()))
    }

    /// Whether the pushes that no reviewer read did what their records say, for
    /// something that larch saw fail. For each cause that no CI showed, the failed
    /// checks of the step's own clone: the owner says that those are demanded.
    fn pushes(&self, opened: &Opened<'_>) -> Result<Result<Vec<String>, String>, String> {
        let mut repaired = Vec::new();
        let mut before = &self.agreed.reviewed;
        for (push, outside) in self.agreed.pushes.iter().zip(&self.agreed.outside) {
            let now = &push.repairs.revisions;
            let changed: Vec<&Touched> = push.changes.iter().filter(|it| !it.equivalent).collect();
            for change in &changed {
                if let Err(why) = as_recorded(opened, (before, now), change)? {
                    return Ok(Err(why));
                }
                let pr = change.change.pr.as_str();
                for (_, commits) in opened.iter().filter(|(of, _)| *of == pr) {
                    if let Some(why) = unnamed(&**commits, push, change)? {
                        return Ok(Err(why));
                    }
                }
            }
            for cause in outside.iter().filter(|_| !changed.is_empty()) {
                let (mut seen, mut gone) = (false, Vec::new());
                let mut runs: Vec<&Failed> = Vec::new();
                for (pr, commits) in opened {
                    if let Some(from) = before.iter().find(|it| it.of == *pr) {
                        let at = (&**commits, from);
                        let found = failed_before(self.seen, at, cause, &mut gone)?;
                        seen = seen || found.is_some();
                        runs.extend(found.unwrap_or_default());
                    }
                }
                if !runs.is_empty() && runs.iter().all(|it| it.of.is_none()) {
                    let runs: BTreeSet<String> = (runs.iter())
                        .map(|it| format!("{} at {}", it.said, it.head))
                        .collect();
                    repaired.push(runs.into_iter().collect::<Vec<_>>().join(", or "));
                }
                if !seen {
                    let paths = changed.iter().flat_map(|it| it.paths.iter());
                    let paths: Vec<&str> = paths.map(String::as_str).collect();
                    return Ok(Err(format!(
                        "{}, so nothing accounts for the last repair that changed {}",
                        unseen(cause, &gone),
                        paths.join(", ")
                    )));
                }
            }
            before = now;
        }
        Ok(Ok(repaired))
    }

    /// What is wrong with `change`, which follows `last`, and what may become
    /// of it.
    fn unaccounted(
        &self,
        commits: &dyn Commits,
        last: &Revision,
        change: &Touched,
    ) -> Result<String, String> {
        let mut gone = Vec::new();
        let failed = failure_at(self.seen, (commits, last), &mut gone)?;
        let paths = if change.paths.is_empty() {
            "in its target's files alone".to_owned()
        } else {
            change.paths.join(", ")
        };
        let next = match (self.agreed.permitted(failed.is_some()), failed) {
            (Permitted::Check { round }, Some(failed)) => format!(
                "if it repairs {failed}, answer that, and round {round} checks it; else take it back"
            ),
            (Permitted::LastRepair, Some(failed)) => format!(
                "no round is left: if it repairs {failed}, answer that, which puts it on record as a last repair; else take it back"
            ),
            _ => format!(
                "larch has no failed job, check or conflict at {} that it could repair{}: take it back",
                last.head,
                uncompared(&gone)
            ),
        };
        Ok(format!(
            "nothing accounts for the change of {} from {} to {}: {paths}; {next}",
            last.of, last.head, change.change.to
        ))
    }
}

/// Why `change` of a push that nobody reads any more isn't all its repairs': it has commits
/// that no answer names.
fn unnamed(commits: &dyn Commits, push: &Push, change: &Touched) -> Result<Option<String>, String> {
    let of = &change.change;
    let now = push.repairs.revisions.iter().find(|it| it.of == of.pr);
    let now = now.ok_or_else(|| format!("{} has no revision in the record of a push", of.pr))?;
    let named = push.repairs.commits();
    let from = of.from.as_str();
    let mut rebased = None;
    // A landing has the forge rebase a PR, and a repair goes on from there: so from the first
    // commit with which the PR makes the change that it made before.
    if !commits.stands_on(from, now.head.as_str(), &[from])? {
        for commit in commits.made(now.base.as_str(), now)? {
            if commits.same(from, &commit)? {
                rebased = Some(commit);
                break;
            }
        }
    }
    let mut made = commits.made(rebased.as_deref().unwrap_or(from), now)?;
    made.retain(|it| !named.contains(&it.as_str()));
    Ok((!made.is_empty()).then(|| {
        format!(
            "{}: after the last round nobody reads what a repair doesn't name, and no answer names {}: take back what isn't the repair's, and name in full in `change` each further commit of the repair, and each that was taken back with the one that did it",
            of.pr,
            made.join(", ")
        )
    }))
}

/// Whether a push made `change`, as its record says, between the revisions
/// `before` and `now` of the step's PRs.
fn as_recorded(
    opened: &Opened<'_>,
    (before, now): (&[Revision], &[Revision]),
    change: &Touched,
) -> Result<Result<(), String>, String> {
    let pr = change.change.pr.as_str();
    let commits = opened.iter().find(|(of, _)| *of == pr).map(|(_, it)| it);
    let own = |of: &'_ [Revision]| of.iter().find(|it| it.of == pr).cloned();
    let (Some(commits), Some(from), Some(to)) = (commits, own(before), own(now)) else {
        return Ok(Err(format!("{pr} has no revision in the record of a push")));
    };
    for (it, all) in [(&from, before), (&to, now)] {
        let others: Vec<&str> = (all.iter().filter(|other| other.of != pr))
            .map(|other| other.head.as_str())
            .collect();
        if !commits.stands_on(it.base.as_str(), it.head.as_str(), &others)? {
            return Ok(Err(format!(
                "{pr}: {} stands on no commit {} of its target",
                it.head, it.base
            )));
        }
    }
    Ok(if commits.touched(&from, &to)?.as_ref() == Some(change) {
        Ok(())
    } else {
        Err(format!(
            "{pr}: the record of the push to {} isn't what it changed",
            to.head
        ))
    })
}

/// A CI failure that a landing met, a merge queue's too, or CI that it waited for in vain:
/// no red round has it.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LandingRed {
    pr: String,
    head: String,
    jobs: Vec<String>,
}

/// Keep the red that ended the landing with this `output`, as the findings of
/// `round` name its jobs. A manual approval that is awaited and a queue that was
/// waited for too long are no failure.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn keep_red(dir: &Path, round: u32, output: &str, findings: &str) -> Result<(), String> {
    let red = Landed::parse(last_line(output));
    let Some(Landed::Red { pr, .. }) =
        red.filter(|it| matches!(it, Landed::Red { status, .. } if status == "failed"))
    else {
        return Ok(());
    };
    let start = format!("head {pr} ");
    let head = output.lines().rev().find_map(|it| it.strip_prefix(&start));
    let head = head.and_then(|it| it.split(' ').next());
    let head = head.ok_or_else(|| format!("the landing names no head of {pr}"))?;
    let lines: Vec<&str> = findings.lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    let own = (lines.iter().enumerate()).filter(|(at, _)| !fenced.contains(at));
    let jobs = own.filter_map(|(_, line)| {
        let (_, job) = line
            .strip_prefix("## ")?
            .split_once(". blocking: the job ")?;
        job.strip_suffix(" failed")
    });
    let red = LandingRed {
        jobs: jobs.map(str::to_owned).collect(),
        head: head.to_owned(),
        pr,
    };
    save_landing_red(dir, &format!("{LANDING_RED}{round}"), &red)
}

fn save_landing_red(dir: &Path, name: &str, red: &LandingRed) -> Result<(), String> {
    let text = serde_json::to_string_pretty(red).map_err(|error| error.to_string())?;
    write_atomic(&dir.join(format!("{name}.json")), &(text + "\n"))
}

/// Keep that the CI of `pr` never started at `head`, as a failed job that the owner can
/// repair. The file `<name>.md` tells of it.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn keep_unstarted(dir: &Path, name: &str, pr: &str, head: &str) -> Result<(), String> {
    let red = LandingRed {
        pr: pr.to_owned(),
        head: head.to_owned(),
        jobs: vec![CI_UNSTARTED.to_owned()],
    };
    save_landing_red(dir, name, &red)
}

/// The CI of `pr` came to `head` after all, and is green: nothing of it is to be repaired.
///
/// # Errors
/// Names a record that can't be read or removed.
pub(super) fn drop_unstarted(dir: &Path, pr: &str, head: &str) -> Result<(), String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for (name, _, red) in landing_reds(dir, &names)? {
        if name.starts_with(CI_NEVER_CAME) && (&*red.pr, &*red.head) == (pr, head) {
            larch_adapters::remove_file_if_present(&dir.join(name))?;
        }
    }
    Ok(())
}

/// A conflict of a PR with its target that larch met.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Met {
    pub pr: String,
    pub head: String,
    /// The target's commit.
    pub with: String,
}

/// Keep the conflict that `round` is of, as `pr` and its target are now.
///
/// # Errors
/// Names a PR or a target that can't be read, and a file that can't be written.
pub(super) async fn keep_conflict(
    forge: &dyn RunForge,
    dir: &Path,
    round: u32,
    pr: &str,
) -> Result<(), String> {
    let change = forge.read_change(pr).await;
    let change = change.map_err(|failure| failure.to_string())?;
    let project = project_of(pr).ok_or_else(|| format!("`{pr}` is no PR"))?;
    let target = forge.branch(project, &change.base).await;
    let target = target.map_err(|failure| failure.to_string())?;
    let target = target.ok_or_else(|| format!("the target of {pr} is gone: {}", change.base))?;
    let met = Met {
        pr: pr.to_owned(),
        head: change.head,
        with: target.head,
    };
    let text = serde_json::to_string_pretty(&met).map_err(|error| error.to_string())?;
    let file = format!("{CONFLICT}{round}.json");
    write_atomic(&dir.join(file), &(text + "\n"))
}

/// The conflicts on record at one of `heads`, each with its round, the newest first.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn conflicts(dir: &Path, heads: &[&str]) -> Result<Vec<(u32, Met)>, String> {
    let mut found = met(dir)?;
    found.retain(|(_, met)| heads.contains(&met.head.as_str()));
    Ok(found)
}

/// Every conflict on record, as [`conflicts`].
fn met(dir: &Path) -> Result<Vec<(u32, Met)>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut found = Vec::new();
    for round in rounds_in(&names, CONFLICT) {
        let file = format!("{CONFLICT}{round}.json");
        let text = read_optional(&dir.join(&file))?.unwrap_or_default();
        let met: Met = serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))?;
        found.push((round, met));
    }
    Ok(found)
}

/// What larch saw fail in the step: its PRs' CI, on their heads and at a landing,
/// and its checks, each the newest first.
///
/// # Errors
/// Names a record that can't be read.
fn failed(dir: &Path) -> Result<Vec<Failed>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let red = |of: String, head: String, names: Vec<String>| Failed {
        of: Some(of),
        head,
        said: format!("the red CI ({})", names.join(", ")),
        names,
        run: None,
    };
    let mut failed = Vec::new();
    for round in rounds_in(&names, "red-") {
        let Some(round) = red_round::read(dir, round)? else {
            continue;
        };
        let own = round.jobs.iter().map(|job| job.name.clone());
        let others = round.repeats.iter().chain(&round.unchecked);
        let others = others.filter(|it| it.failed).map(|it| it.name.clone());
        let jobs = own.chain(others).collect();
        failed.push(red(round.subject, round.head, jobs));
    }
    for (_, _, it) in landing_reds(dir, &names)? {
        failed.push(red(it.pr, it.head, it.jobs));
    }
    failed.extend(failed_checks(dir)?);
    Ok(failed)
}

/// A job or a check that failed at a head of the step, for its owner to repair.
pub(super) struct Fault {
    pub name: String,
    pub head: String,
    /// Where more of it is told, in words.
    pub told: String,
    /// Its page on the forge, or nothing.
    pub url: String,
}

/// The PR and the head of each red CI and each conflict on record, and the head alone of
/// each failed check.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn heads_on_record(dir: &Path) -> Result<BTreeSet<(Option<String>, String)>, String> {
    let failed = failed(dir)?.into_iter();
    let mut heads: BTreeSet<_> = failed.map(|it| (it.of, it.head)).collect();
    heads.extend(met(dir)?.into_iter().map(|(_, it)| (Some(it.pr), it.head)));
    Ok(heads)
}

/// What larch saw fail at one of `heads`, each of its records: the jobs of a red CI
/// that has ended, and the listed checks by their newest run. An infrastructure
/// failure is none, and neither is a check that passed there since.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn failures(dir: &Path, heads: &[&str]) -> Result<Vec<Fault>, String> {
    let mut found: Vec<Fault> = Vec::new();
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut runs = BTreeSet::new();
    let mut jobs: Vec<(String, String)> = Vec::new();
    for number in rounds_in(&names, "red-") {
        let Some(round) = red_round::read(dir, number)? else {
            continue;
        };
        let own = round.jobs.iter();
        jobs.extend(own.map(|job| (round.head.clone(), job.name.clone())));
        // A rerun at a head takes the place of the run before.
        if !runs.insert((round.subject.clone(), round.head.clone())) {
            continue;
        }
        if round.end == End::Open || round.is_infra() || !heads.contains(&round.head.as_str()) {
            continue;
        }
        if red_round::has_passed(dir, &round)? {
            continue;
        }
        for job in round.jobs {
            found.push(Fault {
                name: job.name,
                head: round.head.clone(),
                told: format!(
                    "its faults are in `findings-{number}.md`, and all that was read of its log in `{}`",
                    red_round::full_file(number)
                ),
                url: job.url,
            });
        }
    }
    for (_, file, red) in landing_reds(dir, &names)? {
        for name in red
            .jobs
            .iter()
            .filter(|_| heads.contains(&red.head.as_str()))
        {
            // The landing has the name in one word. An answer goes by the red rounds'.
            let known = { jobs.iter() }
                .find(|(head, job)| *head == red.head && is_label(name, job))
                .map(|(_, job)| job.clone());
            found.push(Fault {
                name: known.unwrap_or_else(|| name.clone()),
                head: red.head.clone(),
                told: format!("larch met it on the way to the landing, and `{file}` tells of it"),
                url: String::new(),
            });
        }
    }
    let demanded = confirming::listed(dir)?;
    let mut seen = BTreeSet::new();
    for launch in recorded(&dir.join(CHECKS))?.into_iter().rev() {
        let CheckState::Ended(record) = launch.state else {
            continue;
        };
        let Some(subject) = &record.start.subject else {
            continue;
        };
        let ran = (&record.start.command, &subject.directory);
        let own = (ran.0.clone(), ran.1.clone(), record.start.head.clone());
        if !heads.contains(&record.start.head.as_str())
            || !demanded.iter().any(|it| (&it.words, &it.directory) == ran)
            || !seen.insert(own)
        {
            continue;
        }
        if matches!(
            record.verdict,
            CheckVerdict::Failed | CheckVerdict::Contradictory
        ) {
            let run = Path::new(&launch.directory).file_name().unwrap_or_default();
            let run = run.to_string_lossy();
            let directory = match subject.directory.as_str() {
                "" => "at the top".to_owned(),
                below => format!("in `{below}`"),
            };
            found.push(Fault {
                name: record.start.command.join(" "),
                head: record.start.head.clone(),
                told: format!(
                    "it is a check that the repository names, run {directory}, and its record is `checks/{run}`"
                ),
                url: String::new(),
            });
        }
    }
    Ok(found)
}

/// The numbers of the files `<start><number>.json` among `names`, the newest first.
fn rounds_in(names: &[String], start: &str) -> Vec<u32> {
    let mut rounds: Vec<u32> = (names.iter())
        .filter_map(|name| {
            let round = name.strip_prefix(start)?.strip_suffix(".json")?;
            round.parse().ok()
        })
        .collect();
    rounds.sort_unstable_by(|one, other| other.cmp(one));
    rounds
}

/// Each red that a landing met, the newest first, then CI that was waited for in vain, each
/// with its own file and the one that tells of it.
fn landing_reds(dir: &Path, names: &[String]) -> Result<Vec<(String, String, LandingRed)>, String> {
    let reds = rounds_in(names, LANDING_RED).into_iter();
    let reds = reds.map(|it| (format!("{LANDING_RED}{it}"), format!("findings-{it}.md")));
    let waits = names.iter().filter_map(|name| {
        let own = (name.strip_suffix(".json")).filter(|it| it.starts_with(CI_NEVER_CAME))?;
        Some((own.to_owned(), format!("{own}.md")))
    });
    reds.chain(waits)
        .map(|(name, told)| {
            let file = format!("{name}.json");
            let text = read_optional(&dir.join(&file))?.unwrap_or_default();
            let red = serde_json::from_str(&text).map_err(|error| format!("{file}: {error}"))?;
            Ok((file, told, red))
        })
        .collect()
}

/// All of `seen` that failed at the revision `last`, whose PR has `commits`: with
/// `cause`, only that. A failure at a commit that isn't there, as one that was
/// amended before its push, says nothing of `last`, and `gone` gets its commit.
///
/// # Errors
/// A commit that can't be compared.
fn seen_at<'a>(
    seen: &'a [Failed],
    (commits, last): (&dyn Commits, &Revision),
    cause: Option<&Cause>,
    gone: &mut Vec<&'a str>,
) -> Result<Vec<&'a Failed>, String> {
    let mut found = Vec::new();
    let of = |it: &&Failed| it.of.as_ref().is_none_or(|of| *of == last.of);
    let named = |it: &&Failed| {
        cause.is_none_or(|cause| it.names.iter().any(|name| Cause::job(name) == *cause))
    };
    for it in seen.iter().filter(of).filter(named) {
        if !commits.holds(&it.head) {
            gone.push(&it.head);
        } else if commits.same(last.head.as_str(), &it.head)? {
            found.push(it);
        }
    }
    Ok(found)
}

/// What of `cause` larch saw fail at the revision, before the push that repairs it;
/// `None` when it saw nothing. A conflict and an item are in no such record. An
/// item is held to its round by [`Agreed::of`].
///
/// # Errors
/// As [`seen_at`].
fn failed_before<'a>(
    seen: &'a [Failed],
    at: (&dyn Commits, &Revision),
    cause: &Cause,
    gone: &mut Vec<&'a str>,
) -> Result<Option<Vec<&'a Failed>>, String> {
    match cause {
        Cause::Item(_) => Ok(Some(Vec::new())),
        Cause::Conflict(with) => {
            let found = at.0.conflict(at.1.head.as_str(), Some(with.as_str()))?;
            Ok(found.map(|_| Vec::new()))
        }
        Cause::Job(_) => {
            let found = seen_at(seen, at, Some(cause), gone)?;
            Ok((!found.is_empty()).then_some(found))
        }
    }
}

fn unseen(cause: &Cause, gone: &[&str]) -> String {
    format!(
        "larch has no record of {cause} where the review left the PR{}",
        uncompared(gone)
    )
}

/// The failures that counted for nothing, in words.
fn uncompared(gone: &[&str]) -> String {
    if gone.is_empty() {
        return String::new();
    }
    let gone = gone.join(", ");
    format!(" (what failed at {gone} doesn't count, since that can't be read)")
}

/// What larch saw fail at the revision, in words; `None` when nothing did.
///
/// # Errors
/// As [`seen_at`].
fn failure_at<'a>(
    seen: &'a [Failed],
    at: (&dyn Commits, &Revision),
    gone: &mut Vec<&'a str>,
) -> Result<Option<String>, String> {
    if let Some(it) = seen_at(seen, at, None, gone)?.first() {
        return Ok(Some(it.said.clone()));
    }
    let conflict = at.0.conflict(at.1.head.as_str(), None)?;
    Ok(conflict.map(|with| format!("the conflict with {with}")))
}

/// The checks that the repository names and that failed on a commit without any
/// change beside it, the newest first. A check of the owner's own choice accounts
/// for no repair.
fn failed_checks(dir: &Path) -> Result<Vec<Failed>, String> {
    let launches = recorded(&dir.join(CHECKS))?;
    let demanded = confirming::listed(dir)?;
    let failed = launches.into_iter().rev().filter_map(|launch| {
        let CheckState::Ended(record) = launch.state else {
            return None;
        };
        let start = record.start;
        let asked = |subject: &Subject| {
            let ran = (&start.command, &subject.directory);
            demanded.iter().any(|it| (&it.words, &it.directory) == ran)
        };
        let counts = start.subject.as_ref().is_some_and(asked) && is_full_sha(&start.head);
        let failed = matches!(
            record.verdict,
            CheckVerdict::Failed | CheckVerdict::Contradictory
        );
        let words = start.command.join(" ");
        let directory = start.subject.map_or_else(String::new, |it| it.directory);
        (failed && counts).then(|| Failed {
            of: None,
            head: start.head,
            said: if directory.is_empty() {
                format!("the failed check `{words}`")
            } else {
                format!("the failed check `{words}` in `{directory}`")
            },
            names: vec![words],
            run: Some(OwnRun {
                words: start.command,
                directory,
            }),
        })
    });
    Ok(failed.collect())
}

/// Refuse a last repair of what larch didn't see fail, before it goes on record, and give
/// what it saw. `clone` has every commit of the PRs, which stood at `before` and are at
/// `now`.
///
/// # Errors
/// Says what isn't on record, and what can't be read.
pub fn hold_to_failure(
    dir: &Path,
    clone: &Path,
    causes: &[Cause],
    (before, now): (&[Revision], &[Revision]),
) -> Result<Vec<Failed>, String> {
    let failures = failed(dir)?;
    in_git(|| {
        let mut all: Vec<Failed> = Vec::new();
        for cause in causes {
            let (mut seen, mut gone) = (false, Vec::new());
            for to in now {
                let Some(from) = before.iter().find(|it| it.of == to.of) else {
                    continue;
                };
                let commits = of_clone(clone, to)?;
                let found = failed_before(&failures, (&commits, from), cause, &mut gone)?;
                seen = seen || found.is_some();
                for it in found.unwrap_or_default() {
                    if !all.contains(it) {
                        all.push(it.clone());
                    }
                }
            }
            if !seen {
                return Err(format!(
                    "{}: after the last round only what failed there is repaired",
                    unseen(cause, &gone)
                ));
            }
        }
        Ok(all)
    })
}

/// Refuse a last repair that brings more than its answers name, before it goes on
/// record. `clone` has every commit of the PRs.
///
/// # Errors
/// Says what no answer names, and what can't be read.
pub fn hold_to_answers(clone: &Path, push: &Push) -> Result<(), String> {
    in_git(|| {
        for change in push.changes.iter().filter(|it| !it.equivalent) {
            let mut now = push.repairs.revisions.iter();
            let to = now.find(|it| it.of == change.change.pr);
            let commits = of_clone(clone, to.ok_or("a PR has no revision")?)?;
            if let Some(why) = unnamed(&commits, push, change)? {
                return Err(why);
            }
        }
        Ok(())
    })
}

/// The commits of `clone`, for the PR at `to`.
fn of_clone(clone: &Path, to: &Revision) -> Result<Clone, String> {
    Ok(Clone {
        git: LocalGit::open(clone)?,
        dir: clone.to_path_buf(),
        target: to.base.to_string(),
        bare: None,
    })
}

/// A block goes to the step's owner: its next request names a file with the
/// reason.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn owe(run: &Run, step: &str, head: &str, why: &str) -> Result<(), String> {
    let dir = run.step_dir(step)?;
    let text = format!("# Why {step} can't land\n\nno review of {head}: {why}\n");
    let file = dir.join(format!(
        "not-accounted-{}.md",
        &Digest::of(&text).as_str()[..12]
    ));
    write_atomic(&file, &text)?;
    let due = Due {
        head: is_full_sha(head).then(|| head.to_owned()),
        ..Due::new(Owed::Repair, vec![file.display().to_string()])
    };
    one_owner::owe(&dir, &due)
}

/// Finds the demanded checks of the step in a directory at its PRs' revisions.
#[cfg(test)]
pub(super) type FindDemands = Arc<dyn Fn(&Stands<'_>) -> Result<Demands, String>>;

/// Opens the commits of a PR.
pub(super) type OpenCommits =
    Arc<dyn Fn(&ObjectSource) -> Result<Box<dyn Commits>, String> + Send + Sync>;

/// The commits of the PR that `source` is of, fetched from its project.
pub(super) fn fetched(source: &ObjectSource) -> Result<Box<dyn Commits>, String> {
    let bare = Bare::fetch(source)?;
    Ok(Box::new(Clone {
        git: LocalGit::open(bare.dir())?,
        dir: bare.dir().to_path_buf(),
        target: bare.target(source)?,
        bare: Some(bare),
    }))
}

#[cfg(not(test))]
fn opener() -> OpenCommits {
    Arc::new(fetched)
}

#[cfg(test)]
fn opener() -> OpenCommits {
    TEST_COMMITS.with_borrow(|own| own.clone().unwrap_or_else(|| Arc::new(fetched)))
}

#[cfg(test)]
thread_local! {
    /// The demanded checks of a test's step; without any the gate asks for none.
    pub(super) static TEST_DEMANDS: std::cell::RefCell<Option<FindDemands>> =
        const { std::cell::RefCell::new(None) };
    /// What a test's PRs have for commits.
    pub(super) static TEST_COMMITS: std::cell::RefCell<Option<OpenCommits>> =
        const { std::cell::RefCell::new(None) };
}

/// [`Commits`] in a clone: the owner's, or a bare one that fetches a commit it
/// doesn't hold.
struct Clone {
    git: LocalGit,
    dir: PathBuf,
    target: String,
    bare: Option<Bare>,
}

impl Clone {
    fn need(&self, commit: &str) -> Result<(), String> {
        match &self.bare {
            Some(bare) if bare.read(commit).is_none() => Err(format!("{commit} can't be read")),
            _ => Ok(()),
        }
    }
}

impl Commits for Clone {
    fn touched(&self, before: &Revision, now: &Revision) -> Result<Option<Touched>, String> {
        for it in [before, now] {
            self.need(it.head.as_str())?;
            self.need(it.base.as_str())?;
        }
        let runner = programs::programs();
        let clone = ReviewClone::new(&self.dir, &runner);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(touched(&clone, before, now))
    }

    fn holds(&self, commit: &str) -> bool {
        if let Some(bare) = &self.bare {
            return bare.read(commit).is_some();
        }
        let runner = programs::programs();
        let own = ReviewClone::new(&self.dir, &runner).repository();
        let commit = GitRevision::new(format!("{commit}^{{commit}}"));
        own.is_ok_and(|own| own.resolve_revision(&commit).is_ok())
    }

    fn revision(&self, pr: &str, head: &str) -> Result<Revision, String> {
        self.need(head)?;
        Ok(Revision {
            of: pr.to_owned(),
            base: Commit::new(&self.git.merge_base(&self.target, head)?)?,
            head: Commit::new(head)?,
        })
    }

    fn stands_on(&self, base: &str, head: &str, others: &[&str]) -> Result<bool, String> {
        self.need(base)?;
        self.need(head)?;
        if !self.git.is_ancestor(base, head)? {
            return Ok(false);
        }
        if self.git.is_ancestor(base, &self.target)? {
            return Ok(true);
        }
        for other in others {
            self.need(other)?;
            if self.git.is_ancestor(base, other)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn made(&self, before: &str, now: &Revision) -> Result<Vec<String>, String> {
        for it in [before, now.base.as_str(), now.head.as_str()] {
            self.need(it)?;
        }
        let runner = programs::programs();
        let clone = ReviewClone::new(&self.dir, &runner);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(clone.made(now.base.as_str(), before, now.head.as_str()))
    }

    fn same(&self, before: &str, head: &str) -> Result<bool, String> {
        self.need(before)?;
        self.need(head)?;
        // Two without any common commit are of two projects, and no change is in both.
        Ok(self.git.are_related(before, head)?
            && same::judge(&self.git, &self.target, before, head)? == same::Verdict::Same)
    }

    fn conflict(&self, head: &str, with: Option<&str>) -> Result<Option<String>, String> {
        self.need(head)?;
        let with = with.unwrap_or(&self.target);
        self.need(with)?;
        if !self.git.is_ancestor(with, &self.target)? {
            return Ok(None);
        }
        Ok((self.git.replay(head, with)?.is_none()).then(|| with.to_owned()))
    }
}
