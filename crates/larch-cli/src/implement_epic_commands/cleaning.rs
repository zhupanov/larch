//! Deleting a merged step's clones and their build output.
//!
//! Every worker of a step clones into a directory `brief` or `clone` makes
//! under the step's `clones/` directory. Once the step is merged, `clean` deletes each
//! entry of `steps/<step>/clones/` in this run and in every earlier session's
//! run of the same epic beside it (the run's scratch roots), and keeps the
//! step's records. It follows no symlink, deletes no clone that a running
//! process works in, and `checkpoint` retries what is left.
//!
//! While the step is open, only the build output of a clone whose agent has
//! ended goes (#9467): `fixer-check` and `checkpoint` free a fixer's once its
//! hand-back was taken in, and `checkpoint` an owner's once it handed back or
//! was replaced. The clone itself stays. In this run an owner's build output
//! waits while a successor may go on in the clone: it goes only once the
//! newest owner handed back anything but `more`.

use super::{
    CleanArgs, Outcome, Run, Verb,
    attempts::newest_landing,
    binding::with_forge,
    clone::{Git, changed_names, failed, git_ref},
    fixing, replying, reviewing, round_inputs,
};
use larch_adapters::{
    GitLsRemoteTarget, GitRemote, GixRepository, LsRemoteRequest, NoopProcessObserver,
    TokioProcessRunner, probe_working_directories, runtime::Cancellation,
};
use larch_core::{
    ObjectId, ReferenceTarget, RepositoryError, RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        elsewhere,
        forge::{ChangeRequest, ChangeState, RunForge},
        handback::{Verdict, v2::parse_owner_v2},
        identity::step_prs,
        inputs, is_token,
        table::{Step, StepState, is_sha},
    },
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The directory under a step directory that holds its workers' clones.
pub const CLONES: &str = "clones";

/// The step directory's `clones/`, made when it is not there.
///
/// # Errors
/// Names one that could not be made, and refuses a symlink: a clone made
/// through it would lie outside the run.
pub fn clones_dir(step_dir: &Path) -> Result<PathBuf, String> {
    let clones = step_dir.join(CLONES);
    fs::create_dir_all(&clones).map_err(|error| format!("{}: {error}", clones.display()))?;
    if fs::symlink_metadata(&clones).is_ok_and(|meta| meta.file_type().is_dir()) {
        Ok(clones)
    } else {
        Err(format!("{} is no directory of the run", clones.display()))
    }
}

/// Make a new empty clone directory for a worker: `clones/<word>-<n>`, with
/// the first `n` not taken.
///
/// # Errors
/// Names the directory that could not be made.
pub fn new_clone_dir(step_dir: &Path, word: &str) -> Result<PathBuf, String> {
    let parent = clones_dir(step_dir)?;
    for number in 1_u32.. {
        let path = parent.join(format!("{word}-{number}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    Err(format!("{}: no free clone name", parent.display()))
}

/// The run directories that may hold this step's clones: this run and every
/// directory beside it whose `epic` file names the same epic.
pub(super) fn scratch_roots(run: &Run) -> Vec<PathBuf> {
    let epic = run.epic();
    let own = fs::canonicalize(&run.dir).unwrap_or_else(|_| run.dir.clone());
    let mut roots = vec![run.dir.clone()];
    if let Some(parent) = run.dir.parent()
        && let Ok(entries) = fs::read_dir(parent)
    {
        let mut siblings: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|path| fs::canonicalize(path).is_ok_and(|real| real != own))
            .filter(|path| {
                fs::read_to_string(path.join("epic")).is_ok_and(|text| text.trim() == epic)
            })
            .collect();
        siblings.sort();
        roots.extend(siblings);
    }
    roots
}

/// What to delete, and the lines saying why a place was kept.
#[derive(Default)]
struct Found {
    entries: Vec<Entry>,
    kept: Vec<String>,
}

/// A path to delete, and the clone it is or is in: a process working anywhere
/// in the clone keeps it.
struct Entry {
    clone: PathBuf,
    path: PathBuf,
}

/// The entries of the step's clone directory under one scratch root, by name;
/// none without one. The helper never leaves the run's scratch roots.
///
/// # Errors
/// The `kept` line of a directory on the way that is a symlink or no
/// directory, or that cannot be read.
fn clones_under(root: &Path, step: &str) -> Result<Vec<PathBuf>, String> {
    let mut path = root.to_path_buf();
    for part in ["steps", step, CLONES] {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "kept {} not a directory of the run",
                    path.display()
                ));
            }
            Err(_) => return Ok(Vec::new()),
        }
    }
    let entries =
        fs::read_dir(&path).map_err(|error| format!("kept {} {error}", path.display()))?;
    let mut names: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    names.sort();
    Ok(names)
}

