//! Deleting a merged step's clones and their build output.
//!
//! Every worker of a step clones into a directory `brief` or `clone` makes
//! under the step's `clones/` directory. Once the step is merged, `clean` deletes each
//! entry of `steps/<step>/clones/` in this run and in every earlier session's
//! run of the same epic beside it (the run's scratch roots), and keeps the
//! step's records. It follows no symlink, deletes no clone that a running
//! process works in, and `checkpoint` retries what is left.

use super::{CleanArgs, Outcome, Run, Verb, binding::with_forge};
use larch_adapters::{
    NoopProcessObserver, TokioProcessRunner, probe_working_directories, runtime::Cancellation,
};
use larch_core::implement_epic::{forge::ChangeState, is_token};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The directory under a step directory that holds its workers' clones.
pub const CLONES: &str = "clones";

/// Make a new empty clone directory for a worker: `clones/<word>-<n>`, with
/// the first `n` not taken.
///
/// # Errors
/// Names the directory that could not be made.
pub fn new_clone_dir(step_dir: &Path, word: &str) -> Result<PathBuf, String> {
    let parent = step_dir.join(CLONES);
    fs::create_dir_all(&parent).map_err(|error| format!("{}: {error}", parent.display()))?;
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
fn scratch_roots(run: &Run) -> Vec<PathBuf> {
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

/// A clone entry to delete, or a line saying why a place was kept.
struct Found {
    entries: Vec<PathBuf>,
    kept: Vec<String>,
}

/// List the entries of the step's clone directories. A directory on the way
/// that is a symlink, or no directory, is kept and reported: the helper never
/// leaves the run's scratch roots.
fn find(run: &Run, step: &str) -> Found {
    let mut found = Found {
        entries: Vec::new(),
        kept: Vec::new(),
    };
    for root in scratch_roots(run) {
        let mut path = root;
        let mut usable = true;
        for part in ["steps", step, CLONES] {
            path.push(part);
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_dir() => {}
                Ok(_) => {
                    found.kept.push(format!(
                        "kept {} not a directory of the run",
                        path.display()
                    ));
                    usable = false;
                    break;
                }
                Err(_) => {
                    usable = false;
                    break;
                }
            }
        }
        if !usable {
            continue;
        }
        match fs::read_dir(&path) {
            Ok(entries) => {
                let mut names: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .collect();
                names.sort();
                found.entries.extend(names);
            }
            Err(error) => found.kept.push(format!("kept {} {error}", path.display())),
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

/// Delete the entries, keeping each one a running process works in. With no
/// list of working directories every entry counts as busy.
fn remove(step: &str, entries: &[PathBuf], working: Option<&[PathBuf]>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut freed = 0_u64;
    for entry in entries {
        let real = fs::canonicalize(entry).unwrap_or_else(|_| entry.clone());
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

/// Delete one landed step's clones. The last line is `freed <step> <bytes>`.
///
/// # Errors
/// Refuses an unsafe step name.
pub async fn clean_step(run: &Run, step: &str) -> Result<Vec<String>, String> {
    if !is_token(step) {
        return Err(format!("`{step}` is not a step name"));
    }
    let found = find(run, step);
    let working = if found.entries.is_empty() {
        Some(Vec::new())
    } else {
        let runner = TokioProcessRunner::new(Arc::new(NoopProcessObserver));
        probe_working_directories(&runner, &run.dir, &Cancellation::new()).await
    };
    let mut lines = found.kept;
    lines.extend(remove(step, &found.entries, working.as_deref()));
    Ok(lines)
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
    if step.state.is_landed() {
        let runtime =
            larch_adapters::runtime::LarchRuntime::new().map_err(|error| error.to_string())?;
        return runtime
            .block_on(clean_step(&run, &step.name))
            .map(Outcome::ok);
    }
    // An owner that lands its own step cleans before its hand-back moves the
    // table: every PR of the step must read merged. A new step's PRs are its
    // owner's `--prs` until the state records them.
    let prs = if step.mr.is_empty() {
        &args.prs
    } else {
        &step.mr
    };
    with_forge(&run.epic(), async |forge, _| {
        if prs.is_empty() {
            return Err(format!("`{}` is {} with no PR", step.name, step.state));
        }
        for pr in prs {
            let change = forge
                .read_change(pr)
                .await
                .map_err(|error| error.to_string())?;
            if change.state != ChangeState::Merged {
                return Err(format!(
                    "`{}` is {}: {pr} is not merged",
                    step.name, step.state
                ));
            }
        }
        clean_step(&run, &step.name).await.map(Outcome::ok)
    })
}
