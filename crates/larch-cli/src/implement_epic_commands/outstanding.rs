//! The reviewer calls whose usage row is not in `cli-usage.tsv` yet (#9794).
//!
//! Before a call starts its CLI it writes a record beside the usage file, and
//! no CLI starts without one. The record's first line is its state, its second
//! a usage row: while `open`, the `lost` row that stands for the call if its
//! process ends without another word; then the call's own row, `ended`, and
//! `at <offset>` once its place in the usage file is chosen. The record goes
//! only once its row is durably in the file, so an append cut short anywhere
//! is completed later, once, with no call made again.
//!
//! The process of an `open` record holds a system lock on it, which ends with
//! the process, so a call under way is never taken for a lost one.

use super::{file_names, locks, round_files::write_durable};
use larch_core::implement_epic::cost::cli::{USAGE_FILE, USAGE_HEADER, parse_usage_row};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

/// What a record's name begins with. No run carries a file whose name begins
/// with a dot into another.
const PREFIX: &str = ".cli-call-";

/// A call's own record, held as under way until dropped.
pub(super) struct Started {
    path: PathBuf,
    _lock: File,
}

impl Started {
    /// Record a call that may now start its CLI, `lost` its row if nothing
    /// more is known of it.
    ///
    /// # Errors
    /// The record could not be written, locked and linked into place.
    pub(super) fn begin(dir: &Path, lost: &str) -> Result<Self, String> {
        static CALLS: AtomicU32 = AtomicU32::new(1);
        let call = format!(
            "{}-{}",
            std::process::id(),
            CALLS.fetch_add(1, Ordering::Relaxed)
        );
        let temporary = dir.join(format!(".cli-new-{call}"));
        let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
        let _ = fs::remove_file(&temporary);
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
            .map_err(failed)?;
        // Locked before it can be seen, so it never looks ended.
        let written = file
            .lock()
            .and_then(|()| file.write_all(format!("open\n{lost}\n").as_bytes()))
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                (1_u32..)
                    .map(|k| dir.join(format!("{PREFIX}{call}-{k}")))
                    .find_map(|path| match fs::hard_link(&temporary, &path) {
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                        linked => Some(linked.map(|()| path)),
                    })
                    .unwrap_or_else(|| Err(std::io::Error::other("no free name")))
            });
        let _ = fs::remove_file(&temporary);
        let path = written
            .and_then(|path| sync(dir).map(|()| path))
            .map_err(failed)?;
        Ok(Self { path, _lock: file })
    }

    /// Take the record back: the call is proven to have started no CLI.
    pub(super) fn withdraw(&self) {
        let _ = fs::remove_file(&self.path);
    }

    /// Record the ended call's `row`.
    ///
    /// # Errors
    /// The row is not in the usage file. The record stays, with the row where
    /// it could be kept, for a later [`settle`].
    pub(super) fn finish(&self, dir: &Path, row: &str) -> Result<(), String> {
        let name = file_name(&self.path);
        write_durable(dir, &name, format!("ended\n{row}\n").as_bytes(), None)?;
        let unsettled = settle(dir).unsettled;
        if fs::symlink_metadata(&self.path).is_err() {
            return Ok(());
        }
        Err(unsettled.join("; "))
    }
}

/// What [`settle`] left outstanding.
#[derive(Default)]
pub(super) struct Outstanding {
    /// Each call under way: its key.
    pub(super) under_way: Vec<String>,
    /// Each call whose charge is not in the usage file, and why.
    pub(super) unsettled: Vec<String>,
}

