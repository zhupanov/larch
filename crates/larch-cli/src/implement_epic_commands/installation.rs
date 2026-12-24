//! The installation a run keeps (#9735): `loop-start` pins the executable
//! and the instruction files a run begins with, and every later verb of the
//! run goes on only with those, or is refused before it does anything.

use super::installation_refusal::{Recovery, pin_evidence};
use super::ledger::{
    LEDGER, RUN_TSV, choose_continuation, ledger, pin_of, place_holding, read_pairs,
};
use super::version::Release;
use super::{ImplementEpicCommand, Run, named_run, real_path, write_atomic};
use larch_core::{
    hex_lower,
    implement_epic::{
        blocks,
        forge::Comment,
        installation::{INSTALLATION_FILE, Installation, differences_text},
        ledger::LedgerRow,
        records::{gather, parse_costs},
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

/// The SHA-256 of each file under `root`'s [`PARTS`], by its path.
///
/// # Errors
/// Names what can't be read, and a symbolic link: what a run reads through
/// one can change with no file here changing.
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
            return Err(format!(
                "{} is a symbolic link, and a run reads only plain files",
                path.display()
            ));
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

/// The executable of the installation at `root`, when both are there and
/// reached through no link.
fn plain_executable(root: &Path) -> Option<PathBuf> {
    let kind = |path: &Path| fs::symlink_metadata(path).ok().map(|meta| meta.file_type());
    let executable = root.join("bin/larch");
    (kind(root)?.is_dir() && kind(&root.join("bin"))?.is_dir() && kind(&executable)?.is_file())
        .then_some(executable)
}

/// The file in larch's state directory, outside the scratch directory that
/// holds the loops and the runs, where this machine records the pins
/// `loop-start` wrote for `epic`: a `<key>\t<sha of the pin>` line each, the
/// key a loop's directory or a loop's id.
fn record_of(epic: &str) -> Result<PathBuf, String> {
    Ok(super::bindings::state_dir()?
        .join("installations")
        .join(hex_lower(&Sha256::digest(epic))))
}

fn record_line(key: &str, pin: &Installation) -> Result<String, String> {
    let sha = hex_lower(&Sha256::digest(pin.render()?));
    Ok(format!("{key}\t{sha}"))
}

/// Whether `loop-start` recorded `pin` for the loop `key` of `epic`.
fn is_recorded(epic: &str, key: &str, pin: &Installation) -> bool {
    let text = record_of(epic).map(fs::read_to_string);
    let (Ok(Ok(text)), Ok(line)) = (text, record_line(key, pin)) else {
        return false;
    };
    text.lines().any(|own| own == line)
}

/// Record `pin` for the loop `key` of `epic`, in place of an earlier one.
fn record(epic: &str, key: &str, pin: &Installation) -> Result<(), String> {
    let path = record_of(epic)?;
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(format!("{}: {error}", path.display()));
        }
        text => text.unwrap_or_default(),
    };
    let of_key = format!("{key}\t");
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with(&of_key))
        .collect();
    let line = record_line(key, pin)?;
    lines.push(&line);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    write_atomic(&path, &(lines.join("\n") + "\n"))
}

/// The key of the loop in `dir` itself.
fn key_of(dir: &Path) -> Result<String, String> {
    Ok(real_path(dir)?.display().to_string())
}

/// Whether the pin of the loop in `dir` is recorded as its own.
fn own_recorded(dir: &Path, epic: &str, pin: &Installation) -> bool {
    key_of(dir).is_ok_and(|key| is_recorded(epic, &key, pin))
}

/// Whether the copy `pin` of the run that `pairs`, its `run.tsv`, describes
/// is the pin its loop had: larch recorded it for that loop's id, and the
/// ledger `rows` of the loop's directory hold the run's session under it.
fn copy_recorded(
    epic: &str,
    pairs: &BTreeMap<String, String>,
    rows: &[LedgerRow],
    pin: &Installation,
) -> bool {
    let (Some(id), Some(loop_id)) = (pairs.get("id"), pairs.get("loop_id")) else {
        return false;
    };
    rows.iter()
        .any(|row| row.id == *id && row.loop_id == *loop_id)
        && is_recorded(epic, loop_id, pin)
}

