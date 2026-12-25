//! `continuation-read` under protocol 2 (#9168): carry the step files a
//! continuation names from earlier runs on this machine, then report each
//! carried hand-back the epic's state never recorded.
//!
//! Every file is planned first, under the provenance checks of rule 6, and
//! copied only when no check refused: a refusal copies nothing.

use super::{
    Outcome, Run, Verb,
    cleaning::CLONES,
    ledger::{RUN_TSV, read_pairs},
    read_file,
    recording::RECORDED,
    round_files::{
        CARRIED, RoundLock, listable, lock_seconds, mend_carried, write_carried, write_durable,
    },
    steps::{HANDBACK_RECORDED, check_continuation_for, skill_brief_number},
};
use larch_core::implement_epic::{
    continuation::{Named, never_carried, trim_recorded},
    handback::{
        recording::{self, RecordLine, digest},
        v2::{parse_owner_v2, prepare},
    },
    skill_step,
    table::{StepKind, StepState},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The continuation the run read, kept whole.
pub const CONTINUED: &str = "continued.md";

/// One file to carry.
struct Copy {
    step: String,
    /// The path in the step's directory.
    rel: String,
    bytes: Vec<u8>,
    modified: SystemTime,
}

/// One run directory's plan: its copies and its anomaly lines.
struct Source {
    dir: PathBuf,
    copies: usize,
    notes: Vec<String>,
}

/// A step's subdirectories that are never carried (rule 6): its worker
/// clones and its bgjob process-control files.
const NEVER_CARRIED_DIRS: [&str; 2] = [CLONES, "bgjob"];

/// Whether a path in a step's directory goes through `NEVER_CARRIED_DIRS`, in
/// any letter case.
fn in_never_carried_dir(rel: &str) -> bool {
    rel.split('/').next().is_some_and(|first| {
        NEVER_CARRIED_DIRS
            .iter()
            .any(|dir| dir.eq_ignore_ascii_case(first))
    })
}

fn refused(path: &Path, why: &str) -> String {
    format!("continuation-read refused {}: {why}", path.display())
}

fn modified(path: &Path) -> Result<SystemTime, String> {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Refuse a symlink at any component of `path` below `base`.
fn no_symlink_below(base: &Path, path: &Path) -> Result<(), String> {
    let mut at = base.to_path_buf();
    for part in path.strip_prefix(base).unwrap_or(path).components() {
        at.push(part);
        if fs::symlink_metadata(&at).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(refused(&at, "a symlink"));
        }
    }
    Ok(())
}

/// The plan of every copy, across the run directories in the order the
/// continuation first names them.
struct Plan<'a> {
    run: &'a Run,
    copies: Vec<Copy>,
    /// Whether a newer file replaces the run's own.
    newer: bool,
}

