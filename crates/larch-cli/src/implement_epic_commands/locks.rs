//! The machine's lock files: a landing's per-repository lock, a scripted
//! job's step lock, and under protocol 2 each epic's write lock and loop lock
//! (#9144).
//!
//! A lock is a file holding its holder's line. It appears whole: the line is
//! written aside, then linked or renamed into place. A lock whose process is
//! gone, or whose pid another process now has, is taken over (#9776). The locks are local to this machine; across machines
//! only the compare-before-write and the later-session guard order writers.

use super::binding::Pace;
use larch_adapters::{SystemProcessIdentityHost, runtime::LarchRuntime};
use larch_core::implement_epic::{
    forge::ForgeKind,
    holder, lift,
    settings::{Settings, limits},
};
use larch_core::{IdentityProbeOutput, ProcessIdentityHost as _, parse_ps_identity};
use sha2::{Digest as _, Sha256};
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
thread_local! {
    static TEST_LOCKS: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Keep this thread's locks in `dir`, whatever `LAND_LOCKS` names, so tests
/// never share the machine's lock directory.
#[cfg(test)]
pub fn set_test_locks(dir: Option<PathBuf>) {
    TEST_LOCKS.with(|slot| *slot.borrow_mut() = dir);
}

/// The id of the user owning `path`: a directory this user made.
fn uid(path: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(path).map_or(0, |metadata| metadata.uid())
}

/// The machine-wide lock directory: a test's own directory, `LAND_LOCKS`, else
/// `$TMPDIR/implement-epic-locks.<uid>` (`/tmp` when `TMPDIR` is unset), the
/// uid read from `owned`, a directory this user made.
pub(super) fn lock_dir(settings: &Settings, owned: &Path) -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_LOCKS.with(|slot| slot.borrow().clone()) {
        return dir;
    }
    if let Some(dir) = &settings.land_locks {
        return PathBuf::from(dir);
    }
    let base = std::env::var("TMPDIR")
        .ok()
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| "/tmp".to_owned());
    PathBuf::from(base).join(format!("implement-epic-locks.{}", uid(owned)))
}

pub(super) fn alive(pid: u32) -> bool {
    i32::try_from(pid)
        .is_ok_and(|pid| nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok())
}

/// `line`, whose pid is `pid`, with the start of that process.
pub(super) fn started(pid: u32, line: &str) -> String {
    holder::with_start(line, larch_adapters::process_start(pid).as_deref())
}

/// Whether the process that wrote a lock's or a ticket's `line` still runs.
/// A line without a start is judged by its pid alone; one whose start can't
/// be read or compared is held unless its process is proven gone.
pub(super) fn held(line: &str) -> bool {
    let living = |pid| {
        if holder::says_start(line) {
            lift::alive(pid)
        } else {
            alive(pid)
        }
    };
    holder::held(line, &larch_adapters::process_start, &living)
}