/// Put the row of every ended call of `dir` that is still outstanding into
/// its usage file: the row it kept, or its `lost` row where its process ended
/// without one.
pub(super) fn settle(dir: &Path) -> Outstanding {
    let mut left = Outstanding::default();
    let names: Vec<String> = file_names(dir)
        .into_iter()
        .filter(|name| name.starts_with(PREFIX))
        .collect();
    if names.is_empty() {
        return left;
    }
    let mut usage = open_usage(dir);
    for name in names {
        let path = dir.join(&name);
        let called =
            |row: &str| parse_usage_row(row).map_or_else(|_| name.clone(), |row| row.key());
        match ended_row(&path) {
            Ok(None) => {}
            Ok(Some(Record {
                row, live: true, ..
            })) => left.under_way.push(called(&row)),
            Ok(Some(record)) => {
                let put = usage
                    .as_mut()
                    .map_err(|why| why.clone())
                    .and_then(|usage| put(dir, &name, &record, usage));
                if let Err(why) = put {
                    let call = called(&record.row);
                    left.unsettled.push(format!(
                        "the usage of the call {call} is not recorded: {why}"
                    ));
                }
            }
            Err(why) => left
                .unsettled
                .push(format!("a call's record is unread: {why}")),
        }
    }
    left
}

struct Record {
    row: String,
    /// Where in the usage file the row goes, once chosen.
    at: Option<u64>,
    live: bool,
}

/// Read a record; none once another process has settled it.
fn ended_row(path: &Path) -> Result<Option<Record>, String> {
    let failed = |why: String| format!("{}: {why}", path.display());
    let held = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error.to_string())),
    };
    let free = match held.try_lock() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(error)) => return Err(failed(error.to_string())),
    };
    // Read by its path once the lock is seen free: the call may have replaced
    // the record it held.
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error.to_string())),
    };
    let lines: Vec<&str> = text.lines().collect();
    let [state, row] = *lines.as_slice() else {
        return Err(failed("it is no call's record".to_owned()));
    };
    parse_usage_row(row).map_err(failed)?;
    let at = state.strip_prefix("at ").and_then(|at| at.parse().ok());
    if at.is_none() && !matches!(state, "open" | "ended") {
        return Err(failed(format!("its state `{state}` is unknown")));
    }
    Ok(Some(Record {
        row: row.to_owned(),
        at,
        live: state == "open" && !free,
    }))
}

/// The step's usage file, made with its header where there is none, held
/// until dropped so that rows go in one at a time.
fn open_usage(dir: &Path) -> Result<File, String> {
    let path = dir.join(USAGE_FILE);
    locks::create(&path, &format!("{USAGE_HEADER}\n"))?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Put a record's row into the usage file, unless it is there, and remove the
/// record. The row's place is kept first, so that a later try finds what this
/// one wrote, whole or cut short.
fn put(dir: &Path, name: &str, record: &Record, usage: &mut File) -> Result<(), String> {
    let line = format!("{}\n", record.row);
    let mut write = || -> std::io::Result<()> {
        let mut there = Vec::new();
        usage.seek(SeekFrom::Start(0))?;
        usage.read_to_end(&mut there)?;
        let kept = record
            .at
            .and_then(|at| there.get(usize::try_from(at).ok()?..))
            .map(|rest| (rest, rest.starts_with(line.as_bytes())));
        let missing = match kept {
            Some((_, true)) => "",
            // Its own first bytes, and nothing after them.
            Some((rest, false)) if line.as_bytes().starts_with(rest) => {
                line.get(rest.len()..).unwrap_or_default()
            }
            _ => {
                if !there.ends_with(b"\n") {
                    usage.write_all(b"\n")?;
                }
                let at = usage.seek(SeekFrom::End(0))?;
                let text = format!("at {at}\n{line}");
                write_durable(dir, name, text.as_bytes(), None).map_err(std::io::Error::other)?;
                &line
            }
        };
        usage.write_all(missing.as_bytes())?;
        usage.sync_all()
    };
    write().map_err(|error| format!("{}: {error}", dir.join(USAGE_FILE).display()))?;
    fs::remove_file(dir.join(name))
        .and_then(|()| sync(dir))
        .map_err(|error| format!("{}: {error}", dir.join(name).display()))
}

fn sync(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests;
