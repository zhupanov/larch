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
    cost::cli::{USAGE_FILE, USAGE_HEADER, UsageRow, parse_usage_row},
    inputs,
    panel_pins::Role,
};
use std::{
    collections::BTreeMap,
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

/// What [`settle`] left outstanding, and the usage file as it left it.
pub(super) struct Outstanding {
    /// Each call under way: its key and assignment.
    pub(super) under_way: Vec<String>,
    /// Each call whose charge is not known to be in the usage file, and why.
    pub(super) unsettled: Vec<String>,
    /// The row of each call under way.
    pub(super) running: Vec<UsageRow>,
    /// The row of each unsettled call, when it is known and the usage file has
    /// it not.
    pub(super) unrecorded: Vec<UsageRow>,
    /// The usage file's text.
    pub(super) usage: std::io::Result<String>,
}

/// Put the row of every ended call of `dir` that is still outstanding into
/// its usage file: the row it kept, or its `lost` row where its process ended
/// without one.
pub(super) fn settle(dir: &Path) -> Outstanding {
    let (mut under_way, mut unsettled, mut running) = (Vec::new(), Vec::new(), Vec::new());
    let mut names = all_file_names(dir).unwrap_or_else(|error| {
        unsettled.push(format!(
            "which calls are outstanding is unread: {}: {error}",
            dir.display()
        ));
        Vec::new()
    });
    names.retain(|name| name.starts_with(PREFIX));
    // Held before any record is read, so no other process settles one between.
    let mut file = (!names.is_empty()).then(|| open_usage(dir));
    let mut records = Vec::new();
    for name in names {
        match ended_row(&dir.join(&name)) {
            Ok(None) => {}
            Ok(Some(record)) if record.live => {
                under_way.push(record.call());
                running.push(record.usage);
            }
            Ok(Some(record)) => records.push((name, record)),
            Err(why) => unsettled.push(format!("a call's record is unread: {why}")),
        }
    }
    // A row that may be cut short is made whole before another goes after it.
    records.sort_by_key(|(_, record)| record.at.unwrap_or(u64::MAX));
    let mut left = Vec::new();
    for (name, record) in records {
        let put = match &mut file {
            Some(Ok(usage)) => put(dir, &name, &record, usage),
            Some(Err(why)) => Err(why.clone()),
            None => continue,
        };
        if let Err(why) = put {
            unsettled.push(format!(
                "the usage of the call {} is not recorded: {why}",
                record.call()
            ));
            left.push((name, record));
            file = Some(Err(why));
        }
    }
    let usage = fs::read_to_string(dir.join(USAGE_FILE));
    let unrecorded = left
        .into_iter()
        .filter(|(name, record)| {
            let now = ended_row(&dir.join(name)).ok().flatten();
            let at = now.map_or(record.at, |now| now.at);
            !at.is_some_and(|at| {
                usage
                    .as_ref()
                    .is_ok_and(|text| holds(text, at, &record.row))
            })
        })
        .map(|(_, record)| record.usage)
        .collect();
    drop(file);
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

/// The calls that `dir`'s ended-call files say ran a CLI and that are not
/// among `known`, a line for each (#9794).
///
/// A call counts by its round, its executing CLI and its attempt, and every
/// call of a round but a vote has the round's one role. A call started before
/// `session`, the key of the run's session, is another session's, its file
/// fetched from the PR.
pub(super) fn unpriced(dir: &Path, session: &str, known: &[&UsageRow]) -> Vec<String> {
    let files = match round_inputs::trusted(dir) {
        Ok(files) => files,
        Err(why) => return vec![format!("which calls ended is unread: {why}")],
    };
    let digits =
        |text: &str| -> String { text.chars().filter(char::is_ascii_digit).take(14).collect() };
    let since = digits(session.split('-').next().unwrap_or_default());
    let mut calls: BTreeMap<(String, &str, &str), Vec<Call<'_>>> = BTreeMap::new();
    for (round, call) in inputs::all_ended(&files) {
        if !call.ran_none && digits(call.start) >= since {
            let key = (round.to_string(), call.by, call.attempt);
            calls.entry(key).or_default().push(call);
        }
    }
    let mut lines = Vec::new();
    for ((round, by, attempt), mut ended) in calls {
        let rows: Vec<&&UsageRow> = known
            .iter()
            .filter(|row| {
                row.role != Role::Discuss
                    && row.round == round
                    && row.reviewer.as_str() == by
                    && row.attempt == attempt
            })
            .collect();
        // Those a row is surely of first, so that what is left has none.
        ended.sort_by_key(|call| !rows.iter().any(|row| row.start == call.start));
        lines.extend(ended.iter().skip(rows.len()).map(|call| {
            format!(
                "no usage is recorded of {by}'s call for {} in round {round}, attempt {attempt}, started {}: {}",
                call.reviewer,
                call.start,
                dir.display()
            )
        }));
    }
    lines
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
            Some((_, true)) => &[][..],
            // Its own first bytes, and nothing after them.
            Some((rest, false)) if line.as_bytes().starts_with(rest) => {
                // By bytes: the cut may be within a character.
                &line.as_bytes()[rest.len()..]
            }
            _ => {
                if !there.ends_with(b"\n") {
                    usage.write_all(b"\n")?;
                }
                let at = usage.seek(SeekFrom::End(0))?;
                let text = format!("at {at}\n{line}{}\n", record.assignment);
                write_durable(dir, name, text.as_bytes(), None).map_err(std::io::Error::other)?;
                line.as_bytes()
            }
        };
        usage.write_all(missing)?;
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
    use super::{PREFIX, Started, settle, unpriced};
    use larch_core::implement_epic::{
        cost::cli::{USAGE_FILE, USAGE_HEADER, UsageRow, parse_usage_row},
        inputs,
    };
    use std::{fs, os::unix::fs::PermissionsExt as _};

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
        for (cut, ended) in [("1-1-1", "9-1-1"), ("9-1-1", "1-1-1")] {
            let scratch = tempfile::tempdir().expect("scratch");
            let dir = scratch.path();
            let before = format!("{USAGE_HEADER}\n");
            let (one, other) = (row("ok", "7"), row("failed", "8"));
            fs::write(dir.join(USAGE_FILE), format!("{before}{}", &one[..20])).expect("usage");
            let record = |name: &str, text: String| {
                fs::write(dir.join(format!("{PREFIX}{name}")), text).expect("record");
            };
            record(cut, format!("at {}\n{one}\n{FOR}\n", before.len()));
            record(ended, format!("ended\n{other}\n{FOR}\n"));
            let left = settle(dir);
            assert_eq!(left.unsettled, [] as [String; 0]);
            assert_eq!(
                left.usage.expect("usage"),
                format!("{before}{one}\n{other}\n")
            );
        }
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

    /// #9794: an ended call with no row is named, by counts: another reviewer's
    /// check by the same CLI is no match for it, and neither an earlier
    /// session's call nor one that ran no CLI is missing.
    #[test]
    fn an_ended_call_without_a_row_is_named() {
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
        ended("codex", AT);
        ended("cursor", "2026-01-01T00:00:09Z");
        ended("codex", "2025-01-01T00:00:00Z");
        keep(inputs::kept_call("record", (1, "codex"), ("codex", 1), AT));
        let known: UsageRow = parse_usage_row(&row("ok", "5")).expect("row");
        let named = |known: &[&UsageRow]| unpriced(dir, "20260101T000000Z-12ab", known);
        assert_eq!(named(&[]).len(), 2);
        let one = named(&[&known]);
        assert_eq!(one.len(), 1);
        assert!(
            one[0].starts_with("no usage is recorded of codex's call for cursor in round 1, attempt 1, started 2026-01-01T00:00:09Z"),
            "{one:?}"
        );
        assert_eq!(named(&[&known, &known]), [] as [String; 0]);
    }
}