/// The step's clones under every scratch root, each to delete whole.
fn find(run: &Run, step: &str) -> Found {
    let mut found = Found::default();
    for root in scratch_roots(run) {
        match clones_under(&root, step) {
            Ok(clones) => found.entries.extend(clones.into_iter().map(|clone| Entry {
                path: clone.clone(),
                clone,
            })),
            Err(kept) => found.kept.push(kept),
        }
    }
    found
}

/// The files cargo writes at the top of a `target` directory it builds in.
const CARGO_MARKS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

/// Whether the directory at `target` has one of cargo's marks.
fn cargo_marked(target: &Path) -> bool {
    let kind = |path: &Path| fs::symlink_metadata(path).map(|meta| meta.file_type());
    kind(target).is_ok_and(|kind| kind.is_dir())
        && CARGO_MARKS
            .iter()
            .any(|mark| kind(&target.join(mark)).is_ok_and(|kind| kind.is_file()))
}

/// The clone's build output: its own `target` directory, when cargo marked it
/// and git tracks nothing in it. A symlink is none, nor is a `target` that
/// something else made, nor one in a clone git cannot read.
fn build_output(clone: PathBuf) -> Option<Entry> {
    let is_dir = fs::symlink_metadata(&clone).is_ok_and(|meta| meta.file_type().is_dir());
    let path = clone.join("target");
    let untracked = || {
        GixRepository::open_ignoring_environment(&clone)
            .and_then(|repository| repository.tracked_paths())
            .is_ok_and(|paths| {
                // A file system may fold case: `Target/` is `target/` there.
                !paths.iter().any(|path| {
                    path.as_bytes()
                        .split(|byte| *byte == b'/')
                        .next()
                        .is_some_and(|top| top.eq_ignore_ascii_case(b"target"))
                })
            })
    };
    (is_dir && cargo_marked(&path) && untracked()).then_some(Entry { clone, path })
}

/// The build output of an open step's clones whose agent has ended, in this
/// run and each earlier session's: a fixer's whose hand-back was taken in,
/// and that of an owner that has handed back or was replaced, its fixers'
/// with it unless one may still run. An owner's clone in this run waits for a
/// successor, which goes on in it, until an owner hands back anything but
/// `more`. A line says why each other one stays, except one of the owner this
/// run lists as at work.
fn find_ended(run: &Run, step: &str) -> Found {
    let mut found = Found::default();
    let at_work = run.lists().running.iter().any(|name| name == step);
    let dir_of = |root: &Path| root.join("steps").join(step);
    // A place a symlink leads out of tells nothing about the epic's owners.
    let mut places = Vec::new();
    for root in scratch_roots(run) {
        match clones_under(&root, step) {
            Ok(clones) => places.push((root, clones)),
            Err(kept) => found.kept.push(kept),
        }
    }
    // A successor is briefed only once its predecessor has ended, so a clone
    // made before the newest owner's brief is a replaced owner's.
    let newest = places
        .iter()
        .filter_map(|(root, _)| replying::newest_owner(&dir_of(root), step).ok())
        .map(|(_, brief)| brief)
        .max();
    for (root, clones) in places {
        let dir = dir_of(&root);
        let handed_back = replying::handed_back(&dir, step);
        // A hand-back out of form ends no step.
        let last_owner = handed_back
            && fs::read_to_string(dir.join("handback.md")).is_ok_and(|text| {
                parse_owner_v2(&text, step)
                    .is_ok_and(|handback| handback.owner.verdict != Verdict::More)
            });
        let goes_on = root == run.dir && !last_owner;
        let open_fixer = !replying::open_fixers(&dir, step).is_ok_and(|open| open.is_empty());
        let ended_fixers = fixing::ended_clones(&dir);
        for build in clones.into_iter().filter_map(build_output) {
            // Where no creation time is kept, the later last change serves.
            let made = fs::symlink_metadata(&build.clone)
                .and_then(|meta| meta.created().or_else(|_| meta.modified()));
            let owner_ended =
                handed_back || newest.is_some_and(|newest| made.is_ok_and(|made| made < newest));
            // A step named `fix` has both named alike: read as its owner's.
            let fixer_clone = step != "fix" && fixing::is_fixer_clone(&build.clone);
            let who = if ended_fixers.contains(&build.clone) {
                None
            } else if !owner_ended {
                Some("its owner")
            } else if goes_on && !fixer_clone {
                Some("a successor")
            } else if open_fixer {
                // In a clone of its own, or in its owner's.
                Some("a fixer")
            } else {
                None
            };
            match who {
                None => found.entries.push(build),
                Some("its owner" | "a successor") if at_work && root == run.dir => {}
                Some(who) => found.kept.push(format!(
                    "kept {} {who} may be at work",
                    build.path.display()
                )),
            }
        }
    }
    found
}

