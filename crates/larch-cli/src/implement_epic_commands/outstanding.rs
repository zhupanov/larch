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

use super::{file_names, locks, read_optional_file, round_files::write_durable};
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
    let text = read_optional_file(path)?;
    if text.is_empty() && !path.exists() {
        return Ok(None);
    }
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
mod tests {
    use super::{PREFIX, Started, settle};
    use larch_core::implement_epic::cost::cli::{USAGE_FILE, USAGE_HEADER};
    use std::fs;

    fn row(status: &str, tokens: &str) -> String {
        let at = "2026-01-01T00:00:00Z";
        format!(
            "s1\treview\t1\tcodex\t1\tm\t{tokens}\t0\t0\t0\t0\t9\t{at}\t{at}\t{status}\t0\tmetered"
        )
    }

    /// #9794: wherever an append was cut short, a later look completes the row
    /// once; what another call wrote stays; and a call withdrawn leaves nothing.
    #[test]
    fn a_row_cut_short_anywhere_is_completed_once() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let (usage, record) = (dir.join(USAGE_FILE), dir.join(format!("{PREFIX}9-1-1")));
        let before = format!("{USAGE_HEADER}\n{}\n", row("ok", "5"));
        let line = format!("{}\n", row("ok", "7"));
        let whole = format!("{before}{line}");
        let kept = format!("at {}\n{line}", before.len());
        for cut in 0..=line.len() {
            fs::write(&usage, format!("{before}{}", &line[..cut])).expect("usage");
            fs::write(&record, &kept).expect("record");
            for _ in 0..2 {
                assert_eq!(settle(dir).unsettled, [] as [String; 0]);
                assert_eq!(fs::read_to_string(&usage).expect("usage"), whole, "{cut}");
            }
            assert!(!record.exists());
        }
        // Another writer's row is at the place: this one goes after it.
        let other = format!("{before}{}\n", row("late", "8"));
        fs::write(&usage, &other).expect("usage");
        fs::write(&record, &kept).expect("record");
        assert_eq!(settle(dir).unsettled, [] as [String; 0]);
        assert_eq!(
            fs::read_to_string(&usage).expect("usage"),
            format!("{other}{line}")
        );

        let started = Started::begin(dir, &row("lost", "≥0")).expect("started");
        assert_eq!(settle(dir).under_way, ["cli:s1:review:1:codex:1:lost"]);
        started.withdraw();
        let left = settle(dir);
        assert!(left.under_way.is_empty() && left.unsettled.is_empty());
        fs::write(&record, "at x\n").expect("record");
        assert_eq!(settle(dir).unsettled.len(), 1);
        assert!(Started::begin(&dir.join("none"), "x").is_err());
    }
}
