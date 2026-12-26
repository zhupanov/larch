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
    CleanArgs, Outcome, Run, Verb, binding::with_forge, fixing, replying, reviewing, round_inputs,
};
use larch_adapters::{
    GixRepository, NoopProcessObserver, TokioProcessRunner, probe_working_directories,
    runtime::Cancellation,
};
use larch_core::{
    ObjectId, RepositoryError, RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        elsewhere,
        forge::{ChangeState, RunForge},
        handback::{Verdict, v2::parse_owner_v2},
        inputs, is_token,
        table::{Step, StepState},
    },
};
use std::{
    fs, io,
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

/// The clone's build output: its own `target` directory, when cargo marked it
/// and git tracks nothing in it. A symlink is none, nor is a `target` that
/// something else made, nor one in a clone git cannot read.
fn build_output(clone: PathBuf) -> Option<Entry> {
    let kind = |path: &Path| fs::symlink_metadata(path).map(|meta| meta.file_type());
    let is_dir = |path: &Path| kind(path).is_ok_and(|kind| kind.is_dir());
    let path = clone.join("target");
    let marked = CARGO_MARKS
        .iter()
        .any(|mark| kind(&path.join(mark)).is_ok_and(|kind| kind.is_file()));
    let untracked = || {
        GixRepository::open(&clone)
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
    (is_dir(&clone) && is_dir(&path) && marked && untracked()).then_some(Entry { clone, path })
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

/// Why the clone at `clone` holds work found nowhere else (#9788): a change not
/// committed, or a commit on none of the remote branches as last fetched nor
/// under a head in `pushed`; or git can't tell. `None` when it holds none, or
/// is no repository.
fn unsaved(clone: &Path, pushed: &[String]) -> Option<String> {
    if fs::symlink_metadata(clone.join(".git")).is_err() {
        return None;
    }
    let read = || -> Result<Option<String>, RepositoryError> {
        let repository = GixRepository::open(clone)?;
        let status = repository.status(&StatusOptions::default())?;
        if !(status.tree_to_index.is_empty()
            && status.index_to_worktree.is_empty()
            && status.untracked.is_empty()
            && status.unmerged.is_empty())
        {
            return Ok(Some("uncommitted changes".to_owned()));
        }
        let names: Vec<Vec<u8>> = repository
            .references()?
            .iter()
            .map(|reference| reference.name.as_bytes().to_vec())
            .collect();
        let resolve = |name: &[u8]| repository.resolve_revision(&Revision::new(name));
        // A remote's HEAD can name a branch that is gone; a head the clone
        // never fetched shows nothing.
        let mut saved: Vec<ObjectId> = names
            .iter()
            .filter(|name| name.starts_with(b"refs/remotes/"))
            .filter_map(|name| resolve(name).ok())
            .collect();
        saved.extend(
            pushed
                .iter()
                .filter_map(|head| resolve(format!("{head}^{{commit}}").as_bytes()).ok()),
        );
        let own = names
            .iter()
            .filter(|name| !name.starts_with(b"refs/remotes/") && !name.starts_with(b"refs/tags/"));
        let mut tips = Vec::new();
        for name in own {
            tips.push((String::from_utf8_lossy(name).into_owned(), resolve(name)?));
        }
        // An empty repository has a HEAD that names no commit.
        match resolve(b"HEAD") {
            Ok(head) => tips.push(("HEAD".to_owned(), head)),
            Err(_) if names.is_empty() => {}
            Err(error) => return Err(error),
        }
        for (name, tip) in tips {
            if saved.contains(&tip) {
                continue;
            }
            let mut held = false;
            for other in &saved {
                held = held || repository.is_ancestor(&tip, other)?;
            }
            if !held {
                return Ok(Some(format!("commits not pushed on {name}")));
            }
        }
        Ok(None)
    };
    read().unwrap_or_else(|error| Some(format!("its git state can't be read: {error}")))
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

/// The heads of the PRs of `row`, once the forge shows each of them merged now
/// (#9788). The PRs are the row's, else those its records name, else the
/// `given` ones when each is shown to be the step's. A step done with no PR
/// has none.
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
    let files = round_inputs::trusted(&dir)?;
    let mut prs: Vec<String> = Vec::new();
    let known = if row.mr.is_empty() && row.state != StepState::Done {
        round_inputs::known(run, name, &files)?
    } else {
        row.mr.clone()
    };
    for pr in known {
        if !prs.contains(&pr) {
            prs.push(pr);
        }
    }
    let same =
        |given: &[String]| given.len() == prs.len() && given.iter().all(|pr| prs.contains(pr));
    if prs.is_empty() {
        if row.state == StepState::Done {
            return Ok(Vec::new());
        }
        prs = given.to_vec();
    } else if !given.is_empty() && !same(given) {
        return Err(format!(
            "--prs {} are not the step's PRs, {}",
            given.join(","),
            prs.join(",")
        ));
    }
    if prs.is_empty() {
        return Err(format!("`{name}` is {} with no PR", row.state));
    }
    let (changes, _) = reviewing::current(forge, &prs).await?;
    round_inputs::associated(forge, run, name, &dir, &files, &changes).await?;
    if let Some(change) = changes
        .iter()
        .find(|change| change.state != ChangeState::Merged)
    {
        return Err(format!(
            "`{name}` is {}: {} is not merged",
            row.state, change.reference
        ));
    }
    let reviewed = inputs::records(name, &files).flat_map(|record| record.heads());
    let merged = changes.into_iter().map(|change| change.head);
    Ok(merged.chain(row.head.clone()).chain(reviewed).collect())
}

/// Delete one landed step's clones, once the forge shows its PRs merged
/// ([`merged_heads`]); a clone with work of its own is kept ([`unsaved`]). The
/// last line is `freed <step> <bytes>`.
///
/// # Errors
/// Refuses an unsafe step name.
pub async fn clean_step(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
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
    match merged_heads(forge, run, row, &[]).await {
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
        match unsaved(&entry.clone, heads) {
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
        clean_step(forge, &run, &step.name).await.map(Outcome::ok)
    })
}