/// The bytes of a tree, counting no symlink's target.
fn tree_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.file_type().is_dir() {
        return meta.len();
    }
    fs::read_dir(path).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| tree_bytes(&entry.path()))
            .sum()
    })
}

/// Why a directory with no `.git` that can be read is kept: it holds anything
/// but build output cargo marked. `None` for one that doesn't.
fn unknown_work(clone: &Path) -> Option<String> {
    let names: Result<Vec<_>, _> = fs::read_dir(clone).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    });
    match names {
        Ok(names) if names.iter().all(|name| name == "target") => (!names.is_empty()
            && !cargo_marked(&clone.join("target")))
        .then(|| "a `target` cargo did not mark, and no `.git`".to_owned()),
        Ok(_) => Some("files and no `.git` that can be read".to_owned()),
        Err(error) => Some(format!("it can't be read: {error}")),
    }
}

/// Whether one of `saved` holds the commit `tip`.
fn held(
    repository: &GixRepository,
    tip: &ObjectId,
    saved: &[ObjectId],
) -> Result<bool, RepositoryError> {
    if saved.contains(tip) {
        return Ok(true);
    }
    for other in saved {
        if repository.is_ancestor(tip, other)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a clone names that none of its saved tips holds yet: HEAD and its
/// branches, and the tags whose commit is no saved tip, each with its own
/// object, which an annotated tag has beside its commit's.
#[derive(Default)]
struct OpenTips {
    saved: Vec<ObjectId>,
    /// Name and commit.
    tips: Vec<(String, ObjectId)>,
    /// Name, object and commit.
    tags: Vec<(String, ObjectId, ObjectId)>,
}

/// Whether something may be at `path`: only its absence, told for sure, is none.
fn may_exist(path: &Path) -> bool {
    fs::symlink_metadata(path).map_or_else(
        |error| {
            !matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            )
        },
        |_| true,
    )
}

/// Whether the clone holds a change not committed. Git itself compares the
/// tracked files with the index (#9973): the typed read refuses to where an
/// attribute converts line endings, an encoding or a keyword, or a filter
/// applies. No such conversion touches the staged and the untracked files,
/// which that read tells. Both look at this clone alone, whatever the caller's
/// `GIT_*` variables name.
///
/// # Errors
/// That git can't tell, as for a file there that is marked assume-unchanged or
/// skip-worktree: git compares none.
async fn uncommitted(clone: &Path) -> Result<bool, String> {
    let status = GixRepository::open_ignoring_environment(clone)
        .and_then(|repository| repository.local_status(&StatusOptions::default()))
        .map_err(|error| unread(&error))?;
    if !(status.tree_to_index.is_empty()
        && status.untracked.is_empty()
        && status.unmerged.is_empty())
    {
        return Ok(true);
    }
    if let Some(entry) = status.tracked.iter().find(|entry| {
        (entry.flags.assume_valid || entry.flags.skip_worktree)
            && may_exist(&clone.join(OsStr::from_bytes(entry.path.as_bytes())))
    }) {
        // A file name may hold line breaks, and each printed line is read as one.
        return Err(format!(
            "a file marked assume-unchanged or skip-worktree, where git shows no change: {}",
            String::from_utf8_lossy(entry.path.as_bytes()).escape_debug()
        ));
    }
    let git = Git::new(clone);
    let changed = git
        .cli()?
        .exact_diff(changed_names(), &git.cancellation)
        .await
        .map_err(|error| unread(&failed("compare its files with its index", &error)))?;
    Ok(!changed.output().stdout().is_empty())
}

/// The first look at the clone at `clone` for work found nowhere else (#9788):
/// a change not committed. It leaves the commits on none of the remote branches
/// as last fetched nor under a head in `pushed`, which a tag of the remote's
/// may hold. An entry that is no directory, a symlink among them, is no clone,
/// and what it leads to is not looked at.
///
/// # Errors
/// Why the clone is kept: what it holds, or that git can't tell.
async fn unsaved(clone: &Path, pushed: &[String]) -> Result<OpenTips, String> {
    if !fs::symlink_metadata(clone).is_ok_and(|meta| meta.file_type().is_dir()) {
        return Ok(OpenTips::default());
    }
    if fs::symlink_metadata(clone.join(".git")).is_err() {
        return unknown_work(clone).map_or_else(|| Ok(OpenTips::default()), Err);
    }
    if uncommitted(clone).await? {
        return Err("uncommitted changes".to_owned());
    }
    let read = || -> Result<OpenTips, RepositoryError> {
        let repository = GixRepository::open_ignoring_environment(clone)?;
        let references = repository.references()?;
        let resolve = |name: &[u8]| repository.resolve_revision(&Revision::new(name));
        let commit = |name: &[u8]| resolve(&[name, b"^{commit}"].concat());
        // A remote's HEAD can name a branch that is gone; a head the clone
        // never fetched shows nothing.
        let mut saved: Vec<ObjectId> = references
            .iter()
            .map(|reference| reference.name.as_bytes())
            .filter(|name| name.starts_with(b"refs/remotes/"))
            .filter_map(|name| resolve(name).ok())
            .collect();
        saved.extend(
            pushed
                .iter()
                .filter_map(|head| commit(head.as_bytes()).ok()),
        );
        let (mut tips, mut tags) = (Vec::new(), Vec::new());
        for reference in &references {
            let name = reference.name.as_bytes();
            let shown = String::from_utf8_lossy(name).into_owned();
            if name.starts_with(b"refs/tags/") {
                let object = match &reference.target {
                    ReferenceTarget::Object(id) => id.clone(),
                    ReferenceTarget::Symbolic(_) => resolve(name)?,
                };
                match commit(name) {
                    Ok(tip) if saved.contains(&tip) => {}
                    Ok(tip) => tags.push((shown, object, tip)),
                    // One of a tree or a file holds no commit.
                    Err(_) if repository.object(&object)?.is_some() => {}
                    Err(error) => return Err(error),
                }
            } else if !name.starts_with(b"refs/remotes/") {
                tips.push((shown, resolve(name)?));
            }
        }
        // An empty repository has a HEAD that names no commit.
        match resolve(b"HEAD") {
            Ok(head) => tips.push(("HEAD".to_owned(), head)),
            Err(_) if references.is_empty() => {}
            Err(error) => return Err(error),
        }
        let mut open = Vec::new();
        for (name, tip) in tips {
            if !held(&repository, &tip, &saved)? {
                open.push((name, tip));
            }
        }
        Ok(OpenTips {
            saved,
            tips: open,
            tags,
        })
    };
    read().map_err(|error| unread(&error))
}

fn unread(error: &impl std::fmt::Display) -> String {
    format!("its git state can't be read: {error}")
}

/// Every `<object>\t<tag>` of the clone's remotes as they are now: a clone
/// takes the remote's tags off its branches too, and nothing in it tells them
/// from its own.
async fn remote_tags(clone: &Path) -> Result<BTreeSet<String>, String> {
    let remotes = GixRepository::open_ignoring_environment(clone)
        .and_then(|repository| repository.remotes())
        .map_err(|error| error.to_string())?;
    let git = Git::new(clone);
    let mut tags = BTreeSet::new();
    for remote in remotes {
        let name = String::from_utf8_lossy(&remote.name).into_owned();
        let request = LsRemoteRequest {
            remote: GitLsRemoteTarget::Configured(
                GitRemote::new(&name).map_err(|error| error.to_string())?,
            ),
            patterns: vec![git_ref("refs/tags/*")?],
            heads: false,
            exit_code: false,
        };
        let listed = git
            .cli()?
            .ls_remote(request, &git.cancellation)
            .await
            .map_err(|error| failed(&format!("list the tags of {name}"), &error))?;
        let listed = String::from_utf8_lossy(listed.output().stdout()).into_owned();
        tags.extend(listed.lines().map(str::to_owned));
    }
    Ok(tags)
}

/// Why the clone at `clone` is kept: work found nowhere else ([`unsaved`]). A
/// commit under a tag that a remote has too is not the clone's own.
async fn own_work(clone: &Path, pushed: &[String]) -> Option<String> {
    let mut open = match unsaved(clone, pushed).await {
        Ok(open) if open.tags.is_empty() => {
            let (name, _) = open.tips.first()?;
            return Some(format!("commits not pushed on {name}"));
        }
        Ok(open) => open,
        Err(why) => return Some(why),
    };
    let unlisted = match remote_tags(clone).await {
        Ok(there) => {
            let (theirs, own): (Vec<_>, Vec<_>) = std::mem::take(&mut open.tags)
                .into_iter()
                .partition(|(name, object, _)| {
                    there.contains(&format!("{}\t{name}", object.to_hex()))
                });
            open.tags = own;
            open.saved.extend(theirs.into_iter().map(|(_, _, tip)| tip));
            String::new()
        }
        Err(why) => format!(", and its remotes' tags can't be read: {why}"),
    };
    let first = || -> Result<Option<String>, RepositoryError> {
        let repository = GixRepository::open_ignoring_environment(clone)?;
        let tags = open.tags.iter().map(|(name, _, tip)| (name, tip));
        let tips = open.tips.iter().map(|(name, tip)| (name, tip));
        for (name, tip) in tips.chain(tags) {
            if !held(&repository, tip, &open.saved)? {
                return Ok(Some(format!("commits not pushed on {name}{unlisted}")));
            }
        }
        Ok(None)
    };
    first().unwrap_or_else(|error| Some(unread(&error)))
}

/// Delete the entries, keeping each one whose clone a running process works
/// in. With no list of working directories every entry counts as busy.
fn remove(step: &str, entries: &[Entry], working: Option<&[PathBuf]>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut freed = 0_u64;
    for Entry { clone, path: entry } in entries {
        let real = fs::canonicalize(clone).unwrap_or_else(|_| clone.clone());
        let is_dir = fs::symlink_metadata(entry).is_ok_and(|meta| meta.file_type().is_dir());
        if is_dir {
            match working {
                None => {
                    lines.push(format!("busy {} unknown", entry.display()));
                    continue;
                }
                Some(paths) if paths.iter().any(|path| path.starts_with(&real)) => {
                    lines.push(format!("busy {} process", entry.display()));
                    continue;
                }
                Some(_) => {}
            }
        }
        let bytes = tree_bytes(entry);
        let removed = if is_dir {
            fs::remove_dir_all(entry)
        } else {
            fs::remove_file(entry)
        };
        match removed {
            Ok(()) => {
                freed += bytes;
                lines.push(format!("removed {} {bytes}", entry.display()));
            }
            Err(error) => lines.push(format!("kept {} {error}", entry.display())),
        }
    }
    lines.push(format!("freed {step} {freed}"));
    lines
}

/// Why the merge of one of `changes` is not known to be of the change agreed
/// on at `heads`, those of `prs`, as a landing judges it: `None` when each
/// merged at its agreed head, at one that makes the same change, or at one the
/// operator settled in `note`. A PR with no head there was agreed on nowhere.
async fn another_change(
    forge: &dyn RunForge,
    (prs, heads): (&[String], &[String]),
    note: &str,
    changes: &[ChangeRequest],
) -> Option<String> {
    let step = step_prs(prs, heads);
    for (pr, agreed) in prs.iter().zip(heads).filter(|(_, at)| is_sha(at)) {
        let Some(change) = changes.iter().find(|change| change.reference == *pr) else {
            continue;
        };
        let merge = (pr.as_str(), agreed.as_str(), change.head.as_str());
        let why = elsewhere::unresolved(forge, &step, note, merge).await;
        if why.is_some() {
            return why;
        }
    }
    None
}

/// The merged PRs `changes` and the head each was agreed on at: the row's.
/// Until a hand-back records what an owner landed, `row` may have a
/// predecessor's heads, or none: those of the step's newest landing count in
/// their place once it merged these very PRs (#9973).
///
/// # Errors
/// Once a landing of this run was tried, names a PR with an agreed head in
/// neither: nothing shows that what merged is what was agreed on.
fn agreed_heads(
    run: &Run,
    row: &Step,
    changes: &[ChangeRequest],
) -> Result<(Vec<String>, Vec<String>), String> {
    let recorded = (row.mr.clone(), row.head.clone());
    if row.state.is_landed() {
        return Ok(recorded);
    }
    let Some(landing) = newest_landing(run, &row.name)? else {
        return Ok(recorded);
    };
    let merged: BTreeSet<&String> = changes.iter().map(|change| &change.reference).collect();
    let agreed = if landing.end.as_ref().is_some_and(|end| end.merged)
        && landing.prs.iter().collect::<BTreeSet<_>>() == merged
    {
        (landing.prs, landing.heads)
    } else {
        recorded
    };
    let has_head = |change: &&ChangeRequest| {
        let mut pairs = agreed.0.iter().zip(&agreed.1);
        pairs.any(|(pr, head)| *pr == change.reference && is_sha(head))
    };
    if let Some(change) = changes.iter().find(|change| !has_head(change)) {
        return Err(format!(
            "{} merged at {}, and neither the step's newest landing nor its row has an agreed head for it",
            change.reference, change.head
        ));
    }
    Ok(agreed)
}

/// The heads of the PRs of `row`, once the forge shows each of them merged now
/// (#9788), as the change agreed on. The PRs are the step's complete set, else
/// the `given` ones when each is shown to be the step's. A step done with no
/// PR recorded or given has none.
///
/// # Errors
/// Why its clones may not go.
async fn merged_heads(
    forge: &dyn RunForge,
    run: &Run,
    row: &Step,
    given: &[String],
) -> Result<Vec<String>, String> {
    let name = &row.name;
    if let Some(merge) = elsewhere::open(&row.note) {
        return Err(format!(
            "{} is still to be settled",
            elsewhere::merged_at(&merge.pr, &merge.head, &merge.agreed)
        ));
    }
    let dir = run.step_dir(name)?;
    let files = round_inputs::verified(forge, run, name, &dir, given).await?;
    let mut prs = round_inputs::complete(forge, run, name, &dir, &files).await?;
    let recorded = !prs.is_empty();
    let set: BTreeSet<&String> = given.iter().collect();
    if set.len() != given.len() {
        return Err(format!("--prs {} names a PR twice", given.join(",")));
    }
    if recorded && !given.is_empty() && set != prs.iter().collect() {
        return Err(format!(
            "--prs {} are not the step's PRs, {}",
            given.join(","),
            prs.join(",")
        ));
    }
    if !recorded {
        prs = given.to_vec();
    }
    if prs.is_empty() {
        if row.state == StepState::Done && round_inputs::known(run, name, &files)?.is_empty() {
            return Ok(Vec::new());
        }
        return Err(format!("`{name}` is {} with no PR", row.state));
    }
    let (changes, _) = reviewing::current(forge, &prs).await?;
    for change in &changes {
        if !recorded
            && let Some(why) = round_inputs::foreign(forge, run, name, &dir, &files, change).await?
        {
            return Err(why);
        }
        if change.state != ChangeState::Merged {
            return Err(format!(
                "`{name}` is {}: {} is not merged",
                row.state, change.reference
            ));
        }
    }
    let (agreed_prs, agreed) = agreed_heads(run, row, &changes)?;
    if let Some(why) = another_change(forge, (&agreed_prs, &agreed), &row.note, &changes).await {
        return Err(why);
    }
    let reviewed = inputs::records(name, &files).flat_map(|record| record.heads());
    let merged = changes.into_iter().map(|change| change.head);
    Ok(merged
        .chain(row.head.clone())
        .chain(agreed)
        .chain(reviewed)
        .collect())
}

/// Delete one landed step's clones, once the forge shows its PRs merged
/// ([`merged_heads`]), which are the `given` ones if any; a clone with work of
/// its own is kept ([`own_work`]). The last line is `freed <step> <bytes>`.
///
/// # Errors
/// Refuses an unsafe step name.
pub async fn clean_step(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    given: &[String],
) -> Result<Vec<String>, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    if let Err(why) =
        super::recovering::refuse(run, step).and_then(|()| super::unfinished::refuse(run, step))
    {
        return Ok(vec![format!("kept {step} {why}")]);
    }
    let found = find(run, step);
    if found.entries.is_empty() {
        return Ok(delete(run, step, found).await);
    }
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    match merged_heads(forge, run, row, given).await {
        Ok(heads) => Ok(delete_saved(run, step, found, &heads).await),
        Err(why) => Ok(vec![format!("kept {step} {why}")]),
    }
}

