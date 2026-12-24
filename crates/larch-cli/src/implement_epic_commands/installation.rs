//! The installation a run keeps (#9735): `loop-start` pins the executable
//! and the instruction files a run begins with, and every later verb of the
//! run goes on only with those, or is refused before it does anything.

use super::ledger::{RUN_TSV, choose_continuation, ledger, read_pairs};
use super::version::Release;
use super::{ImplementEpicCommand, Run, named_run, real_path, write_atomic};
use larch_core::{
    hex_lower,
    implement_epic::{
        installation::{INSTALLATION_FILE, Installation, differences_text},
        ledger::LedgerRow,
        lift::{disk, lift_settings},
        records::gather,
        version::{self, UNKNOWN},
    },
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

/// What of an installation a run reads besides its executable.
const PARTS: [&str; 6] = [
    ".claude-plugin",
    "agents",
    "docs",
    "hooks",
    "scripts",
    "skills",
];

#[cfg(test)]
thread_local! {
    // A test's own executable is large and beside the point: an empty file.
    static TEST_EXECUTABLE: std::cell::RefCell<Option<PathBuf>> =
        std::cell::RefCell::new(Some(PathBuf::from("/dev/null")));
}

/// Make this thread's executable the file at `path`.
#[cfg(test)]
pub fn set_test_executable(path: &Path) {
    TEST_EXECUTABLE.with(|slot| *slot.borrow_mut() = Some(path.to_owned()));
}

fn running_executable() -> io::Result<PathBuf> {
    #[cfg(test)]
    if let Some(path) = TEST_EXECUTABLE.with(|slot| slot.borrow().clone()) {
        return Ok(path);
    }
    std::env::current_exe()
}

fn sha_of(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(hex_lower(&Sha256::digest(bytes)))
}

/// The SHA-256 of each file under `root`'s [`PARTS`], by its path. A link
/// counts by its target's name and is never followed.
fn files_of(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let mut left: Vec<String> = PARTS.map(str::to_owned).into();
    while let Some(inner) = left.pop() {
        let path = root.join(&inner);
        let failed = |error: io::Error| format!("{}: {error}", path.display());
        let kind = match fs::symlink_metadata(&path) {
            Ok(meta) => meta.file_type(),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && PARTS.contains(&inner.as_str()) =>
            {
                continue;
            }
            Err(error) => return Err(failed(error)),
        };
        if kind.is_dir() {
            for entry in fs::read_dir(&path).map_err(failed)? {
                let name = entry.map_err(failed)?.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| format!("{}: a name that is not UTF-8", path.display()))?;
                // Finder writes this one into any directory it shows.
                if name != ".DS_Store" {
                    left.push(format!("{inner}/{name}"));
                }
            }
        } else if kind.is_symlink() {
            let target = fs::read_link(&path).map_err(failed)?;
            let link = format!("link {}", target.display());
            files.insert(inner, hex_lower(&Sha256::digest(link.as_bytes())));
        } else if kind.is_file() {
            files.insert(inner, sha_of(&path)?);
        } else {
            return Err(format!("{} is no regular file", path.display()));
        }
    }
    Ok(files)
}

/// The installation at `root` as it is now, run by `executable`, which was
/// built with `release`.
fn measure(root: &Path, executable: &Path, release: &Release) -> Result<Installation, String> {
    let root = real_path(root)?;
    let identity = super::version::Identity::read(Some(&root), release);
    Ok(Installation {
        root: root
            .to_str()
            .ok_or_else(|| format!("the plugin root `{}` is not UTF-8", root.display()))?
            .to_owned(),
        version: identity.version,
        projection: identity.projection,
        source: identity.source,
        executable: sha_of(executable)?,
        files: files_of(&root)?,
        saved: BTreeMap::new(),
    })
}

/// The installation this process runs, its plugin at `root`.
fn running(root: &Path) -> Result<Installation, String> {
    let executable =
        running_executable().map_err(|error| format!("larch's own executable: {error}"))?;
    measure(root, &executable, &Release::built())
}

/// How the running installation stands to a run's pin.
#[derive(Debug, Eq, PartialEq)]
pub enum Fit {
    /// It is the pinned one.
    Same,
    /// It is another, and the pinned one is still at this root, unchanged.
    Original(PathBuf),
    /// The pinned one is not to be had: what differs.
    Not(String),
}

/// Whether the settings `pin` saved in `loop_dir` are still what it
/// recorded; the first that is not.
fn changed_settings(pin: &Installation, loop_dir: &Path) -> Option<String> {
    pin.saved.iter().find_map(|(path, saved)| {
        let snapshot = loop_dir.join(&saved.snapshot);
        (sha_of(&snapshot).ok().as_ref() != Some(&saved.sha)).then(|| {
            format!(
                "the settings saved from {path} in {} are missing or changed",
                snapshot.display()
            )
        })
    })
}