impl Plan<'_> {
    /// Plan one file, unless it is never carried, the run has it already
    /// (with `newer`, as new a one), or an earlier directory gave it (a
    /// `conflict` when the bytes differ).
    fn file(
        &mut self,
        source: &mut Source,
        step: &str,
        rel: &str,
        path: &Path,
        before: Option<jiff::Timestamp>,
    ) -> Result<(), String> {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        // A mark of a record the broken session's checkpoint may not hold.
        if never_carried(name) || self.newer && name == HANDBACK_RECORDED {
            return Ok(());
        }
        let mut bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if name == RECORDED {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            match before.and_then(|time| trim_recorded(&text, time)) {
                Some(kept) => bytes = kept.into_bytes(),
                None => return Ok(()),
            }
        }
        if let Some(first) = self
            .copies
            .iter()
            .find(|copy| copy.step == step && copy.rel == rel)
        {
            if first.bytes != bytes {
                source
                    .notes
                    .push(format!("conflict {step}/{rel} {}", source.dir.display()));
            }
            return Ok(());
        }
        let own = self.run.dir.join("steps").join(step).join(rel);
        if fs::symlink_metadata(&own).is_ok() && !(self.newer && modified(&own)? < modified(path)?)
        {
            return Ok(());
        }
        if !listable(rel) {
            return Err(refused(path, "its name has a line break"));
        }
        self.copies.push(Copy {
            step: step.to_owned(),
            rel: rel.to_owned(),
            bytes,
            modified: modified(path)?,
        });
        source.copies += 1;
        Ok(())
    }

    /// Plan every file under `dir`, subdirectories too, refusing a symlink.
    fn walk(
        &mut self,
        source: &mut Source,
        step: &str,
        prefix: &str,
        dir: &Path,
        before: Option<jiff::Timestamp>,
    ) -> Result<(), String> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if in_never_carried_dir(&rel) {
                continue;
            }
            let kind = fs::symlink_metadata(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?
                .file_type();
            if kind.is_symlink() {
                return Err(refused(&path, "a symlink"));
            }
            if kind.is_dir() {
                if !never_carried(&name) {
                    self.walk(source, step, &rel, &path, before)?;
                }
            } else {
                self.file(source, step, &rel, &path, before)?;
            }
        }
        Ok(())
    }

    /// Plan one run directory's named files, then its named step directories.
    fn source(
        &mut self,
        root: &Path,
        real_root: &Path,
        name: &str,
        named: &[&Named],
    ) -> Result<Option<Source>, String> {
        let dir = root.join(name);
        let mut source = Source {
            dir: dir.clone(),
            copies: 0,
            notes: Vec::new(),
        };
        match fs::symlink_metadata(&dir) {
            Err(_) => {
                source.notes.push(format!("absent {}", dir.display()));
                return Ok(Some(source));
            }
            Ok(meta) if meta.file_type().is_symlink() => return Err(refused(&dir, "a symlink")),
            Ok(_) => {}
        }
        let real = fs::canonicalize(&dir).map_err(|error| refused(&dir, &error.to_string()))?;
        if !real.starts_with(real_root) {
            return Err(refused(&dir, "it resolves outside the run root"));
        }
        if !dir.join(RUN_TSV).is_file() {
            return Ok(None);
        }
        let epic = self.run.epic();
        let their_epic = read_pairs(&dir.join(RUN_TSV))
            .remove("epic")
            .unwrap_or_default();
        if their_epic != epic {
            return Err(refused(
                &dir.join(RUN_TSV),
                &format!("its epic is `{their_epic}`, not this run's `{epic}`"),
            ));
        }
        let earlier = Run { dir: dir.clone() };
        let mut recorded: Vec<String> = earlier
            .table()
            .map_err(|why| refused(&dir, &why))?
            .steps
            .into_iter()
            .map(|step| step.name)
            .collect();
        // A work outside steps (#9184) is the run's when its directory is.
        recorded.extend(earlier.work_keys());
        let before = modified(&dir.join("epic.md"))
            .ok()
            .and_then(|time| jiff::Timestamp::try_from(time).ok());
        for path in named {
            let step_dir = dir.join("steps").join(&path.step);
            if !recorded.contains(&path.step) {
                return Err(refused(&step_dir, "the run records no such step"));
            }
            if path.path.is_empty() || in_never_carried_dir(&path.path) {
                continue;
            }
            let file = step_dir.join(&path.path);
            no_symlink_below(&dir, &file)?;
            match fs::symlink_metadata(&file) {
                Err(_) => source.notes.push(format!(
                    "missing {}/{} {}",
                    path.step,
                    path.path,
                    dir.display()
                )),
                Ok(meta) if meta.is_dir() => {
                    self.walk(&mut source, &path.step, &path.path, &file, before)?;
                }
                Ok(_) => self.file(&mut source, &path.step, &path.path, &file, before)?,
            }
        }
        for path in named.iter().filter(|path| path.path.is_empty()) {
            let step_dir = dir.join("steps").join(&path.step);
            no_symlink_below(&dir, &step_dir)?;
            if step_dir.is_dir() {
                self.walk(&mut source, &path.step, "", &step_dir, before)?;
            }
        }
        Ok(Some(source))
    }

    /// Copy every planned file, keeping its time. A step's `carried` lists
    /// all its copies before the first is there, so a copy cut short at any
    /// point leaves no file that passes for this run's own. Gives a `rebuilt`
    /// line for each list that could not be read.
    fn copy(&self) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        let mut by_step: BTreeMap<&str, Vec<&Copy>> = BTreeMap::new();
        for copy in &self.copies {
            by_step.entry(&copy.step).or_default().push(copy);
        }
        for (step, copies) in by_step {
            let dir = self.run.item_dir(step)?;
            let who = format!("continuation-read of {step}");
            let _lock = RoundLock::take(&dir, &who, lock_seconds()?)?;
            let (mut listed, mended) = mend_carried(&dir)?;
            lines.extend(mended.map(|why| format!("rebuilt {step}/{CARRIED} {why}")));
            for copy in &copies {
                if !listed.contains(&copy.rel) {
                    listed.push(copy.rel.clone());
                }
            }
            write_carried(&dir, &listed)?;
            for copy in copies {
                write_durable(&dir, &copy.rel, &copy.bytes, Some(copy.modified))?;
            }
        }
        Ok(lines)
    }
}