/// Judge `found`, the running installation, by `pin`.
///
/// Another installation gives way to the pinned one only when that one is
/// installed beside it, in the same plugin cache, with its own `bin/larch`,
/// `loop-start` `recorded` this very pin for the loop, and every file
/// matches it. A path a record names is run nowhere else.
fn fit(pin: &Installation, found: &Installation, loop_dir: &Path, recorded: bool) -> Fit {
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
    if !recorded {
        return Fit::Not(
            "this machine has no record that `loop-start` wrote this installation record"
                .to_owned(),
        );
    }
    let Some(executable) = plain_executable(root) else {
        return Fit::Not("the required one is no longer installed".to_owned());
    };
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

/// The pin in `dir`, or none when it has no such file.
///
/// # Errors
/// A pin that is there but can't be read, or is malformed.
fn read_pin(dir: &Path) -> Result<Option<Installation>, String> {
    match fs::read_to_string(dir.join(INSTALLATION_FILE)) {
        Ok(text) => Installation::parse(&text).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// [`read_pin`] of a run or its loop, a pin that can't be read refused with
/// what it still shows.
fn pin_in(dir: &Path, recovery: &Recovery) -> Result<Option<Installation>, String> {
    read_pin(dir).map_err(|why| {
        let why = format!("the record cannot be verified: {why}");
        let found = format!("larch at {}", recovery.root.display());
        recovery.refusal(&pin_evidence(dir), None, &found, &why)
    })
}

/// Keep `pin` as the own of `epic`'s loop in `dir`, and record on this
/// machine that it was written here.
///
/// # Errors
/// Fails when either can't be written.
pub fn keep(dir: &Path, epic: &str, pin: &Installation) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    record(epic, &key_of(dir)?, pin)?;
    write_atomic(&dir.join(INSTALLATION_FILE), &pin.render()?)
}

/// Record `pin` for the loop id `id`: what proves a run's copy when the
/// directory has begun a later loop. An id no ledger holds proves nothing.
///
/// # Errors
/// Fails when the record can't be written.
pub fn keep_id(epic: &str, id: &str, pin: &Installation) -> Result<(), String> {
    record(epic, id, pin)
}

/// Keep the running installation at `root` in `epic`'s loop `dir`, as
/// `loop-start` does.
#[cfg(test)]
pub fn keep_running(dir: &Path, epic: &str, root: &Path) {
    keep(dir, epic, &running(root).expect("installation")).expect("pin");
}

/// Copy the loop's pin into the run directory `run`, beside the
/// continuation the run will write there.
///
/// # Errors
/// Fails on a malformed pin, or when the copy can't be written.
pub fn keep_in_run(loop_dir: &Path, run: &Path) -> Result<(), String> {
    read_pin(loop_dir)?.map_or(Ok(()), |pin| {
        write_atomic(&run.join(INSTALLATION_FILE), &pin.render()?)
    })
}

/// What a `loop-start` goes on with.
#[derive(Debug)]
pub enum Admitted {
    /// This installation, whose pin the loop keeps; with the line that says
    /// so when the run is a new one that took it.
    Here(Installation, Option<String>),
    /// The pinned one, at this root: the driver starts again with its text.
    There(PathBuf),
}

/// The loop a `loop-start` found, as [`admit_loop`] reads it.
pub struct Start<'a> {
    pub epic: &'a str,
    pub root: &'a Path,
    pub dir: &'a Path,
    pub given: Option<&'a Path>,
    pub limit: Option<usize>,
    pub body: &'a str,
}

impl Start<'_> {
    const fn recovery(&self) -> Recovery<'_> {
        Recovery {
            epic: self.epic,
            root: self.root,
            dir: self.dir,
            given: self.given,
            limit: self.limit,
            body: Some(self.body),
        }
    }

    /// The `loop-start` line of a new run that took the installation `pin`.
    /// `known` is whether this loop directory records an earlier run.
    fn taken(&self, pin: &Installation, known: bool) -> String {
        let line = format!("pinned\t{}\t{}", pin.version, pin.root);
        match blocks::recorded_version(self.body).filter(|_| !known) {
            Some(version) => format!(
                "{line}\tthe epic was last written by larch {version}, and this scratch directory has no record of that run"
            ),
            None => line,
        }
    }
}

