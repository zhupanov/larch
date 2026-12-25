//! The reviewer calls whose usage row is not in `cli-usage.tsv` yet (#9794).
//!
//! Before a call starts its CLI it writes a record beside the usage file, and
//! no CLI starts without one. The record's last line is the call's assignment,
//! which no usage row has, its first the record's state, and its second a usage
//! row: while `open`, the `lost` row that stands for the call if its
//! process ends without another word; then the call's own row, `ended`, and
//! `at <offset>` once its place in the usage file is chosen. The record goes
//! only once its row is durably in the file, so an append cut short anywhere
//! is completed later, once, with no call made again.
//!
//! The process of an `open` record holds a system lock on it, which ends with
//! the process, so a call under way is never taken for a lost one.

use super::{all_file_names, locks, read_optional_file, round_files::write_durable, round_inputs};
use larch_core::implement_epic::{
    calls::Call,
    cost::cli::{LOST, USAGE_FILE, USAGE_HEADER, UsageRow, parse_usage_row},
    inputs,
    panel_pins::Role,
};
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
    assignment: String,
    _lock: File,
}

impl Started {
    /// Record a call that may now start its CLI: `lost`, its row if nothing
    /// more is known of it, and its `assignment`, one line.
    ///
    /// # Errors
    /// The record could not be written, locked and linked into place.
    pub(super) fn begin(dir: &Path, lost: &str, assignment: &str) -> Result<Self, String> {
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
            .and_then(|()| file.write_all(format!("open\n{lost}\n{assignment}\n").as_bytes()))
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
        Ok(Self {
            path,
            assignment: assignment.to_owned(),
            _lock: file,
        })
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
        let text = format!("ended\n{row}\n{}\n", self.assignment);
        write_durable(dir, &name, text.as_bytes(), None)?;
        let unsettled = settle(dir).unsettled;
        if fs::symlink_metadata(&self.path).is_err() {
            return Ok(());
        }
        Err(unsettled.join("; "))
    }
}

/// A call whose row is not in the usage file: the row, and whose part of the
/// round the call fills.
pub(super) struct Known {
    pub(super) row: UsageRow,
    pub(super) reviewer: String,
}

/// What [`settle`] left outstanding, and the usage file as it left it.
pub(super) struct Outstanding {
    /// Each call under way: its key and assignment.
    pub(super) under_way: Vec<String>,
    /// Each call whose charge is not known to be in the usage file, and why.
    pub(super) unsettled: Vec<String>,
    /// The row of each call under way.
    pub(super) running: Vec<Known>,
    /// The row of each unsettled call, when it is known and the usage file has
    /// it not.
    pub(super) unrecorded: Vec<Known>,
    /// The usage file's text.
    pub(super) usage: std::io::Result<String>,
}

/// Put the row of every ended call of `dir` that is still outstanding into
/// its usage file: the row it kept, or its `lost` row where its process ended
/// without one.
pub(super) fn settle(dir: &Path) -> Outstanding {
    let remove = |record: &Path| {
        fs::remove_file(record)?;
        record.parent().map_or(Ok(()), sync)
    };
    settle_with(dir, open_usage, remove, |usage| fs::read_to_string(usage))
}

