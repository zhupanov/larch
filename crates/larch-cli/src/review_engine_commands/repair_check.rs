//! One reviewer's check of a round's repairs (#9830): what it reads, and its
//! call by [`drive`].

use super::{
    driving::{Ended, Launcher, Ledger, Out, Work, asked as begun, drive, ended_as, text},
    keeping::restored,
};
use crate::implement_epic_commands::review_cli::ReviewClone;
use larch_adapters::GixRepository;
use larch_core::{
    ObjectId, RepositoryRead as _, Revision as GitRevision,
    implement_epic::staging::listed_paths,
    review_engine::{
        call::{CallId, Duty},
        checked::{Checked, read_answer},
        confirmed::{Demands, own},
        conversation::{ATTEMPTS, Launched, RunsOn},
        material::{Material, Origin, PrChange, Push, files, revisions},
        record::RecordRef,
        subject::{Commit, Digest, Revision},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// What is to be checked, by whom and where.
pub struct Asked<'a> {
    /// The directory of the reviewer's conversation.
    pub dir: &'a Path,
    /// The check's first attempt.
    pub call: &'a CallId,
    /// As in [`Work::runs_on`].
    pub runs_on: Result<&'a RunsOn, &'a Out>,
    pub material: &'a Material<'a>,
    /// The record of the material's repairs.
    pub repairs: &'a RecordRef,
    /// That of what their author disputes of a check, and the part of the work that the
    /// check was. Another machine knows that of the records alone.
    pub dispute: Option<(&'a RecordRef, u32)>,
    /// As in [`Work::holds`].
    pub holds: &'a dyn Fn(&str) -> Result<bool, String>,
    /// As in [`Work::ledger`].
    pub ledger: Ledger<'a>,
    /// The launch to count as lost, as in [`Work::lost`].
    pub lost: Option<&'a Launched>,
    /// What the reviewer is asked beside its check.
    pub demands: Option<&'a Demands>,
}

/// What a check is bound to: another set of repairs or commits is another
/// round's.
#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct Bound {
    repairs: RecordRef,
    revisions: Vec<Revision>,
    /// Of the claims that it is told not to raise again.
    known: Digest,
    /// What the author disputes of its last answer.
    dispute: Option<RecordRef>,
}

/// Have the repairs checked, as [`drive`] does it.
///
/// # Errors
/// As [`drive`], and a call that is no check.
pub fn check(asked: &Asked<'_>, launch: &mut Launcher<'_>) -> Result<Ended<Checked>, String> {
    if asked.call.duty != Duty::Check {
        return Err(format!("{} is no check", asked.call));
    }
    let revisions = revisions(asked.material.changes);
    let json = |error: serde_json::Error| error.to_string();
    let before = serde_json::to_string(asked.material.before).map_err(json)?;
    let disputed = asked.dispute.map(|(it, _)| it.clone());
    let now = Bound {
        repairs: asked.repairs.clone(),
        revisions: revisions.clone(),
        known: Digest::of(&before),
        dispute: disputed.clone(),
    };
    let bound = serde_json::to_string_pretty(&now).map_err(json)?;
    let mut call = asked.call.clone();
    if let Some((_, part)) = asked.dispute {
        call.part = part + 1;
    }
    // The same repairs beside another list of claims, or after what their author disputes,
    // are a new part of the work.
    while let Some(was) = text(&asked.dir.join(begun(&call)))? {
        let was = serde_json::from_str::<Bound>(&was);
        let another = |was: &Bound| {
            was.repairs == now.repairs
                && was.revisions == now.revisions
                && (was.known != now.known || was.dispute != now.dispute)
        };
        if !was.as_ref().is_ok_and(another) {
            break;
        }
        call.part += 1;
    }
    let ended = drive(
        &Work {
            dir: asked.dir,
            call: &call,
            runs_on: asked.runs_on,
            bound: &bound,
            files: &|launch, refused| {
                let mut files = files(asked.material, launch, refused);
                if let Some(demands) = asked.demands {
                    demands.join(&mut files);
                }
                files
            },
            read: &|reply| {
                let repairs = (asked.material.repairs, asked.repairs);
                let own = own(asked.demands, &reply.answer);
                let checked = read_answer(&reply.of.call, repairs, &revisions, &own)?;
                let dispute = disputed.clone();
                Ok(Checked { dispute, ..checked })
            },
            lost: asked.lost,
            holds: asked.holds,
            most: ATTEMPTS,
            ledger: asked.ledger,
            restored: &|of| {
                let Some(checked) = restored::<Checked>(asked.dir, &of.call)? else {
                    return Ok(None);
                };
                let is_same = checked.dispute == disputed
                    && (&checked.repairs, &checked.revisions) == (asked.repairs, &revisions);
                if is_same {
                    Ok(Some(checked))
                } else {
                    Err(format!("{of} checked other repairs or commits"))
                }
            },
        },
        launch,
    )?;
    ended_as(asked.dir, (asked.call, &call), ended)
}

/// What changed in one PR since the commit reviewed last, `clone` having every
/// commit. `pushes` are the heads pushed since, the oldest first.
///
/// # Errors
/// A commit the clone doesn't have, a path that is no UTF-8, or a failure of
/// git.
pub async fn since(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
    pushes: &[Commit],
) -> Result<PrChange, String> {
    let mut heads = pushes.to_vec();
    if heads.last() != Some(&now.head) {
        heads.push(now.head.clone());
    }
    let own = |head: &Commit| vec![(now.base.clone(), head.clone())];
    let history = history(clone, (reviewed, now), &heads, (own, Origin::Target))?;
    let (files, undone) = moved(clone, (reviewed, now)).await?;
    let [base, from, to] = [&now.base, &reviewed.head, &now.head].map(Commit::as_str);
    let resolutions = clone.resolutions(base, from, to).await?;
    let mut change = apart(clone, (reviewed, now), history, (files, resolutions)).await?;
    if let Some((merged, paths)) = undone {
        // Between the two heads nothing shows it.
        let paths: Vec<String> = { paths.iter() }
            .map(|path| format!(":(top,literal){path}"))
            .collect();
        let diff = clone.diff(&merged, to, &paths, false).await?;
        change.own.push_str(&String::from_utf8_lossy(&diff));
    }
    Ok(change)
}

/// What an epic landed in a target branch since it was read last.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Ours {
    /// The commit before each landing, and its last.
    pub ranges: Vec<(Commit, Commit)>,
    /// Whether the rest is other people's. Otherwise nobody can tell whose it is.
    pub is_all: bool,
}