/// `continuation-read --run <run> [--file <f>]` (rules 5 to 7).
///
/// # Errors
/// Refuses a protocol-1 run, a continuation that fails its check, and any
/// carried path rule 6 refuses, copying nothing.
pub fn read(run_dir: &Path, file: Option<&Path>) -> Verb {
    let run = Run::open(run_dir)?;
    if run.protocol()? != 2 {
        return Err(
            "continuation-read is protocol 2's: a protocol-1 run carries nothing".to_owned(),
        );
    }
    let text = match file {
        Some(path) => read_file(path)?,
        None if run.exists("continuation-epic.md") => run.read("continuation-epic.md"),
        None => return Ok(Outcome::ok(vec!["continuation none".to_owned()])),
    };
    let named = check_continuation_for(&run, &text, false)?;
    run.write(CONTINUED, &text)?;
    let mut lines = vec![format!(
        "continuation {}",
        run.dir.join(CONTINUED).display()
    )];
    let root = run
        .dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", run.dir.display()))?;
    let real_root =
        fs::canonicalize(root).map_err(|error| format!("{}: {error}", root.display()))?;
    let own = run
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let mut dirs: Vec<&str> = Vec::new();
    for path in &named {
        if Some(&path.run_dir) != own.as_ref() && !dirs.contains(&path.run_dir.as_str()) {
            dirs.push(&path.run_dir);
        }
    }
    let mut plan = Plan {
        run: &run,
        copies: Vec::new(),
        newer: false,
    };
    let mut sources = Vec::new();
    for name in &dirs {
        let under: Vec<&Named> = named.iter().filter(|path| path.run_dir == *name).collect();
        sources.extend(plan.source(root, &real_root, name, &under)?);
    }
    let rebuilt = plan.copy()?;
    for source in sources {
        if !source.notes.iter().any(|note| note.starts_with("absent ")) {
            lines.push(format!(
                "carried {} {}",
                source.copies,
                source.dir.display()
            ));
        }
        lines.extend(source.notes);
    }
    lines.extend(rebuilt);
    let mut steps: Vec<&str> = Vec::new();
    for path in named
        .iter()
        .filter(|path| Some(&path.run_dir) != own.as_ref())
    {
        if !steps.contains(&path.step.as_str()) {
            steps.push(&path.step);
        }
    }
    lines.extend(ahead(&run, &steps)?);
    Ok(Outcome::ok(lines))
}

/// The run file holding the epic's last checkpoint as `start-run` read it:
/// the start of the session that wrote the state block (its writer line).
pub const LAST_CHECKPOINT: &str = "epic-checkpoint";

/// The epic's last checkpoint as the run read it, from `LAST_CHECKPOINT`.
fn last_checkpoint(run: &Run) -> Option<jiff::Timestamp> {
    run.read(LAST_CHECKPOINT).trim().parse().ok()
}