/// [`delete`] what holds no work of its own.
async fn delete_saved(run: &Run, step: &str, found: Found, heads: &[String]) -> Vec<String> {
    let mut idle = Found {
        kept: found.kept,
        ..Found::default()
    };
    for entry in found.entries {
        match own_work(&entry.clone, heads).await {
            Some(why) => idle
                .kept
                .push(format!("kept {} {why}", entry.path.display())),
            None => idle.entries.push(entry),
        }
    }
    delete(run, step, idle).await
}

/// Free the build output of an open step's clones whose agent has ended
/// (`checkpoint`). The last line is `freed <step> <bytes>`.
///
/// # Errors
/// Refuses an unsafe step name.
pub async fn free_ended(run: &Run, step: &str) -> Result<Vec<String>, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    if let Err(why) =
        super::recovering::refuse(run, step).and_then(|()| super::unfinished::refuse(run, step))
    {
        return Ok(vec![format!("kept {step} {why}")]);
    }
    Ok(delete(run, step, find_ended(run, step)).await)
}

/// Free the build output of the clones of this run's fixers of `step` whose
/// hand-back was taken in (`fixer-check`). No line without any.
///
/// # Errors
/// Names the runtime that could not start.
pub fn free_fixers(run: &Run, step: &str) -> Result<Vec<String>, String> {
    let fixers = fixing::ended_clones(&run.step_dir(step)?);
    let mut found = Found::default();
    match clones_under(&run.dir, step) {
        Ok(clones) => found.entries.extend(
            clones
                .into_iter()
                .filter(|clone| fixers.contains(clone))
                .filter_map(build_output),
        ),
        Err(kept) => found.kept.push(kept),
    }
    if found.entries.is_empty() && found.kept.is_empty() {
        return Ok(Vec::new());
    }
    Ok(larch_adapters::runtime::LarchRuntime::new()
        .map_err(|error| error.to_string())?
        .block_on(delete(run, step, found)))
}