/// Judge `found`, the running installation, by `pin`.
///
/// Another installation gives way to the pinned one only when that one is
/// installed beside it, in the same plugin cache, with its own `bin/larch`,
/// and every file matches the pin. A path a record names is run nowhere else.
fn fit(pin: &Installation, found: &Installation, loop_dir: &Path) -> Fit {
    if let Some(why) = changed_settings(pin, loop_dir) {
        return Fit::Not(why);
    }
    if found.root == pin.root {
        let differences = pin.differences(found);
        return if differences.is_empty() {
            Fit::Same
        } else {
            Fit::Not(format!("changed: {}", differences_text(&differences)))
        };
    }
    let root = Path::new(&pin.root);
    if root.parent() != Path::new(&found.root).parent() {
        return Fit::Not("it is installed at another place".to_owned());
    }
    let executable = root.join("bin/larch");
    let plain = |path: &Path, file: bool| {
        fs::symlink_metadata(path).is_ok_and(
            |meta| {
                if file { meta.is_file() } else { meta.is_dir() }
            },
        )
    };
    if !plain(root, false) || !plain(&root.join("bin"), false) || !plain(&executable, true) {
        return Fit::Not("the required one is no longer installed".to_owned());
    }
    // The commits are constants of the executable, which its digest covers.
    let release = Release {
        projection: Some(pin.projection.clone()),
        source: Some(pin.source.clone()),
    };
    match measure(root, &executable, &release) {
        Ok(original) => {
            let differences = pin.differences(&original);
            if differences.is_empty() {
                Fit::Original(root.to_owned())
            } else {
                Fit::Not(format!(
                    "the required one has changed: {}",
                    differences_text(&differences)
                ))
            }
        }
        Err(why) => Fit::Not(format!("the required one cannot be read: {why}")),
    }
}

/// The command that restores approvals a lift left off, when there are any
/// or larch cannot tell, as the first thing a refusal asks for.
fn restoration(root: &str) -> String {
    let command = format!("`\"{root}/scripts/larch.sh\" implement-epic approvals restore`");
    let settings = lift_settings(super::bindings::env);
    let left = settings.map(|settings| match fs::read_dir(&settings.state_dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => None,
        _ => Some(disk::unrestored(&settings.state_dir, None).len()),
    });
    match left {
        Ok(Some(0)) => String::new(),
        Ok(Some(count)) => format!(
            "First restore the approvals {count} interrupted lift(s) left off: {command}, which works with this larch. "
        ),
        _ => format!(
            "Larch cannot tell whether an approval restoration is outstanding: first run {command}. "
        ),
    }
}

/// A run of `epic` refused for its installation.
fn refusal(epic: &str, pin: &Installation, found: &Installation, why: &str) -> String {
    format!(
        "the run of {epic} keeps the installation it started with: it needs {}; found {} ({why}). {}Restore the required installation, unchanged, then resume with `claude --plugin-dir {}` and `/implement-epic {epic}`. Nothing of the run was changed.",
        pin.named(),
        found.named(),
        restoration(&found.root),
        pin.root
    )
}

/// A run of `epic` with no pin, refused for want of evidence.
fn unestablished(epic: &str, recorded: &str, found: &Installation, why: &str) -> String {
    format!(
        "the run of {epic} was started by a larch that kept no installation record, and which one it was cannot be established ({why}). Last recorded: {recorded}; found {}. {}Resume with the installation of that release, by `claude --plugin-dir <its directory>` and `/implement-epic {epic}`: a release with these checks needs a trusted costs comment of the run whose `skill` line names its own version, projection and source. Nothing of the run was changed.",
        found.named(),
        restoration(&found.root)
    )
}

/// The pin in `dir`, or none when it has no such file.
///
/// # Errors
/// A pin that is there but can't be read, or is malformed.
fn read_pin(dir: &Path) -> Result<Option<Installation>, String> {
    let path = dir.join(INSTALLATION_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => Installation::parse(&text).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => Err(error.to_string()),
    }
    .map_err(|why| {
        format!(
            "{}: {why}: the run's installation cannot be verified, so nothing was started. {}",
            path.display(),
            restoration("${CLAUDE_PLUGIN_ROOT}")
        )
        .trim_end()
        .to_owned()
    })
}

/// Keep `pin` in `dir`.
///
/// # Errors
/// Fails when it can't be written.
pub fn keep(dir: &Path, pin: &Installation) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    write_atomic(&dir.join(INSTALLATION_FILE), &pin.render()?)
}