/// The `ahead` and `invalid` lines (rule 7).
fn ahead(run: &Run, steps: &[&str]) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for step in steps {
        let dir = run.dir.join("steps").join(step);
        let recorded = fs::read_to_string(dir.join(RECORDED)).unwrap_or_default();
        lines.extend(ahead_line(run, step, &dir.join("handback.md"), &recorded)?);
    }
    Ok(lines)
}

/// The `ahead` or `invalid` line of the hand-back `file` of `step`: none when
/// `recorded` replays it, or the epic's state is past it.
fn ahead_line(
    run: &Run,
    step: &str,
    file: &Path,
    recorded: &str,
) -> Result<Option<String>, String> {
    let Ok(bytes) = fs::read(file) else {
        return Ok(None);
    };
    let written = stamp(file)?;
    let digest = digest(&bytes);
    if recorded
        .lines()
        .filter_map(RecordLine::parse)
        .any(|line| line.replays(&digest, written))
    {
        return Ok(None);
    }
    if last_checkpoint(run).is_some_and(|time| written < time) {
        return Ok(None);
    }
    outstanding(run, step, file, bytes)
}

/// The `ahead` or `invalid` line of the hand-back `bytes` of `file`, which no
/// record is known of: none when the state is past the step.
fn outstanding(
    run: &Run,
    step: &str,
    file: &Path,
    bytes: Vec<u8>,
) -> Result<Option<String>, String> {
    let table = run.table()?;
    let Some(row) = table.get(step) else {
        return Ok(None);
    };
    if matches!(
        row.state,
        StepState::Merged | StepState::Done | StepState::Dropped
    ) {
        return Ok(None);
    }
    let checked = String::from_utf8(bytes)
        .map_err(|_| "not UTF-8 text".to_owned())
        .and_then(|text| {
            if row.kind == StepKind::Skill {
                let handback = skill_step::parse_for(&text, step, 2)?;
                return Ok(if handback.finished {
                    "finished"
                } else {
                    "unfinished"
                });
            }
            let handback = prepare(&table, &parse_owner_v2(&text, step)?)?;
            Ok(handback.owner.verdict.as_str())
        });
    Ok(Some(match checked {
        Ok(verdict) => format!(
            "ahead {step} {} {verdict} {}",
            row.state.as_str(),
            file.display()
        ),
        Err(why) => format!("invalid {step} {why}"),
    }))
}

fn stamp(path: &Path) -> Result<jiff::Timestamp, String> {
    jiff::Timestamp::try_from(modified(path)?).map_err(|error| error.to_string())
}

/// Whether the run `of` accounted for the hand-back of `digest`, last written
/// at `written`: it recorded it, `kept` saying whether a checkpoint after the
/// record must have kept that, or moved it aside.
fn accounted(of: &Run, step: &str, digest: &str, written: jiff::Timestamp, kept: bool) -> bool {
    let dir = of.dir.join("steps").join(step);
    let time = |name: &str| stamp(&of.dir.join(name)).ok();
    let same = |name: &str| {
        fs::read(dir.join(name)).is_ok_and(|bytes| recording::digest(&bytes) == digest)
    };
    let recorded = fs::read_to_string(dir.join(RECORDED)).unwrap_or_default();
    let checkpoint = time("epic.md");
    let recorded = if kept {
        checkpoint
            .and_then(|time| trim_recorded(&recorded, time))
            .unwrap_or_default()
    } else {
        recorded
    };
    if recorded
        .lines()
        .filter_map(RecordLine::parse)
        .any(|line| line.replays(digest, written))
    {
        return true;
    }
    // `skill-record` keeps no digest. Its mark, in whole seconds, counts in
    // the run that made it; a later skill brief follows a record of the last
    // agent's hand-back.
    let mark = fs::read_to_string(dir.join(HANDBACK_RECORDED))
        .ok()
        .and_then(|text| text.trim().parse::<jiff::Timestamp>().ok())
        .or_else(|| {
            let number = skill_brief_number(&dir);
            (number > 1)
                .then(|| stamp(&dir.join(format!("brief-skill-{number}.md"))).ok())
                .flatten()
        });
    let started = read_pairs(&of.dir.join(RUN_TSV))
        .get("started")
        .and_then(|text| text.parse::<jiff::Timestamp>().ok());
    if let (Some(mark), Some(started)) = (mark, started)
        && of.table().is_ok_and(|table| {
            table
                .get(step)
                .is_some_and(|row| row.kind == StepKind::Skill)
        })
        && mark.as_second() >= started.as_second().max(written.as_second())
        && (!kept || checkpoint.is_some_and(|time| mark.as_second() < time.as_second()))
        && same("handback.md")
    {
        return true;
    }
    // The file moved aside, not a later one with the same text.
    let aside = "handback-changed.md";
    same(aside) && stamp(&dir.join(aside)).is_ok_and(|time| time <= written)
}