/// The sessions of the loop in `dir`; none for a loop that never issued one.
///
/// # Errors
/// Refuses a ledger that can't be read, and a missing or empty one beside
/// the files of a session, which is a loop that lost its ledger.
fn sessions(dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let rows = ledger(dir)?;
    if !rows.is_empty() {
        return Ok(rows);
    }
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(rows),
        entries => entries.map_err(|error| format!("{}: {error}", dir.display()))?,
    };
    for entry in entries {
        let name = entry.map_err(|error| error.to_string())?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("session-") {
            return Err(format!(
                "{} holds {name}, and its {LEDGER} is missing or empty: put it back, or move the directory away if no session of it is to go on",
                dir.display()
            ));
        }
    }
    Ok(rows)
}

/// The refusal of a loop of `start`'s epic whose own records are damaged:
/// its pin stays as it is.
pub fn damaged(start: &Start, why: &str) -> String {
    let recovery = start.recovery();
    let found = format!("larch at {}", start.root.display());
    match read_pin(start.dir) {
        Ok(Some(pin)) => recovery.not_pinned(&pin, &found, why),
        Ok(None) => recovery.unestablished("no installation", &found, why),
        Err(_) => recovery.refusal(&pin_evidence(start.dir), None, &found, why),
    }
}

/// The run directory beside the loop in `dir` that holds the continuation
/// `file`, at any depth; none for the epic's own, a file kept elsewhere, or
/// one of a protocol-1 run, which never kept an installation: its migrated
/// epic begins a new run.
///
/// # Errors
/// Refuses a file whose directory is there and is no run any more, or is
/// another epic's.
fn run_of_continuation(dir: &Path, epic: &str, file: &str) -> Result<Option<PathBuf>, String> {
    let held = dir
        .parent()
        .filter(|_| file != "epic")
        .and_then(|root| place_holding(dir, root, Path::new(file)));
    let Some(held) = held else {
        return Ok(None);
    };
    let lost = |why: String| format!("the run that wrote {file} left no record: {why}");
    let run = Run::open(&held).map_err(lost)?;
    let own = run.epic();
    if own != epic {
        return Err(format!("the run that wrote {file} is {own}'s"));
    }
    if protocol_one(&run.dir) {
        return Ok(None);
    }
    if read_pairs(&run.dir.join(RUN_TSV)).get("epic") != Some(&own) {
        return Err(lost(format!("its {RUN_TSV} names no run of {epic}")));
    }
    Ok(Some(run.dir))
}

/// Whether the run at `dir` is protocol 1's, and keeps no pin.
fn protocol_one(dir: &Path) -> bool {
    let run = Run {
        dir: dir.to_owned(),
    };
    run.protocol() == Ok(1) && !run.exists(INSTALLATION_FILE)
}