/// Make `path` hold `line`, whole: the line is written beside it first, then
/// hard-linked into place, so the file is never seen half-written. Returns
/// the link's result; an error writing the line beside it fails.
pub fn link_whole(path: &Path, line: &str) -> Result<std::io::Result<()>, String> {
    let temporary = path.with_extension(format!(
        "new-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&temporary, line).map_err(|error| format!("{}: {error}", temporary.display()))?;
    let linked = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    Ok(linked)
}

/// Create `path` holding `line`, whole. Returns whether it was made.
pub(super) fn create(path: &Path, line: &str) -> Result<bool, String> {
    larch_core::implement_epic::lift::create(path, line)
}

/// What one try at a lock did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Taken {
    /// A live holder holds it.
    No,
    /// It was free and is now made.
    Made,
    /// It was taken over from this dead holder's line.
    Over(String),
}

/// Try once to take `path`: create it, or take it over from a dead holder.
/// Returns whether this process now holds it.
pub(super) fn try_lock(path: &Path, line: &str) -> Result<bool, String> {
    Ok(take(path, line)? != Taken::No)
}

/// Try once to take `path`, and say how: made, or taken over from the dead
/// holder whose line it held.
pub(super) fn take(path: &Path, line: &str) -> Result<Taken, String> {
    match link_whole(path, line)? {
        Ok(()) => return Ok(Taken::Made),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(format!("{}: {error}", path.display())),
    }
    let holder = fs::read_to_string(path).unwrap_or_default();
    if held(&holder) {
        return Ok(Taken::No);
    }
    take_over(path, &holder, line, TAKEOVER_WAIT)
}

/// The longest a take-over waits for another one under way before it gives
/// way.
pub(super) const TAKEOVER_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Take over the lock at `path` from the dead holder whose line `read` was.
/// Take-overs of one lock go one at a time, under `<lock>.takeover`, an
/// advisory lock of the system's that is let go when its holder's process
/// ends, so a dead taker never holds the others up. Holding it, the lock is
/// read again and replaced only while it still holds `read`. Nothing but a
/// take-over replaces a lock that holds a line, so a successor's live lock is
/// never replaced or removed. Another take-over still under way after `wait`,
/// at most [`TAKEOVER_WAIT`], is `No`; a `wait` of zero tries once.
pub(super) fn take_over(
    path: &Path,
    read: &str,
    line: &str,
    wait: std::time::Duration,
) -> Result<Taken, String> {
    let wait = wait.min(TAKEOVER_WAIT);
    let mut name = path.as_os_str().to_owned();
    name.push(".takeover");
    let marker_path = PathBuf::from(name);
    let marker = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&marker_path)
        .map_err(|error| format!("{}: {error}", marker_path.display()))?;
    // A child started between fork and exec shares the marker for a moment,
    // so another take-over is waited for a little before this one gives way.
    let start = std::time::Instant::now();
    loop {
        match marker.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => {
                let left = wait.saturating_sub(start.elapsed());
                if left.is_zero() {
                    return Ok(Taken::No);
                }
                std::thread::sleep(left.min(std::time::Duration::from_millis(10)));
            }
            Err(fs::TryLockError::Error(error)) => {
                return Err(format!("{}: {error}", marker_path.display()));
            }
        }
    }
    let taken = match fs::read_to_string(path) {
        Ok(now) if now == read => {
            replace(path, line)?;
            Taken::Over(read.to_owned())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if create(path, line)? {
                Taken::Made
            } else {
                Taken::No
            }
        }
        _ => Taken::No,
    };
    drop(marker);
    Ok(taken)
}

/// Replace the file at `path` with `line`, whole: the line is written beside
/// it, then renamed over it.
fn replace(path: &Path, line: &str) -> Result<(), String> {
    let temporary = path.with_extension(format!(
        "new-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&temporary, line).map_err(|error| format!("{}: {error}", temporary.display()))?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {error}", path.display())
    })
}

/// Remove a lock only when this holder holds it.
pub(super) fn unlock(path: &Path, line: &str) {
    if fs::read_to_string(path).unwrap_or_default() == line {
        let _ = fs::remove_file(path);
    }
}