/// Copy the loop's pin into the run directory `run`, beside the
/// continuation the run will write there.
///
/// # Errors
/// Fails on a malformed pin, or when the copy can't be written.
pub fn keep_in_run(loop_dir: &Path, run: &Path) -> Result<(), String> {
    read_pin(loop_dir)?.map_or(Ok(()), |pin| keep(run, &pin))
}

/// What a `loop-start` goes on with.
#[derive(Debug)]
pub enum Admitted {
    /// This installation, whose pin the loop keeps.
    Here(Installation),
    /// The pinned one, at this root: the driver starts again with its text.
    There(PathBuf),
}

/// The loop a `loop-start` found, as [`admit_loop`] reads it.
pub struct Start<'a> {
    pub epic: &'a str,
    pub root: &'a Path,
    pub dir: &'a Path,
    pub given: Option<&'a Path>,
    pub body: &'a str,
}

/// The run directory beside the loop that holds the continuation `file`.
fn run_of_continuation(dir: &Path, epic: &str, file: &str) -> Option<PathBuf> {
    let run = fs::canonicalize(file).ok()?.parent()?.to_owned();
    let beside = run.parent() == fs::canonicalize(dir.parent()?).ok().as_deref();
    let named = read_pairs(&run.join(RUN_TSV));
    (beside && named.get("epic").map(String::as_str) == Some(epic)).then_some(run)
}

/// Decide which installation a `loop-start` runs with, before it starts,
/// pays for or changes anything. A run ends at `done` or at its `--limit`;
/// the next start is a fresh run, on the running installation, unless it
/// takes a continuation, which stays with the installation it was written by.
/// `comments` reads the epic's comments, only for a run with no pin.
///
/// # Errors
/// Refuses an installation that is not the run's, and one that can't be
/// established.
pub fn admit_loop(
    start: &Start,
    comments: &dyn Fn() -> Result<Vec<larch_core::implement_epic::forge::Comment>, String>,
) -> Result<Admitted, String> {
    let rows = ledger(start.dir)?;
    let ended = rows
        .last()
        .is_none_or(|row| matches!(row.verdict.as_str(), "done" | "limit"));
    let file = choose_continuation(start.dir, start.epic, start.given, &rows, start.body)?;
    let carried = run_of_continuation(start.dir, start.epic, &file);
    let found = running(start.root)?;
    let of_run = carried.as_deref().map(read_pin).transpose()?.flatten();
    let of_loop = if ended { None } else { read_pin(start.dir)? };
    if let (Some(one), Some(two)) = (&of_run, &of_loop)
        && one != two
    {
        let why = "the continuation's run and the loop record different installations";
        return Err(refusal(start.epic, one, two, why));
    }
    if let Some(pin) = of_loop.or(of_run) {
        return match fit(&pin, &found, start.dir) {
            Fit::Same => Ok(Admitted::Here(pin)),
            Fit::Original(root) => Ok(Admitted::There(root)),
            Fit::Not(why) => Err(refusal(start.epic, &pin, &found, &why)),
        };
    }
    if ended && carried.is_none() {
        return Ok(Admitted::Here(found));
    }
    let run = carried.as_deref().map(|run| read_pairs(&run.join(RUN_TSV)));
    let sessions: Vec<String> = match (&run, ended) {
        (Some(pairs), true) => pairs.get("id").cloned().into_iter().collect(),
        _ => this_loop(&rows),
    };
    establish(start, &sessions, &found, comments)?;
    Ok(Admitted::Here(found))
}

/// The ids of the sessions of the ledger's last loop.
fn this_loop(rows: &[LedgerRow]) -> Vec<String> {
    let last = rows.last().map(|row| row.loop_id.as_str());
    rows.iter()
        .filter(|row| Some(row.loop_id.as_str()) == last)
        .map(|row| row.id.clone())
        .collect()
}

/// Check that `found` is the larch every record of an unpinned run names:
/// the `skill` lines of its `sessions` in trusted costs comments, each a
/// released build, and the loop's `skill` file.
fn establish(
    start: &Start,
    sessions: &[String],
    found: &Installation,
    comments: &dyn Fn() -> Result<Vec<larch_core::implement_epic::forge::Comment>, String>,
) -> Result<(), String> {
    let first = version::or_unknown(super::looping::read(start.dir, "skill").trim());
    let gathered = gather(&comments()?);
    let recorded: Vec<[String; 3]> = sessions
        .iter()
        .filter_map(|id| gathered.sessions.get(id)?.get("costs"))
        .flat_map(|costs| costs.text.lines().filter_map(version::parse_skill_line))
        .collect();
    let last = recorded.last().map_or_else(
        || format!("larch {first}, with no release evidence"),
        |[version, projection, source]| {
            format!("larch {version} (projection {projection}, source {source})")
        },
    );
    let running = [&found.version, &found.projection, &found.source];
    let why = if recorded.is_empty() {
        "no trusted costs comment of its sessions names a release"
    } else if recorded
        .iter()
        .any(|line| line.iter().any(|field| field == UNKNOWN))
    {
        "a session's larch was no released build"
    } else if recorded.iter().any(|line| Some(line) != recorded.first())
        || recorded.iter().any(|line| line[0] != first)
    {
        "its records name more than one larch"
    } else if recorded.iter().any(|line| line.iter().ne(running)) {
        "its records name another release"
    } else {
        return Ok(());
    };
    Err(unestablished(start.epic, &last, found, why))
}