/// Delete what was found, keeping what a running process works in. The last
/// line is `freed <step> <bytes>`.
async fn delete(run: &Run, step: &str, found: Found) -> Vec<String> {
    let working = if found.entries.is_empty() {
        Some(Vec::new())
    } else {
        let runner = TokioProcessRunner::new(Arc::new(NoopProcessObserver));
        probe_working_directories(&runner, &run.dir, &Cancellation::new()).await
    };
    let mut lines = found.kept;
    lines.extend(remove(step, &found.entries, working.as_deref()));
    lines
}

/// The `clean` verb: refuse a step that is not merged, then delete its clones.
///
/// # Errors
/// Refuses an unknown step, or one that is neither landed nor merged on the forge.
pub fn clean(args: &CleanArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let step = run
        .table()?
        .get(&args.step)
        .cloned()
        .ok_or_else(|| format!("no step `{}`", args.step))?;
    with_forge(&run.epic(), async |forge, _| {
        if !step.state.is_landed() {
            // An owner that lands its own step cleans before its hand-back
            // moves the table.
            let heads = merged_heads(forge, &run, &step, &args.prs).await?;
            if let Err(why) = super::recovering::refuse(&run, &step.name)
                .and_then(|()| super::unfinished::refuse(&run, &step.name))
            {
                return Ok(Outcome::ok(vec![format!("kept {} {why}", step.name)]));
            }
            let found = find(&run, &step.name);
            let lines = delete_saved(&run, &step.name, found, &heads).await;
            return Ok(Outcome::ok(lines));
        }
        clean_step(forge, &run, &step.name, &args.prs)
            .await
            .map(Outcome::ok)
    })
}