/// [`settle`], the usage file opened and locked by `open`, a settled record
/// durably removed by `remove`, and the usage file as left read by `reread`.
fn settle_with(
    dir: &Path,
    open: impl FnOnce(&Path) -> Result<File, String>,
    remove: impl Fn(&Path) -> std::io::Result<()>,
    reread: impl FnOnce(&Path) -> std::io::Result<String>,
) -> Outstanding {
    let (mut under_way, mut unsettled, mut running) = (Vec::new(), Vec::new(), Vec::new());
    let list = || {
        all_file_names(dir).map(|mut names| {
            names.retain(|name| name.starts_with(PREFIX));
            names
        })
    };
    let mut listed = list();
    let mut file = None;
    if listed.as_ref().is_ok_and(|names| !names.is_empty()) {
        file = Some(open(dir));
        // Again once the file is held: until then another call may have begun
        // to append its row.
        listed = list();
    }
    let names = listed.unwrap_or_else(|error| {
        unsettled.push(format!(
            "which calls are outstanding is unread: {}: {error}",
            dir.display()
        ));
        Vec::new()
    });
    let mut records = Vec::new();
    for name in names {
        match ended_row(&dir.join(&name)) {
            Ok(None) => {}
            Ok(Some(record)) if record.live => {
                under_way.push(record.call());
                running.push(record.known());
            }
            Ok(Some(record)) => records.push((name, record)),
            Err(why) => unsettled.push(format!("a call's record is unread: {why}")),
        }
    }
    let all_read = unsettled.is_empty();
    let mut fault = None;
    // Held until the file is read again below, whatever fails.
    let mut held = None;
    match file {
        Some(Ok(mut file)) => {
            match read_usage(dir, &mut file) {
                // A row that may be cut short is made whole before another
                // goes after it.
                Ok(there) => records.sort_by_key(|(_, record)| !record.begun(&there)),
                Err(why) => fault = Some(why),
            }
            held = Some(file);
        }
        Some(Err(why)) => fault = Some(why),
        None => {}
    }
    let mut left = Vec::new();
    for (name, mut record) in records {
        let put = match (&fault, &mut held) {
            (Some(why), _) => Err(why.clone()),
            (None, Some(usage)) => put(dir, &name, &mut record, usage, all_read).and_then(|()| {
                let path = dir.join(&name);
                remove(&path).map_err(|error| format!("{}: {error}", path.display()))
            }),
            (None, None) => continue,
        };
        if let Err(why) = put {
            unsettled.push(format!(
                "the usage of the call {} is not recorded: {why}",
                record.call()
            ));
            left.push(record);
            fault = Some(why);
        }
    }
    let usage = reread(&dir.join(USAGE_FILE));
    drop(held);
    let unrecorded = left
        .iter()
        .filter(|record| {
            !record.at.is_some_and(|at| {
                usage
                    .as_ref()
                    .is_ok_and(|text| holds(text, at, &record.row))
            })
        })
        .map(Record::known)
        .collect();
    Outstanding {
        under_way,
        unsettled,
        running,
        unrecorded,
        usage,
    }
}

/// Whether `text` has the whole line `row` at `at`, its newline or not.
fn holds(text: &str, at: u64, row: &str) -> bool {
    usize::try_from(at)
        .ok()
        .and_then(|at| text.get(at..)?.strip_prefix(row))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\n'))
}