/// The directories a verb's pin is looked for in: its run's, and the loop's.
fn places(command: &ImplementEpicCommand) -> Result<Option<(Option<PathBuf>, PathBuf)>, String> {
    use ImplementEpicCommand as C;
    let run = match command {
        // What ends a run's processes or withdraws an authority works with
        // any larch, as the restoration of approvals does.
        C::StopJobs(_) | C::LoopHold(_) => return Ok(None),
        C::StartRun(args) => return Ok(args.loop_dir.clone().map(|dir| (None, dir))),
        C::LoopEnd(args) => return Ok(Some((None, args.dir.clone()))),
        C::LoopAnswer(args) => return Ok(Some((None, args.dir.clone()))),
        C::LoopGrant(args) => return Ok(Some((None, args.dir.clone()))),
        C::Record(args) => Some(args.run.as_path()),
        C::Checkpoint(args) => Some(args.run.as_path()),
        other => named_run(other),
    };
    // A path that is no run directory is left to the verb to refuse.
    let Some(run) = run.and_then(|run| Run::open(run).ok()) else {
        return Ok(None);
    };
    // Only protocol 2's loop, which `run.tsv` names, keeps a pin.
    let named = read_pairs(&run.dir.join(RUN_TSV)).get("loop").cloned();
    if run.protocol()? == 1 {
        return Ok(None);
    }
    Ok(named.map(|dir| (Some(run.dir), PathBuf::from(dir))))
}

/// The check before each verb of a run or its loop: the running installation
/// is the run's own. With another one running and the run's own beside it
/// unchanged, the root of that one, which the verb is handed to.
///
/// # Errors
/// Refuses any other installation, and a run whose installation no record
/// establishes.
pub fn admit_verb(command: &ImplementEpicCommand) -> Result<Option<PathBuf>, String> {
    let Some((run, loop_dir)) = places(command)? else {
        return Ok(None);
    };
    let kept = match &run {
        Some(run) => read_pin(run)?,
        None => None,
    };
    let pin = match kept {
        Some(pin) => Some(pin),
        None => read_pin(&loop_dir)?,
    };
    // A loop directory that is none is left to the verb to refuse.
    if pin.is_none() && run.is_none() && !loop_dir.join("protocol").is_file() {
        return Ok(None);
    }
    let root = super::bindings::env("CLAUDE_PLUGIN_ROOT")
        .ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    let found = running(Path::new(&root))?;
    let epic = run.as_deref().map_or_else(
        || super::looping::read(&loop_dir, "epic").trim().to_owned(),
        |run| {
            Run {
                dir: run.to_owned(),
            }
            .epic()
        },
    );
    let Some(pin) = pin else {
        let first = version::or_unknown(super::looping::read(&loop_dir, "skill").trim());
        let recorded = format!("larch {first}");
        let why = "only `loop-start` can establish it, from the epic's records";
        return Err(unestablished(&epic, &recorded, &found, why));
    };
    match fit(&pin, &found, &loop_dir) {
        Fit::Same => Ok(None),
        Fit::Original(root) => Ok(Some(root)),
        Fit::Not(why) => Err(refusal(&epic, &pin, &found, &why)),
    }
}

/// Replace this process with the verified installation at `root`, given the
/// same arguments. It returns only with why it could not.
#[cfg(not(test))]
pub fn hand_over(root: &Path) -> String {
    use std::os::unix::process::CommandExt as _;
    let error = std::process::Command::new(root.join("bin/larch")) // lint-subprocess-via-runner: ok the run's verified larch replaces this process, keeping its arguments and streams
        .args(std::env::args_os().skip(1))
        .env("CLAUDE_PLUGIN_ROOT", root)
        .env_remove("LARCH_BINARY")
        .exec();
    format!("the run's own larch at {}: {error}", root.display())
}

/// A test's process is never replaced: where it would go.
#[cfg(test)]
pub fn hand_over(root: &Path) -> String {
    format!("handed over to {}", root.display())
}