/// Decide which installation a `loop-start` runs with, before it starts,
/// pays for or changes anything. A run ends at `done` or at its `--limit`;
/// the next start is a fresh run, on the running installation, unless it
/// takes a continuation, which stays with the installation it was written by.
/// `comments` reads the epic's comments, only for a run with no pin.
///
/// # Errors
/// Refuses an installation that is not the run's, one that can't be
/// established or measured, and a loop whose records are damaged.
pub fn admit_loop(
    start: &Start,
    comments: &dyn Fn() -> Result<Vec<Comment>, String>,
) -> Result<Admitted, String> {
    let recovery = start.recovery();
    let rows = sessions(start.dir).map_err(|why| damaged(start, &why))?;
    let ended = rows
        .last()
        .is_none_or(|row| matches!(row.verdict.as_str(), "done" | "limit"));
    let file = choose_continuation(start.dir, start.epic, start.given, &rows, start.body)?;
    let carried = run_of_continuation(start.dir, start.epic, &file).map_err(|why| {
        let found = format!("larch at {}", start.root.display());
        recovery.unestablished("no installation", &found, &why)
    })?;
    let pairs = carried
        .as_deref()
        .map_or_default(|run| read_pairs(&run.join(RUN_TSV)));
    let of_run = carried
        .as_deref()
        .map(|run| pin_in(run, &recovery))
        .transpose()?
        .flatten();
    let of_loop = if ended {
        None
    } else {
        pin_in(start.dir, &recovery)?
    };
    let found = running(start.root).map_err(|why| {
        let found = format!("the installation at {}", start.root.display());
        of_loop.as_ref().or(of_run.as_ref()).map_or_else(
            || recovery.unmeasured(&why),
            |pin| recovery.not_pinned(pin, &found, &format!("it cannot be read: {why}")),
        )
    })?;
    match (&of_run, &of_loop) {
        (Some(one), Some(two)) if one != two => {
            let why = format!(
                "the loop records it, and the continuation's run records {}",
                one.named()
            );
            return Err(recovery.not_pinned(two, &found.named(), &why));
        }
        // The run's copy alone is no authority: larch's record must hold it.
        (Some(one), None) if !copy_recorded(start.epic, &pairs, &rows, one) => {
            let why = "only the continuation's run names it, and this machine has no record that `loop-start` wrote it for that run's loop";
            return Err(recovery.not_pinned(one, &found.named(), why));
        }
        _ => {}
    }
    // Judged above, a run's copy is recorded.
    let recorded = of_loop
        .as_ref()
        .is_none_or(|pin| own_recorded(start.dir, start.epic, pin));
    if let Some(pin) = of_loop.or(of_run) {
        return match fit(&pin, &found, start.dir, recorded) {
            Fit::Same => Ok(Admitted::Here(pin, None)),
            Fit::Original(root) => Ok(Admitted::There(root)),
            Fit::Not(why) => Err(recovery.not_pinned(&pin, &found.named(), &why)),
        };
    }
    if ended && carried.is_none() {
        let line = start.taken(&found, !rows.is_empty());
        return Ok(Admitted::Here(found, Some(line)));
    }
    let sessions = if ended {
        pairs.get("id").cloned().into_iter().collect()
    } else {
        this_loop(&rows)
    };
    let first = version::or_unknown(super::looping::read(start.dir, "skill").trim());
    let digest = |version: &str| released_digest(start.root, version);
    let pin = establish(&first, &sessions, &found, &comments()?, &digest)
        .map_err(|(last, why)| recovery.unestablished(&last, &found.named(), &why))?;
    if pin.root == found.root {
        return Ok(Admitted::Here(pin, None));
    }
    keep(start.dir, start.epic, &pin)?;
    Ok(Admitted::There(PathBuf::from(pin.root)))
}

/// The ids of the sessions of the ledger's last loop.
fn this_loop(rows: &[LedgerRow]) -> Vec<String> {
    let last = rows.last().map(|row| row.loop_id.as_str());
    rows.iter()
        .filter(|row| Some(row.loop_id.as_str()) == last)
        .map(|row| row.id.clone())
        .collect()
}

/// The larch each of `sessions` ran by its trusted costs comment; a session
/// with none is left out.
///
/// # Errors
/// Refuses a costs comment that is repeated, unreadable or malformed, and
/// one that names no larch: it could hide another release.
fn recorded_releases(
    sessions: &[String],
    comments: &[Comment],
) -> Result<Vec<[String; 3]>, String> {
    let gathered = gather(comments);
    let mut releases = Vec::new();
    for id in sessions {
        let of_session =
            |why: &str| format!("the costs record of session {id} is no evidence: {why}");
        if let Some(fault) = gathered
            .faults
            .iter()
            .find(|fault| fault.block == "costs" && fault.session == *id)
        {
            return Err(of_session(&fault.why));
        }
        let Some(joined) = gathered
            .sessions
            .get(id)
            .and_then(|blocks| blocks.get("costs"))
        else {
            continue;
        };
        let (costs, bad) = parse_costs(&joined.text).map_err(|why| of_session(&why))?;
        if let Some(line) = bad.first() {
            return Err(of_session(&format!("`{line}` is no line of one")));
        }
        let lines = joined.text.lines();
        if lines.filter(|line| line.starts_with("skill ")).count() > 1 {
            return Err(of_session("it names its larch twice"));
        }
        releases.push(costs.skill.ok_or_else(|| of_session("it names no larch"))?);
    }
    Ok(releases)
}