/// An epic's name among the locks: `epic-<hex>`, the SHA-256 of
/// `<forge> <host> <epic>`, so references that differ only by `/` and `-`
/// never share a lock and a long group path still makes a file name.
#[must_use]
pub fn epic_lock_name(kind: ForgeKind, host: &str, epic: &str) -> String {
    let forge = match kind {
        ForgeKind::GitHub => "github",
        ForgeKind::GitLab => "gitlab",
    };
    let digest = Sha256::digest(format!("{forge} {host} {epic}").as_bytes());
    let mut name = "epic-".to_owned();
    for byte in digest {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// One epic's lock files in the lock directory.
#[derive(Clone, Debug)]
pub struct EpicLocks {
    /// Held from a body's read to the end of its write.
    pub write: PathBuf,
    /// Held by the one loop of the epic on this machine.
    pub looping: PathBuf,
}

impl EpicLocks {
    #[must_use]
    pub fn new(dir: &Path, kind: ForgeKind, host: &str, epic: &str) -> Self {
        let name = epic_lock_name(kind, host, epic);
        Self {
            write: dir.join(format!("{name}.write")),
            looping: dir.join(format!("{name}.loop")),
        }
    }
}

/// The write lock's line: `<pid> <verb> of <epic> <session key>`, then the
/// process's start.
#[must_use]
pub fn write_line(verb: &str, epic: &str, key: &str) -> String {
    let pid = std::process::id();
    started(pid, &format!("{pid} {verb} of {epic} {key}"))
}

/// Hold the write lock at `path` as [`wait_for`] does.
///
/// # Errors
/// Names the holder's line when the wait runs out.
pub async fn hold(pace: &Pace, path: &Path, line: &str) -> Result<(), String> {
    if wait_for(pace, path, line).await? {
        return Ok(());
    }
    let holder = fs::read_to_string(path).unwrap_or_default();
    Err(format!(
        "the epic's lock {} is held by {}: the epic is left as it is",
        path.display(),
        holder::shown(&holder)
    ))
}

/// Take the lock at `path`, polling every second for up to 300 seconds of
/// `pace`. Returns false when a live holder still has it then.
pub(super) async fn wait_for(pace: &Pace, path: &Path, line: &str) -> Result<bool, String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("{} has no directory", path.display()))?;
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let start = pace.now();
    loop {
        if try_lock(path, line)? {
            return Ok(true);
        }
        let waited = u64::try_from(pace.now() - start).unwrap_or(0);
        if waited >= limits::EPIC_LOCK_WAIT_SECONDS {
            return Ok(false);
        }
        pace.sleep(limits::EPIC_LOCK_POLL_SECONDS).await;
    }
}

/// [`hold`] from synchronous code, on a runtime of its own.
///
/// # Errors
/// As [`hold`].
pub fn hold_blocking(pace: &Pace, path: &Path, line: &str) -> Result<(), String> {
    LarchRuntime::current_thread()
        .map_err(|error| error.to_string())?
        .block_on(hold(pace, path, line))
}

/// The command names passed over when finding the loop's process: shells
/// and the wrappers that run a command, so `scripts/larch.sh` and the Bash
/// tool's shell are passed over and the operator's Claude Code is found.
pub const PASSED_OVER: [&str; 11] = [
    "sh", "bash", "zsh", "dash", "ash", "ksh", "mksh", "busybox", "env", "nice", "nohup",
];

/// What the loop lock asks about processes.
pub trait Processes {
    fn alive(&self, pid: u32) -> bool;
    /// The start time `ps` gives, or `None` when it gives none.
    fn start_time(&self, pid: u32) -> Option<String>;
    fn parent(&self, pid: u32) -> Option<u32>;
    /// The command name: the base name of its first word, without a login
    /// shell's leading `-`.
    fn name(&self, pid: u32) -> Option<String>;
}

/// The machine's processes, through `ps`.
pub struct SystemProcesses {
    host: SystemProcessIdentityHost,
}

impl SystemProcesses {
    #[must_use]
    pub fn new() -> Self {
        Self {
            host: SystemProcessIdentityHost::new(),
        }
    }

    fn identity(&self, pid: u32) -> Option<(String, String)> {
        let pid = i32::try_from(pid).ok()?;
        let IdentityProbeOutput::Stdout(stdout) = self.host.probe_ps_identity(pid) else {
            return None;
        };
        let identity = parse_ps_identity(pid, 0, &stdout, "")?;
        Some((identity.start_time, identity.command_signature))
    }
}

impl Processes for SystemProcesses {
    fn alive(&self, pid: u32) -> bool {
        alive(pid)
    }