/// What changed in a target branch since it was read last, and whose it is.
///
/// # Errors
/// As [`since`].
pub async fn since_landed(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
    ours: &Ours,
) -> Result<PrChange, String> {
    let rest = if ours.is_all {
        Origin::Target
    } else {
        Origin::Unknown
    };
    let mut landed = ours.ranges.clone();
    let repository = clone.repository()?;
    let mut place = BTreeMap::new();
    for (_, last) in &landed {
        let mut before = 0;
        for (_, other) in &landed {
            before += usize::from(
                repository
                    .is_ancestor(&id(&repository, other)?, &id(&repository, last)?)
                    .map_err(|error| format!("cannot compare the commits: {error}"))?,
            );
        }
        place.insert(last.clone(), before);
    }
    landed.sort_by_key(|(_, last)| place.get(last).copied());
    let (mut own, mut theirs) = (BTreeSet::new(), BTreeSet::new());
    let mut resolutions = String::new();
    let mut from = &reviewed.head;
    for (before, last) in &landed {
        theirs.extend(changed(clone, from.as_str(), before.as_str()).await?);
        own.extend(changed(clone, before.as_str(), last.as_str()).await?);
        if ours.is_all {
            let [before, last] = [before, last].map(Commit::as_str);
            resolutions.push_str(&clone.resolutions(before, before, last).await?);
        }
        from = last;
    }
    theirs.extend(changed(clone, from.as_str(), now.head.as_str()).await?);
    if !ours.is_all {
        let [base, from, to] = [&now.base, &reviewed.head, &now.head].map(Commit::as_str);
        resolutions = clone.resolutions(base, from, to).await?;
    }
    let heads = std::slice::from_ref(&now.head);
    let ranges = |_: &Commit| landed.clone();
    let history = history(clone, (reviewed, now), heads, (ranges, rest))?;
    let files = changed(clone, reviewed.head.as_str(), now.head.as_str()).await?;
    let files = files.into_iter().map(|path| {
        let origin = match (own.contains(&path), theirs.contains(&path)) {
            (true, true) => Origin::Both,
            (true, false) => Origin::Own,
            (false, _) => rest,
        };
        (origin, path)
    });
    let files = files.collect();
    apart(clone, (reviewed, now), history, (files, resolutions)).await
}

/// The patches of `files` by whose they are, with the `pushes` and whether the history
/// goes on, and what its `resolutions` are.
async fn apart(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
    (pushes, goes_on): (Vec<Push>, bool),
    (files, resolutions): (Vec<(Origin, String)>, String),
) -> Result<PrChange, String> {
    let (from, to) = (reviewed.head.as_str(), now.head.as_str());
    let of = |is_target: bool| -> Vec<String> {
        let own = (files.iter()).filter(|(origin, _)| (*origin == Origin::Target) == is_target);
        own.map(|(_, path)| format!(":(top,literal){path}"))
            .collect()
    };
    let diff = async |paths: Vec<String>| -> Result<String, String> {
        if paths.is_empty() {
            return Ok(String::new());
        }
        // Without a path it is the whole, however many files that has.
        let every = paths.len() == files.len();
        let paths = if every { Vec::new() } else { paths };
        let diff = clone.diff(from, to, &paths, false).await?;
        Ok(String::from_utf8_lossy(&diff).into_owned())
    };
    let (own, target) = (diff(of(false)).await?, diff(of(true)).await?);
    Ok(PrChange {
        reviewed: reviewed.clone(),
        now: now.clone(),
        goes_on,
        pushes,
        files,
        own,
        target,
        resolutions,
    })
}