/// The installation every record of an unpinned run names: the `skill` lines
/// of its `sessions` in trusted costs comments, each one released build, and
/// `first`, the loop's `skill` file. It is `found`, the running one, or that
/// release where it is installed beside it.
///
/// # Errors
/// The last recorded larch, and why none is established.
fn establish(
    first: &str,
    sessions: &[String],
    found: &Installation,
    comments: &[Comment],
    digest: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Installation, (String, String)> {
    let none = || format!("larch {first}, with no release evidence");
    let recorded = recorded_releases(sessions, comments).map_err(|why| (none(), why))?;
    let Some(release) = recorded.last() else {
        let why = "no trusted costs comment of its sessions names a release";
        return Err((none(), why.to_owned()));
    };
    let [version, projection, source] = release;
    let last = format!("larch {version} (projection {projection}, source {source})");
    if recorded.iter().flatten().any(|field| field == UNKNOWN) {
        return Err((last, "a session's larch was no released build".to_owned()));
    }
    if recorded.iter().any(|line| line != release) || version != first {
        return Err((last, "its records name more than one larch".to_owned()));
    }
    if release
        .iter()
        .eq([&found.version, &found.projection, &found.source])
    {
        return Ok(found.clone());
    }
    released_beside(found, release, digest)
        .map_err(|why| (last, format!("its records name another release, and {why}")))
}

/// The installation of the released build `release` in the plugin cache that
/// holds `found`, by the version its directory there is named for. Its
/// executable is read, never run: it holds the two commits the records name,
/// and it is, by `digest`, the one the published release holds.
fn released_beside(
    found: &Installation,
    release: &[String; 3],
    digest: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Installation, String> {
    let [version, projection, source] = release;
    let root = Path::new(&found.root).with_file_name(version);
    let at = root.display();
    let executable = plain_executable(&root)
        // A version of several path parts would name a place elsewhere.
        .filter(|_| root != Path::new(&found.root) && root.file_name() == Some(version.as_ref()))
        .ok_or_else(|| format!("larch {version} is not installed at {at}"))?;
    let bytes = fs::read(&executable).map_err(|error| format!("{at}: {error}"))?;
    let holds = |commit: &str| {
        bytes
            .windows(commit.len())
            .any(|window| window == commit.as_bytes())
    };
    if !holds(projection) || !holds(source) {
        return Err(format!("the executable at {at} is not that build"));
    }
    let published = digest(version)
        .map_err(|why| format!("the published release {version} cannot be verified: {why}"))?;
    if sha_of(&executable)? != published {
        return Err(format!(
            "the executable at {at} is not the one the release {version} published"
        ));
    }
    let built = Release {
        projection: Some(projection.clone()),
        source: Some(source.clone()),
    };
    let one = measure(&root, &executable, &built)?;
    if one.version == *version {
        Ok(one)
    } else {
        Err(format!(
            "the plugin at {at} says it is larch {}",
            one.version
        ))
    }
}

/// The SHA-256 of the executable of larch's published release `version`:
/// the plugin's script at `root` downloads and verifies it as an install
/// does, attestations included, and installs nothing.
#[cfg(not(test))]
fn released_digest(root: &Path, version: &str) -> Result<String, String> {
    let data = match super::bindings::env("CLAUDE_PLUGIN_DATA").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => super::bindings::state_dir()?,
    };
    fs::create_dir_all(&data).map_err(|error| format!("{}: {error}", data.display()))?;
    let output = std::process::Command::new(root.join("scripts/larch.sh")) // lint-subprocess-via-runner: ok the running plugin's own script verifies a published release with fixed arguments
        .args(["--release-executable", version])
        .env("CLAUDE_PLUGIN_DATA", &data)
        .output()
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find_map(|line| line.strip_prefix("LARCH_RELEASE_EXECUTABLE="))
        .filter(|_| output.status.success())
        .map(str::to_owned)
        .ok_or_else(|| {
            let why = String::from_utf8_lossy(&output.stderr);
            why.lines().next().unwrap_or("no answer").to_owned()
        })
}

#[cfg(test)]
thread_local! {
    // What a test's published release holds: no release at all, or a digest.
    static TEST_RELEASED: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Make this thread's published release hold the executable `bytes`, or none
/// be published.
#[cfg(test)]
pub fn set_test_released(bytes: Option<&[u8]>) {
    let sha = bytes.map(|bytes| hex_lower(&Sha256::digest(bytes)));
    TEST_RELEASED.with(|slot| *slot.borrow_mut() = sha);
}

#[cfg(test)]
fn released_digest(_: &Path, _: &str) -> Result<String, String> {
    TEST_RELEASED
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| "there is none".to_owned())
}

/// Whether the session `args` names is the one the loop now in `dir` issued
/// last, for its epic, and is not concluded.
fn issued(args: &super::StartRunArgs, dir: &Path) -> bool {
    let epic = super::looping::read(dir, "epic");
    super::binding::normalize_epic(&args.epic).is_ok_and(|named| named == epic.trim())
        && ledger(dir).is_ok_and(|rows| {
            rows.last().is_some_and(|row| {
                row.session == args.session
                    && Some(&row.id) == args.session_id.as_ref()
                    && row.loop_id == super::looping::read(dir, "loop").trim()
                    && row.verdict == "-"
            })
        })
}

/// Where a verb's pin is: its run, when it names one, and the loop's
/// directory, when the records name it.
struct Place {
    run: Option<Run>,
    dir: Option<PathBuf>,
}

/// The run or loop of protocol 2 a verb is of. None for a verb of neither,
/// and for a path that is no run or loop, which the verb refuses itself.
fn place(command: &ImplementEpicCommand) -> Result<Option<Place>, String> {
    use ImplementEpicCommand as C;
    let of_loop = |dir: &Path| {
        // Any one of protocol 2's own files marks its loop.
        let two = dir.join(LEDGER).exists() || dir.join(INSTALLATION_FILE).exists();
        Ok((two || pin_of(dir)? == Some(2)).then(|| Place {
            run: None,
            dir: Some(dir.to_owned()),
        }))
    };
    let run = match command {
        // What ends a run's processes or withdraws an authority works with
        // any larch, as the restoration of approvals does.
        C::StopJobs(_) | C::LoopHold(_) => return Ok(None),
        C::StartRun(args) => {
            // A `--limit` of another form is the verb's to refuse.
            if super::checkpoint::run_limit(args).is_err() {
                return Ok(None);
            }
            return Ok(Some(Place {
                run: None,
                dir: args.loop_dir.clone().filter(|dir| issued(args, dir)),
            }));
        }
        C::LoopEnd(args) => return of_loop(&args.dir),
        C::LoopAnswer(args) => return of_loop(&args.dir),
        C::LoopGrant(args) => return of_loop(&args.dir),
        C::LoopWord(args) => return of_loop(&args.dir),
        C::LoopReport(args) => return of_loop(&args.dir),
        C::Record(args) => Some(args.run.as_path()),
        C::Checkpoint(args) => Some(args.run.as_path()),
        other => named_run(other),
    };
    let Some(run) = run.and_then(|run| Run::open(run).ok()) else {
        return Ok(None);
    };
    // A run that keeps a pin is protocol 2's, whatever else it lost.
    if run.protocol()? == 1 && !run.exists(INSTALLATION_FILE) {
        return Ok(None);
    }
    let dir = read_pairs(&run.dir.join(RUN_TSV))
        .get("loop")
        .map(PathBuf::from)
        .filter(|dir| super::looping::read(dir, "epic").trim() == run.epic());
    Ok(Some(Place {
        run: Some(run),
        dir,
    }))
}

/// The pin a verb of `place` is held to, and whether larch recorded it: the
/// loop's own, which the run's copy must agree with. When the loop has begun
/// a later run since, the run's copy stands only by [`copy_recorded`].
///
/// # Errors
/// Refuses a run whose installation its records do not establish.
fn pin_for(
    place: &Place,
    recovery: &Recovery,
    found: &str,
) -> Result<(Installation, bool), String> {
    let run = place.run.as_ref();
    let copy = run
        .map(|run| pin_in(&run.dir, recovery))
        .transpose()?
        .flatten();
    let own = place
        .dir
        .as_deref()
        .map(|dir| pin_in(dir, recovery))
        .transpose()?
        .flatten();
    let why = match (own, &copy, &place.dir) {
        (Some(own), copy, Some(dir)) if copy.as_ref().is_none_or(|copy| own == *copy) => {
            let recorded = own_recorded(dir, recovery.epic, &own);
            return Ok((own, recorded));
        }
        (Some(own), Some(copy), Some(dir)) => {
            let of_run = run.map_or_default(|run| read_pairs(&run.dir.join(RUN_TSV)));
            let now = super::looping::read(dir, "loop");
            let over = of_run
                .get("loop_id")
                .is_some_and(|id| !now.trim().is_empty() && id != now.trim());
            let rows = ledger(dir)?;
            if over && copy_recorded(recovery.epic, &of_run, &rows, copy) {
                return Ok((copy.clone(), true));
            }
            let why = format!("the loop records it, and the run records {}", copy.named());
            return Err(recovery.not_pinned(&own, found, &why));
        }
        (_, _, None) => "no intact record names the run's loop",
        (None, Some(_), _) => "the loop's own installation record is missing",
        _ => "only `loop-start` can establish it, from the epic's records",
    };
    Err(copy.map_or_else(
        || {
            let first = place.dir.as_deref().map_or_else(
                || UNKNOWN.to_owned(),
                |dir| version::or_unknown(super::looping::read(dir, "skill").trim()),
            );
            recovery.unestablished(&format!("larch {first}"), found, why)
        },
        |copy| recovery.not_pinned(&copy, found, why),
    ))
}

/// Refuse a `brief` whose `--template` lies in another installation than the
/// verified one at `root`.
fn check_template(command: &ImplementEpicCommand, root: &Path) -> Result<(), String> {
    let ImplementEpicCommand::Brief(args) = command else {
        return Ok(());
    };
    let template = real_path(&args.template)?;
    let other = template
        .ancestors()
        .find(|dir| dir.join(".claude-plugin/plugin.json").is_file())
        .filter(|dir| *dir != root);
    other.map_or(Ok(()), |other| {
        Err(format!(
            "--template {} is of the installation at {}, and the run keeps the one at {}: name that one's file",
            args.template.display(),
            other.display(),
            root.display()
        ))
    })
}

/// The check before each verb of a run or its loop: the running installation
/// is the run's own. With another one running and the run's own beside it
/// unchanged, the root of that one, which the verb is handed to.
///
/// # Errors
/// Refuses any other installation, a run whose installation no record
/// establishes, and a brief from another installation's template.
pub fn admit_verb(command: &ImplementEpicCommand) -> Result<Option<PathBuf>, String> {
    let Some(place) = place(command)? else {
        return Ok(None);
    };
    let root = super::bindings::env("CLAUDE_PLUGIN_ROOT")
        .ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    let root = Path::new(&root);
    let none = PathBuf::new();
    let dir = place.dir.as_ref().unwrap_or(&none);
    let epic = match (&place.run, command) {
        (Some(run), _) => run.epic(),
        (None, ImplementEpicCommand::StartRun(args)) => args.epic.clone(),
        (None, _) => super::looping::read(dir, "epic").trim().to_owned(),
    };
    let recovery = Recovery {
        epic: &epic,
        root,
        dir,
        given: None,
        limit: None,
        body: None,
    };
    let found = running(root);
    let named = found.as_ref().map_or_else(
        |_| format!("the installation at {}", root.display()),
        Installation::named,
    );
    let (pin, recorded) = pin_for(&place, &recovery, &named)?;
    let found = found
        .map_err(|why| recovery.not_pinned(&pin, &named, &format!("it cannot be read: {why}")))?;
    match fit(&pin, &found, dir, recorded) {
        Fit::Same => check_template(command, Path::new(&found.root)).map(|()| None),
        Fit::Original(root) => check_template(command, &root).map(|()| Some(root)),
        Fit::Not(why) => Err(recovery.not_pinned(&pin, &named, &why)),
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