/// The `ahead` or `invalid` line of the hand-back a broken session's run `old`
/// left for `step` (#9777), and whether [`carry_step`] has still to bring it
/// into `run`. None once `run` holds a newer one, or a run accounted for it:
/// `old`, `run`, or one of the runs `between` them.
///
/// The epic's last checkpoint accounts for none: it says when a session wrote
/// the state, not that this hand-back is in it.
///
/// # Errors
/// Names a file that can't be read.
pub fn left_handback(
    run: &Run,
    old: &Run,
    between: &[Run],
    step: &str,
) -> Result<Option<(String, bool)>, String> {
    let theirs = old.dir.join("steps").join(step).join("handback.md");
    let dir = run.dir.join("steps").join(step);
    let own = dir.join("handback.md");
    if !theirs.is_file() {
        return Ok(None);
    }
    let mut to_carry = true;
    if own.is_file() {
        let (own_time, time) = (modified(&own)?, modified(&theirs)?);
        if own_time > time {
            return Ok(None);
        }
        to_carry = own_time < time;
    } else if dir.join("handback-changed.md").is_file()
        && fs::read_to_string(dir.join(CARRIED))
            .is_ok_and(|text| text.lines().any(|line| line == "handback.md"))
    {
        // Listed alone, it may be a copy cut short before the file was there.
        return Ok(None);
    }
    let bytes = fs::read(&theirs).map_err(|error| format!("{}: {error}", theirs.display()))?;
    let (digest, written) = (digest(&bytes), stamp(&theirs)?);
    let kept = |of: &Run| accounted(of, step, &digest, written, true);
    if kept(old) || between.iter().any(kept) || accounted(run, step, &digest, written, false) {
        return Ok(None);
    }
    let file = if to_carry { &theirs } else { &own };
    Ok(outstanding(run, step, file, bytes)?.map(|line| (line, to_carry)))
}

/// Carry the directory of `step` from a broken session's run `old` into `run`,
/// each file newer there than here.
///
/// # Errors
/// As [`read`], copying nothing.
pub fn carry_step(run: &Run, old: &Run, step: &str) -> Result<Vec<String>, String> {
    let no_root = || format!("{} has no run root", old.dir.display());
    let root = old.dir.parent().ok_or_else(no_root)?;
    let name = old.dir.file_name().ok_or_else(no_root)?.to_string_lossy();
    let real_root =
        fs::canonicalize(root).map_err(|error| format!("{}: {error}", root.display()))?;
    let named = Named {
        run_dir: name.to_string(),
        step: step.to_owned(),
        path: String::new(),
    };
    let mut plan = Plan {
        run,
        copies: Vec::new(),
        newer: true,
    };
    let source = plan.source(root, &real_root, &name, &[&named])?;
    let mut lines = plan.copy()?;
    if let Some(source) = source {
        lines.insert(
            0,
            format!("carried {} {}", source.copies, source.dir.display()),
        );
        lines.extend(source.notes);
    }
    Ok(lines)
}