/// The calls that `dir`'s ended-call files say ran a CLI and that have neither
/// a row among `rows` nor one among `outstanding`, a line for each (#9794).
///
/// A row is a call's own by its round, its role, its executing CLI, its
/// attempt and its start, and unless it is `lost` its status too and its end
/// where the call's file names one; an outstanding one also by the reviewer it
/// is for. Each stands for one call. Only a check is made for another
/// reviewer. A call started before `session`, the key of the run's session, is
/// another session's, its file fetched from the PR.
pub(super) fn unpriced<'a>(
    dir: &Path,
    session: &str,
    rows: &'a [UsageRow],
    outstanding: impl Iterator<Item = &'a Known>,
) -> Vec<String> {
    let files = match round_inputs::trusted(dir) {
        Ok(files) => files,
        Err(why) => return vec![format!("which calls ended is unread: {why}")],
    };
    let digits =
        |text: &str| -> String { text.chars().filter(char::is_ascii_digit).take(14).collect() };
    let since = digits(session.split('-').next().unwrap_or_default());
    let mut missing: Vec<(u32, Call<'_>)> = inputs::all_ended(&files)
        .filter(|(_, call)| !call.ran_none && digits(call.start) >= since)
        .collect();
    // A call that fewer rows can be of is given its row first.
    missing.sort_by_key(|(_, call)| (call.end.is_none(), call.by == call.reviewer));
    let mut known: Vec<(Option<&str>, &UsageRow)> = outstanding
        .map(|known| (Some(known.reviewer.as_str()), &known.row))
        .chain(rows.iter().map(|row| (None, row)))
        .filter(|(_, row)| row.role != Role::Discuss)
        .collect();
    // Of calls that started at once, what says most of its own takes it first.
    known.sort_by_key(|(reviewer, row)| (reviewer.is_none(), row.status == LOST));
    for (reviewer, row) in known {
        let own = missing.iter().position(|(round, call)| {
            row.round == round.to_string()
                && call.role.is_none_or(|role| role == row.role)
                && (call.by == call.reviewer || row.role == Role::Check)
                && row.reviewer.as_str() == call.by
                && row.attempt == call.attempt
                && row.start == call.start
                && (row.status == LOST
                    || (call.end.is_none_or(|end| end == row.end) && row.status == call.status))
                && reviewer.is_none_or(|reviewer| reviewer == call.reviewer)
        });
        if let Some(own) = own {
            missing.remove(own);
        }
    }
    missing.sort_by_key(|(round, call)| (*round, call.by, call.attempt, call.start));
    missing
        .iter()
        .map(|(round, call)| {
            format!(
                "no usage is recorded of {}'s call for {} in round {round}, attempt {}, started {}: {}",
                call.by,
                call.reviewer,
                call.attempt,
                call.start,
                dir.display()
            )
        })
        .collect()
}

struct Record {
    row: String,
    usage: UsageRow,
    /// What the call was asked, and for whom a substitute was.
    assignment: String,
    /// Where in the usage file the row goes, once chosen.
    at: Option<u64>,
    live: bool,
}

impl Record {
    /// The call as a line names it.
    fn call(&self) -> String {
        format!("{} {}", self.usage.key(), self.assignment)
    }

    fn known(&self) -> Known {
        let by = self.usage.reviewer.as_str();
        let reviewer = self.assignment.split_once(" for ").map_or(by, |(_, of)| of);
        Known {
            row: self.usage.clone(),
            reviewer: reviewer.to_owned(),
        }
    }

    /// Whether the row's chosen place in the usage file's bytes `there` is
    /// still its own: it holds the row, or its first bytes and nothing more.
    fn begun(&self, there: &[u8]) -> bool {
        let line = format!("{}\n", self.row);
        self.at
            .and_then(|at| there.get(usize::try_from(at).ok()?..))
            .is_some_and(|rest| {
                rest.starts_with(line.as_bytes()) || line.as_bytes().starts_with(rest)
            })
    }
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
    let [state, row, assignment] = *lines.as_slice() else {
        return Err(failed("it is no call's record".to_owned()));
    };
    let usage = parse_usage_row(row).map_err(failed)?;
    let at = state.strip_prefix("at ").and_then(|at| at.parse().ok());
    if at.is_none() && !matches!(state, "open" | "ended") {
        return Err(failed(format!("its state `{state}` is unknown")));
    }
    Ok(Some(Record {
        row: row.to_owned(),
        usage,
        assignment: assignment.to_owned(),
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

/// The held usage file's bytes; what is written next goes after them.
fn read_usage(dir: &Path, usage: &mut File) -> Result<Vec<u8>, String> {
    let mut there = Vec::new();
    usage
        .seek(SeekFrom::Start(0))
        .and_then(|_| usage.read_to_end(&mut there))
        .map_err(|error| format!("{}: {error}", dir.join(USAGE_FILE).display()))?;
    Ok(there)
}

/// Put a record's row durably into the usage file, unless it is there. The
/// row's place is kept first, in the record's file and in `record`, so that a
/// later look finds what this one wrote, whole or cut short.
///
/// # Errors
/// The row may not be there whole. With not `all_read`, a file that ends
/// within a line is left as it is: the line may be of a record that could not
/// be read.
fn put(
    dir: &Path,
    name: &str,
    record: &mut Record,
    usage: &mut File,
    all_read: bool,
) -> Result<(), String> {
    let there = read_usage(dir, usage)?;
    let line = format!("{}\n", record.row);
    let begun = record.at.filter(|_| record.begun(&there));
    if begun.is_none() && !all_read && !there.ends_with(b"\n") {
        return Err(format!(
            "{} ends within a row that may be an unread record's",
            dir.join(USAGE_FILE).display()
        ));
    }
    // By bytes: a cut may be within a character.
    let has = begun
        .and_then(|at| usize::try_from(at).ok())
        .map_or(0, |at| there.len() - at);
    let missing = line.as_bytes().get(has..).unwrap_or_default();
    let mut write = || -> std::io::Result<()> {
        if begun.is_none() {
            if !there.ends_with(b"\n") {
                usage.write_all(b"\n")?;
            }
            let at = usage.seek(SeekFrom::End(0))?;
            record.at = Some(at);
            let text = format!("at {at}\n{line}{}\n", record.assignment);
            write_durable(dir, name, text.as_bytes(), None).map_err(std::io::Error::other)?;
        }
        usage.write_all(missing)?;
        usage.sync_all()
    };
    write().map_err(|error| format!("{}: {error}", dir.join(USAGE_FILE).display()))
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
    use super::{Known, PREFIX, Started, open_usage, settle, settle_with, unpriced};
    use larch_core::implement_epic::{
        cost::cli::{USAGE_FILE, USAGE_HEADER, UsageRow, parse_usage_row},
        inputs,
        panel_pins::Role,
    };
    use sha2::{Digest as _, Sha256};
    use std::{
        fs::{self, File, OpenOptions},
        os::unix::fs::PermissionsExt as _,
        path::Path,
    };

    const AT: &str = "2026-01-01T00:00:00Z";
    const FOR: &str = "assignment 0123456789ab";

    fn row(status: &str, tokens: &str) -> String {
        format!(
            "s1\treview\t1\tcodex\t1\tm\t{tokens}\t0\t0\t0\t0\t9\t{AT}\t{AT}\t{status}\t0\tmetered"
        )
    }

    /// #9794: wherever an append was cut short, within a character too, a
    /// later look completes the row once; what another call wrote stays; and a
    /// call withdrawn leaves nothing.
    #[test]
    fn a_row_cut_short_anywhere_is_completed_once() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let (usage, record) = (dir.join(USAGE_FILE), dir.join(format!("{PREFIX}9-1-1")));
        let before = format!("{USAGE_HEADER}\n{}\n", row("ok", "5"));
        let line = format!("{}\n", row("lost", "≥7"));
        let whole = format!("{before}{line}");
        let kept = format!("at {}\n{line}{FOR}\n", before.len());
        for cut in 0..=line.len() {
            fs::write(
                &usage,
                [before.as_bytes(), &line.as_bytes()[..cut]].concat(),
            )
            .expect("usage");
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

        let started = Started::begin(dir, &row("lost", "≥0"), FOR).expect("started");
        assert_eq!(
            settle(dir).under_way,
            [format!("cli:s1:review:1:codex:1:lost {FOR}")]
        );
        started.withdraw();
        let left = settle(dir);
        assert!(left.under_way.is_empty() && left.unsettled.is_empty());
        fs::write(&record, "at x\n").expect("record");
        assert_eq!(settle(dir).unsettled.len(), 1);
        assert!(Started::begin(&dir.join("none"), "x", FOR).is_err());
        // A directory that can't be listed may hide calls.
        assert_eq!(settle(&dir.join("none")).unsettled.len(), 1);
    }

    /// #9794: a row cut short is made whole before another call's goes after
    /// it, whichever record comes first by name.
    #[test]
    fn a_cut_row_is_completed_before_another_is_appended() {
        let place = format!("at {}", USAGE_HEADER.len() + 1);
        for (cut, ended, state) in [
            ("1-1-1", "9-1-1", "ended"),
            ("9-1-1", "1-1-1", "ended"),
            // The same place, which the other row did not get.
            ("1-1-1", "9-1-1", place.as_str()),
            ("9-1-1", "1-1-1", place.as_str()),
        ] {
            let scratch = tempfile::tempdir().expect("scratch");
            let dir = scratch.path();
            let before = format!("{USAGE_HEADER}\n");
            let (one, other) = (row("ok", "7"), row("failed", "8"));
            fs::write(dir.join(USAGE_FILE), format!("{before}{}", &one[..30])).expect("usage");
            let record = |name: &str, text: String| {
                fs::write(dir.join(format!("{PREFIX}{name}")), text).expect("record");
            };
            record(cut, format!("at {}\n{one}\n{FOR}\n", before.len()));
            record(ended, format!("{state}\n{other}\n{FOR}\n"));
            let left = settle(dir);
            assert_eq!(left.unsettled, [] as [String; 0]);
            assert_eq!(
                left.usage.expect("usage"),
                format!("{before}{one}\n{other}\n")
            );
        }
    }

    /// #9794: a call that begins its append after the first look at the
    /// directory, before the file is held, has its cut row completed first.
    #[test]
    fn a_row_cut_before_the_file_is_held_is_completed_first() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let before = format!("{USAGE_HEADER}\n");
        let (one, other) = (row("ok", "7"), row("failed", "8"));
        let record = |name: &str, text: String| {
            fs::write(dir.join(format!("{PREFIX}{name}")), text).expect("record");
        };
        record("9-1-1", format!("ended\n{other}\n{FOR}\n"));
        let left = settle_with(
            dir,
            |dir| {
                fs::write(dir.join(USAGE_FILE), format!("{before}{}", &one[..30])).expect("usage");
                record("1-1-1", format!("at {}\n{one}\n{FOR}\n", before.len()));
                open_usage(dir)
            },
            |path| fs::remove_file(path),
            |usage| fs::read_to_string(usage),
        );
        assert_eq!(left.unsettled, [] as [String; 0]);
        assert_eq!(
            left.usage.expect("usage"),
            format!("{before}{one}\n{other}\n")
        );
    }

    /// #9794: no row goes after a cut one while a record that may own it can't
    /// be read; its charge is given meanwhile. Once read, both rows are whole.
    #[test]
    fn a_cut_row_of_an_unread_record_holds_the_others_back() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let before = format!("{USAGE_HEADER}\n");
        let (one, other) = (row("ok", "7"), row("failed", "8"));
        let cut = format!("{before}{}", &one[..30]);
        let owner = dir.join(format!("{PREFIX}1-1-1"));
        fs::write(dir.join(USAGE_FILE), &cut).expect("usage");
        fs::write(&owner, "at x\n").expect("record");
        fs::write(
            dir.join(format!("{PREFIX}9-1-1")),
            format!("ended\n{other}\n{FOR}\n"),
        )
        .expect("record");
        for _ in 0..2 {
            let left = settle(dir);
            assert_eq!(left.unsettled.len(), 2, "{:?}", left.unsettled);
            assert_eq!(left.unrecorded.len(), 1);
            assert_eq!(left.usage.expect("usage"), cut);
        }
        fs::write(&owner, format!("at {}\n{one}\n{FOR}\n", before.len())).expect("record");
        let left = settle(dir);
        assert_eq!(left.unsettled, [] as [String; 0]);
        assert_eq!(
            left.usage.expect("usage"),
            format!("{before}{one}\n{other}\n")
        );
    }

    /// #9794: a row whose append is durable is in the usage file alone, even
    /// when its record's removal then fails, before or after the record goes.
    #[test]
    fn a_row_whose_cleanup_fails_is_given_once() {
        for goes in [true, false] {
            let scratch = tempfile::tempdir().expect("scratch");
            let dir = scratch.path();
            let one = row("ok", "7");
            fs::write(
                dir.join(format!("{PREFIX}1-1-1")),
                format!("ended\n{one}\n{FOR}\n"),
            )
            .expect("record");
            let remove = |path: &Path| {
                if goes {
                    fs::remove_file(path)?;
                }
                Err(std::io::Error::other("no sync"))
            };
            let left = settle_with(dir, open_usage, remove, |usage| fs::read_to_string(usage));
            assert_eq!(left.unsettled.len(), 1);
            assert_eq!(left.unrecorded.len(), 0);
            let whole = format!("{USAGE_HEADER}\n{one}\n");
            assert_eq!(left.usage.expect("usage"), whole);
            let left = settle(dir);
            assert_eq!(left.unsettled, [] as [String; 0]);
            assert_eq!(left.usage.expect("usage"), whole);
        }
    }

    /// #9794: when the held file's first read fails, no other settler gets in
    /// before the rows are reconciled, so the charge is given once.
    #[test]
    fn a_failed_first_read_keeps_other_settlers_out() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let one = row("ok", "7");
        let whole = format!("{USAGE_HEADER}\n{one}\n");
        fs::write(
            dir.join(format!("{PREFIX}1-1-1")),
            format!("ended\n{one}\n{FOR}\n"),
        )
        .expect("record");
        let unreadable = |dir: &Path| {
            drop(open_usage(dir)?);
            let file = OpenOptions::new().write(true).open(dir.join(USAGE_FILE));
            let file = file.expect("write-only");
            file.lock().expect("held");
            Ok(file)
        };
        let left = settle_with(
            dir,
            unreadable,
            |path| fs::remove_file(path),
            |usage| {
                // Another settler goes ahead here if it can.
                if File::open(usage)?.try_lock().is_ok() {
                    assert_eq!(settle(dir).usage?, whole);
                }
                fs::read_to_string(usage)
            },
        );
        assert_eq!(left.unsettled.len(), 1);
        assert_eq!(left.unrecorded.len(), 1);
        assert_eq!(left.usage.expect("usage"), format!("{USAGE_HEADER}\n"));
        let left = settle(dir);
        assert_eq!(left.unsettled, [] as [String; 0]);
        assert_eq!(left.unrecorded.len(), 0);
        assert_eq!(left.usage.expect("usage"), whole);
    }

    /// #9794: a row that can't be written is given for its charge, unless the
    /// usage file has it, whole or cut just before its newline.
    #[test]
    fn a_row_that_stays_unsettled_is_given_once() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let usage = dir.join(USAGE_FILE);
        let (before, one) = (format!("{USAGE_HEADER}\n"), row("ok", "7"));
        fs::write(
            dir.join(format!("{PREFIX}1-1-1")),
            format!("at {}\n{one}\n{FOR}\n", before.len()),
        )
        .expect("record");
        for (there, given) in [
            (String::new(), 1),
            (one[..20].to_owned(), 1),
            (one.clone(), 0),
            (format!("{one}\n"), 0),
        ] {
            let _ = fs::remove_file(&usage);
            fs::write(&usage, format!("{before}{there}")).expect("usage");
            let mode = fs::Permissions::from_mode(0o444);
            fs::set_permissions(&usage, mode).expect("read-only");
            let left = settle(dir);
            assert_eq!(left.unsettled.len(), 1, "{there}");
            assert_eq!(left.unrecorded.len(), given, "{there}");
        }
    }

    /// #9794: an ended call is named unless a row or an outstanding record is
    /// its own; an earlier session's call and one that ran no CLI are not
    /// missing.
    #[test]
    fn an_ended_call_without_a_row_is_named() {
        const LATER: &str = "2026-01-01T00:00:09Z";
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let keep = |(name, text): (String, String)| fs::write(dir.join(name), text).expect("file");
        let ended = |reviewer: &str, start: &str| {
            keep(inputs::ended_call(
                "record",
                (1, reviewer),
                ("codex", 1),
                (start, start),
                "ok",
            ));
        };
        ended("codex", LATER);
        ended("cursor", AT);
        ended("codex", "2025-01-01T00:00:00Z");
        keep(inputs::kept_call("record", (1, "codex"), ("codex", 1), AT));
        let at = |status: &str, start: &str| -> UsageRow {
            parse_usage_row(&row(status, "5").replace(AT, start)).expect("row")
        };
        let check = |status: &str, start: &str| UsageRow {
            role: Role::Check,
            ..at(status, start)
        };
        let live = |reviewer: &str, start: &str| Known {
            row: check("lost", start),
            reviewer: reviewer.to_owned(),
        };
        let named = |rows: &[UsageRow], outstanding: &[Known]| -> Vec<String> {
            unpriced(dir, "20260101T000000Z-12ab", rows, outstanding.iter())
                .iter()
                .map(|line| {
                    let (call, _) = line.rsplit_once(": ").expect("a directory");
                    call.replace("no usage is recorded of codex's call for ", "")
                })
                .collect()
        };
        let own = &format!("codex in round 1, attempt 1, started {LATER}");
        let stood = &format!("cursor in round 1, attempt 1, started {AT}");
        let none: [String; 0] = [];
        assert_eq!(named(&[], &[]), [stood.as_str(), own.as_str()]);
        // The older substitute's charge is missing while an unrelated call of
        // the same round and attempt has a row or is under way.
        assert_eq!(named(&[at("ok", LATER)], &[]), [stood.as_str()]);
        assert_eq!(named(&[], &[live("codex", LATER)]), [stood.as_str()]);
        let other = "2026-01-01T00:00:30Z";
        let unrelated = [live("codex", other), live("codex", AT)];
        assert_eq!(
            named(&[at("ok", other), at("failed", AT)], &unrelated),
            [stood.as_str(), own.as_str()]
        );
        assert_eq!(named(&[], &[live("cursor", AT)]), [own.as_str()]);
        assert_eq!(named(&[check("lost", AT)], &[]), [own.as_str()]);
        assert_eq!(named(&[check("ok", AT), at("ok", LATER)], &[]), none);
        // Only a check is made for another: a review's row is not its own.
        for status in ["ok", "lost"] {
            assert_eq!(
                named(&[at(status, AT), at("ok", LATER)], &[]),
                [stood.as_str()]
            );
        }
        // Of two calls that started at once, each keeps its own evidence.
        ended("codex", AT);
        assert_eq!(
            named(&[at("ok", AT), at("ok", LATER)], &[live("cursor", AT)]),
            none
        );
    }

    /// #9794: a call's row has the role of the round's record, when the call
    /// is of that record.
    #[test]
    fn a_row_of_another_role_than_the_rounds_is_not_a_calls() {
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let review = parse_usage_row(&row("ok", "5")).expect("row");
        let check = UsageRow {
            role: Role::Check,
            ..review.clone()
        };
        for (role, of_review, of_check) in [("review", 0, 1), ("check", 1, 0), ("after", 1, 0)] {
            let record = inputs::Inputs {
                step: "s1".to_owned(),
                round: 1,
                role: role.to_owned(),
                ..inputs::Inputs::default()
            }
            .text();
            fs::write(dir.join(inputs::Inputs::file(1)), &record).expect("record");
            let call = ("codex", 1);
            let (name, text) = inputs::ended_call(&record, (1, "codex"), call, (AT, AT), "ok");
            let file = dir.join(name);
            fs::write(&file, text).expect("file");
            for (row, missing) in [(&review, of_review), (&check, of_check)] {
                let rows = std::slice::from_ref(row);
                let named = unpriced(dir, "20260101T000000Z-12ab", rows, std::iter::empty());
                assert_eq!(named.len(), missing, "{role}: {named:?}");
            }
            fs::remove_file(file).expect("removed");
        }
    }

    /// #9794: the file of an earlier larch's call names no end, so its row's
    /// end is not compared; a call whose file names one is given its row first.
    #[test]
    fn an_ended_call_that_names_no_end_keeps_its_row() {
        const LATER: &str = "2026-01-01T00:00:09Z";
        let scratch = tempfile::tempdir().expect("scratch");
        let dir = scratch.path();
        let call = |reviewer: &str, end: &str| {
            let by = ("codex", 1);
            inputs::ended_call("record", (1, reviewer), by, (AT, end), "ok").1
        };
        let keep = |reviewer: &str, text: &str| {
            let digest = larch_core::hex_lower(&Sha256::digest(text.as_bytes()));
            let name = format!("inputs-1-{reviewer}-codex-1-{}.md", &digest[..12]);
            fs::write(dir.join(name), text).expect("file");
        };
        let ended = |end: &str| UsageRow {
            role: Role::Check,
            end: end.to_owned(),
            ..parse_usage_row(&row("ok", "5")).expect("row")
        };
        let missing = |rows: &[UsageRow]| {
            unpriced(dir, "20260101T000000Z-12ab", rows, std::iter::empty()).len()
        };
        keep(
            "codex",
            &call("codex", AT).replace(&format!("end: {AT}\n"), ""),
        );
        assert_eq!(missing(&[]), 1);
        assert_eq!(missing(&[ended(LATER)]), 0);
        keep("cursor", &call("cursor", AT));
        assert_eq!(missing(&[ended(LATER)]), 1);
        assert_eq!(missing(&[ended(AT), ended(LATER)]), 0);
        assert_eq!(missing(&[ended(LATER), ended(AT)]), 0);
    }
}