    fn start_time(&self, pid: u32) -> Option<String> {
        self.identity(pid)
            .map(|(start, _)| start)
            .filter(|start| !start.is_empty())
    }

    fn parent(&self, pid: u32) -> Option<u32> {
        let parent = self.host.parent_of(i32::try_from(pid).ok()?)?;
        u32::try_from(parent).ok()
    }

    fn name(&self, pid: u32) -> Option<String> {
        let (_, command) = self.identity(pid)?;
        let first = command.split_whitespace().next()?;
        let base = first.rsplit('/').next().unwrap_or(first);
        Some(base.trim_start_matches('-').to_owned())
    }
}

/// The loop's process: the nearest ancestor of `from` whose command name is
/// none of [`PASSED_OVER`].
///
/// # Errors
/// Fails when an ancestor has no parent to read.
pub fn find_loop_process(from: u32, processes: &dyn Processes) -> Result<u32, String> {
    let mut pid = from;
    for _ in 0..64 {
        let parent = processes
            .parent(pid)
            .filter(|parent| *parent > 0)
            .ok_or_else(|| format!("the loop's process cannot be found: no parent of {pid}"))?;
        let name = processes.name(parent).unwrap_or_default();
        if !PASSED_OVER.contains(&name.as_str()) {
            return Ok(parent);
        }
        pid = parent;
    }
    Err("the loop's process cannot be found: too many shells".to_owned())
}

/// The loop lock's line: `<pid>\t<start time or ->\t<loop directory>\t<mark>`.
#[must_use]
pub fn loop_line(pid: u32, start: Option<&str>, dir: &Path, mark: &str) -> String {
    format!(
        "{pid}\t{}\t{}\t{mark}\n",
        start.unwrap_or("-"),
        dir.display()
    )
}

/// The pid, start time, and loop directory a loop lock's line names.
fn parse_loop_line(text: &str) -> Option<(u32, String, String)> {
    let mut cells = text.trim_end_matches('\n').split('\t');
    let pid = cells.next()?.parse().ok()?;
    let start = cells.next()?.to_owned();
    let dir = cells.next()?.to_owned();
    Some((pid, start, dir))
}

/// Who holds a loop lock, as `loop-start` judges it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoopHolder {
    /// No lock, the loop's own process, a process that is gone, or a pid now
    /// held by a process started later: the start takes the lock.
    Free,
    /// Another loop's live process: the start is refused.
    Live { pid: u32, dir: String },
}

/// Judge the loop lock's `line` for the loop whose process is `own`.
#[must_use]
pub fn loop_holder(line: Option<&str>, own: u32, processes: &dyn Processes) -> LoopHolder {
    let Some((pid, start, dir)) = line.and_then(parse_loop_line) else {
        return LoopHolder::Free;
    };
    if pid == own || !processes.alive(pid) {
        return LoopHolder::Free;
    }
    let recorded = Some(start.as_str()).filter(|start| *start != "-");
    if holder::replaced(recorded, processes.start_time(pid).as_deref()) {
        LoopHolder::Free
    } else {
        LoopHolder::Live { pid, dir }
    }
}

/// Write `text` to `path` whole, through a file beside it renamed into place.
fn put(path: &Path, text: &str) -> Result<(), String> {
    let temporary = path.with_extension(format!("loop-new-{}", std::process::id()));
    fs::write(&temporary, text).map_err(|error| format!("{}: {error}", temporary.display()))?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!("{}: {error}", path.display())
    })
}

/// Set the loop lock back to `earlier` (none removes it), only while it still
/// holds `line`.
fn restore(path: &Path, line: &str, earlier: Option<&str>) -> Result<(), String> {
    if fs::read_to_string(path).ok().as_deref() != Some(line) {
        return Ok(());
    }
    earlier.map_or_else(
        || fs::remove_file(path).map_err(|error| format!("{}: {error}", path.display())),
        |text| put(path, text),
    )
}