/// The files that a PR's head moved in between two revisions, and whose each is. One in
/// which it undid what the target brought is there too, though it is as it was before.
///
/// # Errors
/// As [`since`].
pub async fn moved_files(
    clone: &ReviewClone<'_>,
    revisions: (&Revision, &Revision),
) -> Result<Vec<(Origin, String)>, String> {
    Ok(moved(clone, revisions).await?.0)
}

/// Git's own merge of a PR with its target, and the files in which the PR undid that.
type Undone = (String, Vec<String>);

/// [`moved_files`], and what of them only a comparison with git's own merge shows.
async fn moved(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
) -> Result<(Vec<(Origin, String)>, Option<Undone>), String> {
    let (from, to) = (reviewed.head.as_str(), now.head.as_str());
    let before = changed(clone, reviewed.base.as_str(), from).await?;
    let after = changed(clone, now.base.as_str(), to).await?;
    let theirs = changed(clone, reviewed.base.as_str(), now.base.as_str()).await?;
    let mut all = changed(clone, from, to).await?;
    let mut undone = None;
    if !theirs.is_empty() {
        // Git may have brought what the target changed to another path, which the PR renamed.
        let (merged, _) = clone.merged_plainly(from, now.base.as_str()).await?;
        let differs = changed(clone, &merged, to).await?;
        let paths: Vec<String> = differs.difference(&all).cloned().collect();
        all.extend(paths.iter().cloned());
        undone = (!paths.is_empty()).then_some((merged, paths));
    }
    let files = all.into_iter().map(|path| {
        let origin = if !theirs.contains(&path) {
            Origin::Own
        } else if before.contains(&path) || after.contains(&path) {
            Origin::Both
        } else {
            Origin::Target
        };
        (origin, path)
    });
    Ok((files.collect(), undone))
}

/// Whether a PR's own change is the same at `now` as at `before`, on another
/// commit of the target. That is proven when the head moved in the target's
/// files alone, and the PR changes none of those.
///
/// # Errors
/// As [`since`].
pub async fn equivalent(
    clone: &ReviewClone<'_>,
    (before, now): (&Revision, &Revision),
) -> Result<bool, String> {
    let theirs = changed(clone, before.base.as_str(), now.base.as_str()).await?;
    let moved = changed(clone, before.head.as_str(), now.head.as_str()).await?;
    if !moved.is_subset(&theirs) {
        return Ok(false);
    }
    for it in [before, now] {
        let own = changed(clone, it.base.as_str(), it.head.as_str()).await?;
        if !own.is_disjoint(&theirs) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The files that differ between two commits.
async fn changed(
    clone: &ReviewClone<'_>,
    from: &str,
    to: &str,
) -> Result<BTreeSet<String>, String> {
    if from == to {
        return Ok(BTreeSet::new());
    }
    let list = clone.diff(from, to, &[], true).await?;
    (listed_paths(&list)?.into_iter())
        .map(|path| {
            std::str::from_utf8(path)
                .map(str::to_owned)
                .map_err(|_| format!("the path {} is no UTF-8", String::from_utf8_lossy(path)))
        })
        .collect()
}

fn id(repository: &GixRepository, commit: &Commit) -> Result<ObjectId, String> {
    repository
        .resolve_revision(&GitRevision::new(commit.as_str()))
        .map_err(|error| format!("cannot read {commit} in the clone: {error}"))
}

/// Each push with the commits it added, and whether the reviewed commit is
/// still below the last. `ours` gives the ranges of the change's own commits below a
/// head, and what the other commits are.
fn history(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
    heads: &[Commit],
    (ours, rest): (impl Fn(&Commit) -> Vec<(Commit, Commit)>, Origin),
) -> Result<(Vec<Push>, bool), String> {
    let repository = clone.repository()?;
    let id = |commit: &Commit| id(&repository, commit);
    let past = |from: &Commit, to: &Commit| {
        repository
            .walk_commits_range(&id(from)?, &id(to)?, usize::MAX)
            .map_err(|error| format!("cannot read the commits past {from}: {error}"))
    };
    let mut pushes = Vec::new();
    let mut from = &reviewed.head;
    for head in heads {
        let mut own = BTreeSet::new();
        for (from, to) in ours(head) {
            own.extend(past(&from, &to)?.iter().map(|commit| commit.id.to_hex()));
        }
        let commits = (past(from, head)?.iter().rev())
            .map(|commit| {
                let name = commit.id.to_hex();
                let origin = if own.contains(&name) {
                    Origin::Own
                } else {
                    rest
                };
                let subject = String::from_utf8_lossy(&commit.subject).trim().to_owned();
                Ok((origin, Commit::new(&name)?, subject))
            })
            .collect::<Result<_, String>>()?;
        pushes.push(Push {
            head: head.clone(),
            commits,
        });
        from = head;
    }
    let goes_on = repository
        .is_ancestor(&id(&reviewed.head)?, &id(&now.head)?)
        .map_err(|error| format!("cannot compare the commits: {error}"))?;
    Ok((pushes, goes_on))
}