/// A loop lock this `loop-start` took: put back when the start fails.
#[derive(Clone, Debug)]
pub struct TakenLoop {
    locks: EpicLocks,
    line: String,
    earlier: Option<String>,
    write_line: String,
}

/// The loop's process and how to stop: what `take_loop` needs besides the
/// files.
pub struct LoopStart<'a> {
    pub epic: &'a str,
    pub dir: &'a Path,
    pub own: u32,
    pub processes: &'a dyn Processes,
    /// Whether a signal asked this start to stop.
    pub stopped: &'a dyn Fn() -> bool,
}

/// Take the epic's loop lock under its write lock, or refuse while another
/// loop's live process holds it.
///
/// # Errors
/// Refuses a live loop of the epic; fails when stopped, putting the lock
/// back, or when the write lock can't be had.
pub fn take_loop(pace: &Pace, locks: &EpicLocks, start: &LoopStart) -> Result<TakenLoop, String> {
    let write_line = write_line("loop-start", start.epic, "-");
    hold_blocking(pace, &locks.write, &write_line)?;
    let result = take_held(locks, start, &write_line);
    unlock(&locks.write, &write_line);
    result
}

fn take_held(locks: &EpicLocks, start: &LoopStart, write: &str) -> Result<TakenLoop, String> {
    let earlier = fs::read_to_string(&locks.looping).ok();
    if let LoopHolder::Live { pid, dir } =
        loop_holder(earlier.as_deref(), start.own, start.processes)
    {
        return Err(format!(
            "a live loop of {} runs: process {pid}, loop {dir}, holds {}. Go on in that session, or end it first: a loop whose process is gone is taken over",
            start.epic,
            locks.looping.display()
        ));
    }
    if (start.stopped)() {
        return Err("stopped before taking the loop's lock".to_owned());
    }
    let mark = format!("{}.{}", std::process::id(), uuid::Uuid::new_v4().simple());
    let line = loop_line(
        start.own,
        start.processes.start_time(start.own).as_deref(),
        start.dir,
        &mark,
    );
    put(&locks.looping, &line)?;
    let taken = TakenLoop {
        locks: locks.clone(),
        line,
        earlier,
        write_line: write.to_owned(),
    };
    if (start.stopped)() {
        restore(&taken.locks.looping, &taken.line, taken.earlier.as_deref())?;
        return Err("stopped while taking the loop's lock: it is put back".to_owned());
    }
    Ok(taken)
}

impl TakenLoop {
    /// Put the loop lock back as this start found it, under the write lock,
    /// only while it still holds this start's line.
    ///
    /// # Errors
    /// Fails when the write lock can't be had or the lock can't be written.
    pub fn put_back(&self, pace: &Pace) -> Result<(), String> {
        hold_blocking(pace, &self.locks.write, &self.write_line)?;
        let result = restore(&self.locks.looping, &self.line, self.earlier.as_deref());
        unlock(&self.locks.write, &self.write_line);
        result
    }
}

/// Let go of the loop lock when it holds the loop process `own`, under the
/// write lock. Returns whether it was let go.
///
/// # Errors
/// Fails when the write lock can't be had or the lock can't be removed.
pub fn release_loop(pace: &Pace, locks: &EpicLocks, epic: &str, own: u32) -> Result<bool, String> {
    let write = write_line("loop-end", epic, "-");
    hold_blocking(pace, &locks.write, &write)?;
    let holds = fs::read_to_string(&locks.looping)
        .ok()
        .and_then(|text| parse_loop_line(&text))
        .is_some_and(|(pid, _, _)| pid == own);
    let result = if holds {
        fs::remove_file(&locks.looping)
            .map(|()| true)
            .map_err(|error| format!("{}: {error}", locks.looping.display()))
    } else {
        Ok(false)
    };
    unlock(&locks.write, &write);
    result
}
