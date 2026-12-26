//! Round files on a PR under protocol 2 (#9178): every file of a step's
//! review is posted on a PR of the step as soon as it is written and read
//! back from every PR of the step; only the run's own account counts, and a
//! fixed rule says which comment of a name counts. Round numbers are reserved
//! under the step's round lock, so no number is given twice.
//!
//! Under protocol 1, `round`, `round-post` and `round-fetch` are version 58's,
//! in `steps`.

use super::{
    Outcome, RoundAdoptArgs, RoundArgs, RoundFetchArgs, RoundPostArgs, Run, Verb, all_file_names,
    binding::{is_gitlab, with_forge},
    bindings, checkpoint, file_names, locks,
    posting::{self, Confirmed, UNCONFIRMED_EXIT, Unposted},
    publishing::{Destination, establish, hold_prs},
    round_inputs::drop_foreign,
    unfinished, write_atomic,
};
use larch_adapters::atomic_write_in_with;
use larch_core::implement_epic::{
    caps::REVIEW_CAP, checks::Files, forge::RunForge, handback::recording::digest, holder, inputs,
    publishing::Kind, read_evidence, read_optional, reviewed, rounds,
    settings::round_lock_seconds_setting, table::reference_parts, utc_now,
};
use larch_core::redact_issue_text_outbound;
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write as _},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// The lock's file in the step directory.
const LOCK: &str = ".round.lock";

/// A step's list of the files `continuation-read` carried into it and no
/// fetch verified, one path a line. A file is listed before it is there. The
/// first line is the list's [`GENERATION`].
pub const CARRIED: &str = "carried";

/// Leads the line of a `carried` list that names its writing, a new id each
/// time, so a list replaced twice never passes for the first one. No path in
/// a step begins with `/`.
const GENERATION: &str = "/generation ";

/// A step's `carried` list as one read found it.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct Carried {
    /// The id of its writing: `None` with no list, or one an earlier larch
    /// wrote.
    generation: Option<String>,
    pub(super) names: Vec<String>,
}

/// One step's round files, as a protocol-2 command sees them.
struct Context {
    step: String,
    dir: PathBuf,
    /// The state's PRs of the step, then the given ones not already listed.
    prs: Vec<String>,
    /// The run's migration line names the step (#9141).
    migrated: bool,
}

impl Context {
    fn new(run: &Run, step: &str, extra: &[String]) -> Result<Self, String> {
        let table = run.table()?;
        let row = table
            .get(step)
            .ok_or_else(|| format!("`{step}` is none of the run's steps"))?;
        let mut prs = row.mr.clone();
        for pr in extra {
            check_pr(run, pr)?;
            if !prs.contains(pr) {
                prs.push(pr.clone());
            }
        }
        Ok(Self {
            step: step.to_owned(),
            dir: run.step_dir(step)?,
            prs,
            migrated: checkpoint::migrated(run, step),
        })
    }
}

/// Refuse a PR that is no reference in the epic's forge's form.
pub(super) fn check_pr(run: &Run, pr: &str) -> Result<(), String> {
    let separator = if is_gitlab(&run.epic()) { '!' } else { '#' };
    if reference_parts(pr, separator).is_none() {
        return Err(format!("`{pr}` is no PR reference"));
    }
    Ok(())
}

/// Open a protocol-2 run and its step, or refuse under protocol 1.
fn protocol_two(
    run: &Path,
    step: &str,
    extra: &[String],
    verb: &str,
) -> Result<(Run, Context), String> {
    let run = Run::open(run)?;
    if run.protocol()? != 2 {
        return Err(format!("{verb} is protocol 2's: this run is protocol 1"));
    }
    let context = Context::new(&run, step, extra)?;
    Ok((run, context))
}

/// The round lock's wait, read before any work.
pub(super) fn lock_seconds() -> Result<f64, String> {
    round_lock_seconds_setting(bindings::env)
}

/// The login of the account the run's forge token belongs to.
pub(super) async fn run_account(forge: &dyn RunForge) -> Result<String, String> {
    let account = forge
        .current_user()
        .await
        .map_err(|error| format!("the forge named no current user: {error}"))?;
    if account.login.is_empty() {
        return Err("the forge named no current user".to_owned());
    }
    Ok(account.login)
}

/// The marked comments of `prs`, the first PR's first.
pub(super) async fn comments_of(
    forge: &dyn RunForge,
    prs: &[String],
) -> Result<Vec<rounds::IdComment>, String> {
    let mut comments = Vec::new();
    for pr in prs {
        let read = forge
            .comments(pr)
            .await
            .map_err(|error| format!("{pr}: {error}"))?;
        comments.extend(read.into_iter().map(rounds::IdComment::from));
    }
    Ok(comments)
}

/// Write `rel` below `dir` whole and durably: a crash leaves the file before
/// it or the new one, with its bytes and its time, never a part.
pub(super) fn write_durable(
    dir: &Path,
    rel: &str,
    bytes: &[u8],
    modified: Option<SystemTime>,
) -> Result<(), String> {
    let path = dir.join(rel);
    let failed = |why: String| format!("{}: {why}", path.display());
    let (root, target) = crate::launcher_support::confined_target(&path)
        .ok_or_else(|| failed("no file can be written there".to_owned()))?;
    atomic_write_in_with(&root, &target, true, 0o644, |file| {
        file.write_all(bytes)?;
        modified.map_or(Ok(()), |time| file.set_modified(time))
    })
    .map_err(|error| failed(error.to_string()))
}

/// Whether `carried` can list `rel`: a path of plain names on one line.
pub(super) fn listable(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains(['\n', '\r'])
        && rel
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\0'))
}

/// Whether `line` is a list's first line as [`write_carried`] writes it: 32
/// lowercase hex digits after [`GENERATION`].
fn is_generation(line: &str) -> bool {
    line.strip_prefix(GENERATION).is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    })
}

/// The files the continuation carried into `dir` and no fetch verified. No
/// `carried` file lists none.
///
/// # Errors
/// Names a `carried` file that can't be read, or that no writer wrote whole:
/// then which files are copies is unknown.
pub(super) fn read_carried(dir: &Path) -> Result<Carried, String> {
    let path = dir.join(CARRIED);
    let bad = |why: &str| {
        format!(
            "{}: {why}: which round files are carried copies is unknown, so none counts until `round-fetch` verifies it",
            path.display()
        )
    };
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Carried::default()),
        Err(error) => return Err(bad(&error.to_string())),
        Ok(meta) if !meta.is_file() => return Err(bad("it is no regular file")),
        Ok(_) => {}
    }
    let text = fs::read_to_string(&path).map_err(|error| bad(&error.to_string()))?;
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(bad("its last line is cut short"));
    }
    let mut lines = text.lines().peekable();
    let generation = lines
        .next_if(|line| line.starts_with(GENERATION))
        .map(str::to_owned);
    if generation
        .as_deref()
        .is_some_and(|line| !is_generation(line))
    {
        return Err(bad("its first line holds no generation id"));
    }
    let names: Vec<String> = lines.map(str::to_owned).collect();
    if let Some(line) = names.iter().find(|line| !listable(line)) {
        return Err(bad(&format!("`{}` is no path in the step", line.trim())));
    }
    Ok(Carried { generation, names })
}

/// Whether `dir`'s list names `file` a carried copy no fetch verified.
///
/// # Errors
/// As [`read_carried`].
pub(super) fn is_carried(dir: &Path, file: &str) -> Result<bool, String> {
    Ok(read_carried(dir)?.names.iter().any(|name| name == file))
}

/// Replace `dir`'s list of carried files, as a new generation.
pub(super) fn write_carried(dir: &Path, names: &[String]) -> Result<(), String> {
    let mut text = format!("{GENERATION}{}\n", uuid::Uuid::new_v4().simple());
    for name in names {
        text.push_str(name);
        text.push('\n');
    }
    write_durable(dir, CARRIED, text.as_bytes(), None)
}

/// Write `file` in `dir` as `text`, the PR's comment of it that counts, over a
/// carried copy or another version: it is verified from then on.
pub(super) fn write_verified(dir: &Path, file: &str, text: &str) -> Result<(), String> {
    let _lock = RoundLock::take(dir, &format!("settle {file}"), lock_seconds()?)?;
    let (mut carried, _) = mend_carried(dir)?;
    write_durable(dir, file, text.as_bytes(), None)?;
    if carried.iter().any(|name| name == file) {
        carried.retain(|name| name != file);
        write_carried(dir, &carried)?;
    }
    Ok(())
}

/// Take `file` off `dir`'s list of carried copies, for a caller that holds the
/// round lock and links its own text there next. An entry that is there keeps
/// its place in the list: it may be the copy.
pub(super) fn make_own(dir: &Path, file: &str) -> Result<(), String> {
    if fs::symlink_metadata(dir.join(file)).is_ok() || !is_carried(dir, file)? {
        return Ok(());
    }
    let mut names = read_carried(dir)?.names;
    names.retain(|name| name != file);
    write_carried(dir, &names)
}

/// The step's trusted round and session files, by name: every one in its
/// directory that the list of carried copies does not name. `list` reads that
/// list, and again after the files: a continuation lists its copies before it
/// writes them, so with the same writing of the list there no copy among them
/// is unlisted.
///
/// # Errors
/// Names a list that can't be read: any file may then be a copy. Names a
/// directory or a counted file that is there and can't be read.
pub(super) fn trusted_files(
    dir: &Path,
    list: impl FnMut() -> Result<Carried, String>,
) -> Result<Files, String> {
    trusted_by(dir, list, read_optional)
}

/// [`trusted_files`] for the gate, which takes no counted entry for absent.
///
/// # Errors
/// As [`trusted_files`], a counted link or other entry that is no regular file
/// named too.
pub(super) fn evidence_files(dir: &Path) -> Result<Files, String> {
    trusted_by(dir, || read_carried(dir), read_evidence)
}

/// The names in `dir`, in order; none when it isn't there.
///
/// # Errors
/// Names a directory that is there and can't be read.
pub(super) fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    let mut names = match all_file_names(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        names => names.map_err(|error| format!("{}: {error}", dir.display()))?,
    };
    names.sort();
    Ok(names)
}

fn trusted_by(
    dir: &Path,
    mut list: impl FnMut() -> Result<Carried, String>,
    read: fn(&Path) -> Result<Option<String>, String>,
) -> Result<Files, String> {
    let mut carried = list()?;
    loop {
        let mut files = Files::new();
        for name in names_in(dir)? {
            if is_counted(&name)
                && !carried.names.contains(&name)
                && let Some(text) = read(&dir.join(&name))?
            {
                files.insert(name, text);
            }
        }
        let now = list()?;
        if now == carried {
            return Ok(files);
        }
        carried = now;
    }
}

/// [`read_carried`], a list that can't be read made again: it then names
/// every file here the gate would count, for a fetch to verify. A directory
/// that can't be read whole leaves the list as it is. Gives the list and,
/// when it was made again, why.
pub(super) fn mend_carried(dir: &Path) -> Result<(Vec<String>, Option<String>), String> {
    match read_carried(dir) {
        Ok(carried) => Ok((carried.names, None)),
        Err(why) => {
            let mut names = all_file_names(dir)
                .map_err(|error| format!("{why}; {}: {error}", dir.display()))?;
            names.retain(|name| is_counted(name));
            names.sort();
            write_carried(dir, &names).map_err(|error| format!("{why}; {error}"))?;
            Ok((names, Some(why)))
        }
    }
}

/// Whether the `reviewed` gate counts a file of this name once trusted: a
/// protocol-2 round file or a session file.
pub(super) fn is_counted(name: &str) -> bool {
    rounds::is_round_file_name(name)
        && (rounds::round_of_any(name).is_some() || name.starts_with("session-"))
}

/// Whether the continuation carried into `dir` a file the gate counts and no
/// fetch verified it, or may have, its list being unreadable: only then has a
/// fetch something to verify. Carried hand-backs, logs and other files never
/// count, so they ask for no fetch.
pub(super) fn carries_counted(dir: &Path) -> bool {
    read_carried(dir).map_or(true, |carried| {
        carried.names.iter().any(|name| is_counted(name))
    })
}

/// Rule 6: write each chosen file the directory lacks, replace a carried
/// copy, and keep every other local file and every local marker vote. A
/// carried copy leaves the list only once the posted text is in its place;
/// one that differed is kept beside it as `.unverified-<name>`. The files are
/// written under the round lock, taken once the forge is read, so no
/// continuation lists copies meanwhile.
async fn fetch(forge: &dyn RunForge, run: &Run, context: &Context) -> Result<Vec<String>, String> {
    hold_prs(forge, run, &context.step, &context.prs).await?;
    let selection = if context.prs.is_empty() {
        None
    } else {
        let account = run_account(forge).await?;
        let comments = comments_of(forge, &context.prs).await?;
        let mut selection = rounds::select(&context.step, &comments, &account);
        drop_foreign(forge, run, &context.step, &mut selection).await?;
        Some(selection)
    };
    let who = format!("fetch of {}", context.step);
    let _lock = RoundLock::take(&context.dir, &who, lock_seconds()?)?;
    let (mut carried, mended) = mend_carried(&context.dir)?;
    let mut results: Vec<String> = mended
        .into_iter()
        .map(|why| format!("rebuilt {CARRIED}: {why}"))
        .collect();
    let Some(selection) = selection else {
        results.push("none".to_owned());
        return Ok(results);
    };
    let carried_before = carried.len();
    for (name, content) in &selection.files {
        let path = context.dir.join(name);
        let listed = carried.contains(name);
        let there = fs::symlink_metadata(&path).is_ok();
        let local = fs::read_to_string(&path).unwrap_or_default();
        let marker = rounds::is_vote(name) && rounds::is_marker_vote(&local);
        // The first record posted is the round's: a call that wrote another
        // here never started its reviewer.
        let other_record = name.starts_with("inputs-") && local != *content;
        if there && !other_record && (!listed || marker && local != *content) {
            results.push(format!("kept {name}"));
            continue;
        }
        if there && local != *content {
            let aside = context.dir.join(format!(".unverified-{name}"));
            fs::rename(&path, &aside).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        write_durable(&context.dir, name, content.as_bytes(), None)?;
        carried.retain(|entry| entry != name);
        results.push(if there {
            format!("fetched {name} over its carried copy")
        } else {
            format!("fetched {name}")
        });
    }
    if carried.len() != carried_before {
        write_carried(&context.dir, &carried)?;
    }
    let mut lines = selection.skipped;
    if results.is_empty() {
        results.push("none".to_owned());
    }
    lines.extend(results);
    Ok(lines)
}

/// Fetch `step`'s round files from the state's PRs of the step and `prs`,
/// as `round-fetch` does: its lines, `skipped` ones first.
pub(super) async fn fetch_step(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    prs: &[String],
) -> Result<Vec<String>, String> {
    let context = Context::new(run, step, prs)?;
    fetch(forge, run, &context).await
}

/// Every name in the step's directory `dir`: a round's owner is told by all.
fn listed(dir: &Path) -> Result<Vec<String>, String> {
    all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))
}

/// The step's next round number.
fn next_number(context: &Context) -> Result<u32, String> {
    let names = listed(&context.dir)?;
    Ok(rounds::next_round_any(names.iter().map(String::as_str)))
}

/// Create `round-<n>` exclusively, under the round lock; `false` when it is
/// there already.
fn place(context: &Context, number: u32) -> Result<bool, String> {
    let path = context.dir.join(format!("round-{number}"));
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(failed(error)),
    };
    let prs = if context.prs.is_empty() {
        "-".to_owned()
    } else {
        context.prs.join(",")
    };
    writeln!(file, "{}\t{prs}", utc_now()).map_err(failed)?;
    Ok(true)
}

/// Reserve the next round; a number already taken gives the next.
fn reserve(context: &Context) -> Result<u32, String> {
    let mut number = next_number(context)?;
    while !place(context, number)? {
        number = number.saturating_add(1);
    }
    Ok(number)
}

/// The review rounds that count toward the step's cap, from the step
/// directory's trusted files, as `reviewed` counts them: a migrated step's
/// version-58 rounds too (#9141).
fn review_rounds(context: &Context) -> Result<Vec<u32>, String> {
    let files = trusted_files(&context.dir, || read_carried(&context.dir))?;
    let names: Vec<String> = files.keys().cloned().collect();
    Ok(rounds::cap_rounds(
        &names,
        |name| files.get(name).cloned(),
        context.migrated,
    ))
}

fn joined(numbers: &[u32]) -> String {
    if numbers.is_empty() {
        return "none".to_owned();
    }
    numbers
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// A step's round lock, held until dropped.
pub(super) struct RoundLock {
    path: PathBuf,
    line: String,
}

/// The text of a lock whose process is gone or replaced. An entry that is no regular
/// file, or names no process, is no lock and is never taken.
fn dead_holder(path: &Path) -> Option<String> {
    if !fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    holder::pid(&text)?;
    (!locks::held(&text)).then_some(text)
}

/// Remove `path` only while it holds `line`.
fn release(path: &Path, line: &str) {
    if fs::read_to_string(path).ok().as_deref() == Some(line) {
        let _ = fs::remove_file(path);
    }
}

/// Who takes a round lock, and what runs just before.
#[cfg(test)]
type BeforeLock = (String, Box<dyn FnOnce()>);

#[cfg(test)]
thread_local! {
    static BEFORE_LOCK: std::cell::RefCell<Option<BeforeLock>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `then` on this thread just before `who` first tries to take a round lock.
#[cfg(test)]
pub(super) fn set_test_before_lock(who: &str, then: impl FnOnce() + 'static) {
    BEFORE_LOCK.with(|slot| *slot.borrow_mut() = Some((who.to_owned(), Box::new(then))));
}

impl RoundLock {
    /// Take `dir`'s round lock, waiting up to `seconds` while a live process
    /// holds it and taking over a dead holder's ([`locks::take_over`]).
    ///
    /// # Errors
    /// Names the holder when the wait runs out, or the file that failed.
    pub(super) fn take(dir: &Path, who: &str, seconds: f64) -> Result<Self, String> {
        #[cfg(test)]
        if let Some((_, then)) =
            BEFORE_LOCK.with(|slot| slot.borrow_mut().take_if(|(of, _)| of == who))
        {
            then();
        }
        let path = dir.join(LOCK);
        let pid = std::process::id();
        let mark = uuid::Uuid::new_v4().simple();
        let line = locks::started(pid, &format!("{pid} {who} {mark}"));
        // A wait too long for a `Duration` or an `Instant` has no deadline.
        let deadline = Duration::try_from_secs_f64(seconds)
            .ok()
            .and_then(|wait| Instant::now().checked_add(wait));
        let left = || {
            deadline.map_or(Duration::MAX, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            })
        };
        loop {
            if locks::create(&path, &line)? {
                return Ok(Self { path, line });
            }
            if let Some(dead) = dead_holder(&path)
                && locks::take_over(&path, &dead, &line, left())? != locks::Taken::No
            {
                return Ok(Self { path, line });
            }
            let left = left();
            if left.is_zero() {
                let holder = fs::read_to_string(&path).unwrap_or_else(|_| "no lock".to_owned());
                return Err(format!(
                    "the round lock {} is held by {}: nothing was counted",
                    path.display(),
                    holder::shown(&holder)
                ));
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }
}

impl Drop for RoundLock {
    fn drop(&mut self) {
        release(&self.path, &self.line);
    }
}

/// Rule 12: write `file` under the round lock, unless a later round was
/// reserved since the call's round; then write nothing and return `false`.
fn write_unless_late(dir: &Path, file: &str, content: &str, seconds: f64) -> Result<bool, String> {
    let _lock = RoundLock::take(dir, &format!("write {file}"), seconds)?;
    if let Some(round) = rounds::round_of_any(file) {
        let names = file_names(dir);
        if rounds::later_round(names.iter().map(String::as_str), round) {
            return Ok(false);
        }
    }
    check_heads(dir, file, content)?;
    write_atomic(&dir.join(file), content)?;
    Ok(true)
}

/// Whether `content` may stand as `file`: a findings file's one `heads:` line
/// gives full commit ids, those of its round's record.
///
/// # Errors
/// Names the file and what it read, or a record that cannot be read.
fn check_heads(dir: &Path, file: &str, content: &str) -> Result<(), String> {
    if let Some(round) = rounds::round_of_any(file)
        && file.starts_with("findings-")
    {
        let heads = reviewed::heads_line(content)
            .ok_or_else(|| format!("{file} has no one `heads:` line of full commit ids"))?;
        let record = inputs::of_round(&trusted_files(dir, || read_carried(dir))?, round)?;
        if let Some(had) = record.map(|record| record.heads())
            && heads != had
        {
            return Err(format!(
                "{file} read {}, not round {round}'s {}",
                heads.join(","),
                had.join(",")
            ));
        }
    }
    Ok(())
}

/// `round`: fetch, then reserve the next round under the lock. Version
/// 58's `--dir` is refused before it gets here (#9212).
pub fn round(args: &RoundArgs) -> Verb {
    let (Some(run), Some(step)) = (&args.run, &args.step) else {
        return Err("round needs --run and --step".to_owned());
    };
    let opened = Run::open(run)?;
    // A malformed lock setting is refused before anything is fetched.
    let seconds = lock_seconds()?;
    let context = Context::new(&opened, step, &args.prs)?;
    let mut lines = with_forge(&opened.epic(), async |forge, _| {
        fetch(forge, &opened, &context).await
    })?;
    let lock = RoundLock::take(&context.dir, &format!("round of {step}"), seconds)?;
    // Under the lock an answer is linked under, so none is linked in between.
    hold_unconfirmed(&context)?;
    hold_unrecorded(&opened, step)?;
    let number = reserve(&context)?;
    drop(lock);
    lines.push(format!("round {number}"));
    Ok(Outcome::ok(lines))
}

/// Reserve a step's next round under its round lock, as `round` does, with no
/// fetch: `land-record`'s round after agreement (#9195). `keep` has the number
/// before it is taken, and a run again gives it as `kept`, so an interrupted
/// reservation is completed and never made twice (#9787). `own` are the digests
/// a findings file of the round may have: any other is not written over.
///
/// # Errors
/// Names an unknown step, a lock not taken, a reservation not written, a file
/// of the `kept` round that is another's, or a directory that can't be listed.
pub(super) fn reserve_kept(
    run: &Run,
    step: &str,
    kept: Option<u32>,
    own: &[String],
    keep: impl FnOnce(u32) -> Result<(), String>,
) -> Result<u32, String> {
    let context = Context::new(run, step, &[])?;
    let _lock = RoundLock::take(&context.dir, &format!("round of {step}"), lock_seconds()?)?;
    let number = kept.map_or_else(|| next_number(&context), Ok)?;
    if kept.is_none() {
        keep(number)?;
    } else if let Some(file) = another_of(&context.dir, number, own)? {
        return Err(format!(
            "round {number}, which this recording kept for its findings, has {file}, not of it: move that file aside, then run land-record again"
        ));
    }
    place(&context, number)?;
    Ok(number)
}

/// A file of round `number` that is neither its reservation nor a findings
/// file with one of the digests `own`.
fn another_of(dir: &Path, number: u32, own: &[String]) -> Result<Option<String>, String> {
    let findings = format!("findings-{number}.md");
    for file in listed(dir)? {
        if rounds::round_of_any(&file) != Some(number) || file.starts_with("round-") {
            continue;
        }
        let there = read_evidence(&dir.join(&file))?.map(|text| digest(text.as_bytes()));
        if file != findings || there.is_none_or(|there| !own.contains(&there)) {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

/// Refuse a further round while a landing's recording is unfinished: the
/// number it kept is its own (#9787). The caller holds the round lock.
fn hold_unrecorded(run: &Run, step: &str) -> Result<(), String> {
    unfinished::refuse_landing(run, step).map_err(|why| format!("no round was reserved: {why}"))
}

/// Refuse a further round while a post of the step's is not confirmed (#9525).
fn hold_unconfirmed(context: &Context) -> Result<(), String> {
    posting::unconfirmed(&context.dir)?
        .map_or(Ok(()), |why| Err(format!("no round was reserved: {why}")))
}

/// `round-post`: post the file on `--pr`, the same text of it only once.
pub fn round_post(args: &RoundPostArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let pr = args
        .pr
        .as_deref()
        .ok_or_else(|| "round-post needs --pr under protocol 2".to_owned())?;
    check_pr(&run, pr)?;
    if let Some(question) = &args.answered {
        return posting::resolve(args, question, pr);
    }
    let context = Context::new(&run, &args.step, &[pr.to_owned()])?;
    with_forge(&run.epic(), async |forge, _| {
        let what = args.what.as_deref();
        let round = Kind::of(&args.file).and_then(Kind::round);
        let to = establish(forge, &run, &args.step, pr, round).await?;
        let text = to.read(&args.file);
        // A post a predecessor made of what is now a carried copy is settled.
        if let Err(why) = &text
            && !posting::is_unknown(&to.dir, &args.file)?
        {
            return Err(why.clone());
        }
        match post_once(forge, &to, &context.prs, &args.file, text, what).await {
            Ok(there) => {
                let word = if there { "there" } else { "posted" };
                Ok(Outcome::ok(vec![format!("{word} {pr} {}", args.file)]))
            }
            Err(Unposted::Pending(question)) => {
                let line = format!("pending {pr} {} {question}", args.file);
                Ok(Outcome::with_code(vec![line], UNCONFIRMED_EXIT))
            }
            Err(Unposted::Failed(why)) => Err(why),
        }
    })
}

/// Post `content` as `file` on `pr`, once, saying what it is with `what` (else
/// from its name): `true` when the run's account posted the same text of it
/// there already, nothing posted. So a post that landed and was refused all
/// the same is not posted twice (#9465), nor is one confirmed and deleted
/// since, or whose outcome is unknown (#9525). A triage is judged by the comments of
/// `prs`, the step's PRs as [`fetch`] reads them, `pr` among them (#9851).
///
/// # Errors
/// A triage that would not count, a forge read or post that fails, or a post
/// nothing shows to be there or not.
pub(super) async fn post_once(
    forge: &dyn RunForge,
    to: &Destination,
    prs: &[String],
    file: &str,
    content: Result<String, String>,
    what: Option<&str>,
) -> Result<bool, Unposted> {
    let content = content.and_then(|content| to.check(file, &content).map(|()| content));
    let step = to.step.as_str();
    // A triage is judged by every PR of the step.
    let triages = if rounds::triage_round(file).is_some() {
        Some(public_comments(comments_of(forge, prs).await?))
    } else {
        None
    };
    let there =
        |kept: Option<&str>, comments: &[rounds::IdComment], account: &str, redacted: bool| {
            let Some(kept) = kept else {
                return Ok(false);
            };
            triages.as_ref().map_or_else(
                || {
                    let comments = public_comments(comments.to_vec());
                    Ok(rounds::posted_already(step, kept, &comments, account))
                },
                |triages| {
                    rounds::triage_there(step, file, kept, triages, account, redacted)
                        .map_err(|why| format!("{file} was not posted: {why}"))
                },
            )
        };
    let done = posting::publish(
        forge,
        to,
        file,
        what,
        content.as_deref().map_err(Clone::clone),
        &there,
    )
    .await?;
    Ok(done != Confirmed::Posted)
}

/// `comments` in their public form, to compare a post with: an older GitLab
/// comment holds its text as written, and is no other post for it.
fn public_comments(mut comments: Vec<rounds::IdComment>) -> Vec<rounds::IdComment> {
    for comment in &mut comments {
        if let Ok(body) = redact_issue_text_outbound(&comment.body) {
            comment.body = body;
        }
    }
    comments
}

/// `round-fetch`: read every PR of the step.
pub fn round_fetch(args: &RoundFetchArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let context = Context::new(&run, &args.step, &args.prs)?;
    let lines = with_forge(&run.epic(), async |forge, _| {
        fetch(forge, &run, &context).await
    })?;
    Ok(Outcome::ok(lines))
}

/// `round-review`: fetch, then under the lock count the review rounds that
/// ran and reserve the next, or exit 3 at the cap.
pub fn round_review(args: &RoundFetchArgs) -> Verb {
    let seconds = lock_seconds()?;
    let (run, context) = protocol_two(&args.run, &args.step, &args.prs, "round-review")?;
    let mut lines = with_forge(&run.epic(), async |forge, _| {
        fetch(forge, &run, &context).await
    })?;
    let lock = RoundLock::take(
        &context.dir,
        &format!("round-review of {}", args.step),
        seconds,
    )?;
    let ran = review_rounds(&context)?;
    if ran.len() >= REVIEW_CAP {
        drop(lock);
        lines.push(format!(
            "capped {REVIEW_CAP}: review rounds {}",
            joined(&ran)
        ));
        return Ok(Outcome::with_code(lines, 3));
    }
    hold_unconfirmed(&context)?;
    hold_unrecorded(&run, &args.step)?;
    let number = reserve(&context)?;
    drop(lock);
    lines.push(format!("review {} of {REVIEW_CAP}", ran.len() + 1));
    lines.push(format!("round {number}"));
    Ok(Outcome::ok(lines))
}

/// `round-count`: fetch, then count the review rounds that ran.
pub fn round_count(args: &RoundFetchArgs) -> Verb {
    let (run, context) = protocol_two(&args.run, &args.step, &args.prs, "round-count")?;
    let mut lines = with_forge(&run.epic(), async |forge, _| {
        fetch(forge, &run, &context).await
    })?;
    let ran = review_rounds(&context)?;
    lines.push(format!(
        "reviews {} of {REVIEW_CAP}: {}",
        ran.len(),
        joined(&ran)
    ));
    Ok(Outcome::ok(lines))
}

/// The text of `file`'s comment that counts on `pr`, from the run's account.
pub(super) async fn counting(
    forge: &dyn RunForge,
    step: &str,
    pr: &str,
    file: &str,
) -> Result<Option<String>, String> {
    Ok(counting_files(forge, step, pr).await?.remove(file))
}

/// The text of each file's comment that counts on `pr`, by file name.
pub(super) async fn counting_files(
    forge: &dyn RunForge,
    step: &str,
    pr: &str,
) -> Result<BTreeMap<String, String>, String> {
    let account = run_account(forge).await?;
    let comments = comments_of(forge, &[pr.to_owned()]).await?;
    Ok(rounds::select(step, &comments, &account).files)
}

/// `review-cli`'s post (#9180): post a reviewer's file on `pr` unless a
/// comment of it counts there already, then read back the one that counts
/// and adopt it as `round-adopt` does. Prints `posted <file>`, `posted
/// <file> there already` or `unposted <file> <why>`, then `same <file>`,
/// `adopted <file>`, `kept <file>` or `unadopted <file> <why>`. Never
/// fails: the owner calls again as attempt 2 after `unposted` or
/// `unadopted`.
pub(super) async fn post_and_adopt(
    forge: &dyn RunForge,
    to: &Destination,
    file: &str,
    seconds: f64,
) -> Vec<String> {
    let local = match to.local(file) {
        Ok(local) => local,
        Err(why) => return vec![format!("unposted {file} {why}")],
    };
    // A carried copy is posted by no one, and may be the PR's all the same.
    let post = to.read(file);
    let (posted, chosen) = post_text(forge, to, file, post.as_deref()).await;
    vec![
        posted,
        adopt_text(&to.dir, &to.pr, file, &local, chosen, seconds),
    ]
}

/// [`post_and_adopt`] of `local`, the file as the caller read it (#9181):
/// a file linked at the path while the post runs is never posted, and the
/// PR's answer is read back over it.
pub(super) async fn post_text_and_adopt(
    forge: &dyn RunForge,
    to: &Destination,
    file: &str,
    local: &str,
    seconds: f64,
) -> Vec<String> {
    let (posted, chosen) = post_text(forge, to, file, Ok(local)).await;
    vec![
        posted,
        adopt_text(&to.dir, &to.pr, file, local, chosen, seconds),
    ]
}

/// The post of [`post_text_and_adopt`]: its line, then the text of the
/// comment of `file` that counts on `pr` after it, for [`adopt_text`]. A
/// `local` that may not be posted says why, and matters only when no comment of
/// the file counts yet.
pub(super) async fn post_text(
    forge: &dyn RunForge,
    to: &Destination,
    file: &str,
    local: Result<&str, &String>,
) -> (String, Result<Option<String>, String>) {
    let there = |_: Option<&str>, comments: &[rounds::IdComment], account: &str, _: bool| {
        Ok(rounds::select(&to.step, comments, account)
            .files
            .contains_key(file))
    };
    let content = local.map_err(Clone::clone).and_then(|local| {
        to.check(file, local)?;
        Ok(local)
    });
    let posted = posting::publish(forge, to, file, None, content, &there).await;
    let mut chosen = to.counting(forge, file).await;
    let line = match posted {
        Ok(Confirmed::Posted) => format!("posted {file}"),
        Ok(Confirmed::There) => format!("posted {file} there already"),
        Ok(Confirmed::Gone) => {
            // Confirmed once: its text stands, and is not posted again.
            if let (Ok(None), Ok(local)) = (&chosen, local) {
                chosen = Ok(Some(local.to_owned()));
            }
            format!("posted {file} there already, deleted since")
        }
        Err(Unposted::Pending(question)) => format!("pending {file} {question}"),
        Err(Unposted::Failed(why)) => format!("unposted {file} {why}"),
    };
    (line, chosen)
}

/// The read-back of [`post_text_and_adopt`]: adopt `chosen`, the text
/// [`post_text`] read, over `local`; its line.
pub(super) fn adopt_text(
    dir: &Path,
    pr: &str,
    file: &str,
    local: &str,
    chosen: Result<Option<String>, String>,
    seconds: f64,
) -> String {
    let current = fs::read_to_string(dir.join(file)).ok();
    if rounds::is_vote(file) && rounds::is_marker_vote(local) {
        format!("kept {file}")
    } else {
        match chosen {
            Err(why) => format!("unadopted {file} {why}"),
            Ok(None) => format!("unadopted {file} no comment of it counts on {pr}"),
            Ok(Some(text))
                if current
                    .as_deref()
                    .is_some_and(|current| rounds::is_post_of(&text, current)) =>
            {
                match check_heads(dir, file, &text) {
                    Ok(()) => format!("same {file}"),
                    Err(why) => format!("unadopted {file} {why}"),
                }
            }
            Ok(Some(text)) => match write_unless_late(dir, file, &text, seconds) {
                Ok(true) => format!("adopted {file}"),
                Ok(false) => format!("unadopted {file} a later round was reserved since"),
                Err(why) => format!("unadopted {file} {why}"),
            },
        }
    }
}

/// `round-adopt`: make one reviewer's file the comment of it that counts on
/// `--pr`, so every call of a round ends with one answer.
pub fn round_adopt(args: &RoundAdoptArgs) -> Verb {
    let seconds = lock_seconds()?;
    let (run, context) = protocol_two(&args.run, &args.step, &[], "round-adopt")?;
    check_pr(&run, &args.pr)?;
    let file = &args.file;
    if !rounds::is_adoptable(file) {
        return Err(format!(
            "`{file}` is no reviewer's file: findings-<n>-<reviewer>.md, vote-*.md or session-*.md"
        ));
    }
    let round = Kind::of(file).and_then(Kind::round);
    let local =
        read_evidence(&context.dir.join(file))?.ok_or_else(|| format!("the step has no {file}"))?;
    let (to, account, comments) = with_forge(&run.epic(), async |forge, _| {
        let to = establish(forge, &run, &args.step, &args.pr, round).await?;
        let account = run_account(forge).await?;
        let comments = comments_of(forge, std::slice::from_ref(&args.pr)).await?;
        Ok((to, account, comments))
    })?;
    let rounds::Selection {
        skipped,
        mut files,
        chosen,
    } = rounds::select(&args.step, &comments, &account);
    let prefix = format!("skipped {file} comment ");
    let mut lines: Vec<String> = skipped
        .into_iter()
        .filter(|line| line.starts_with(&prefix))
        .collect();
    let outcome = if rounds::is_vote(file) && rounds::is_marker_vote(&local) {
        "kept"
    } else {
        match files.remove(file) {
            None => "none",
            Some(text) if rounds::is_post_of(&text, &local) => {
                check_heads(&context.dir, file, &text)?;
                "same"
            }
            Some(text) => {
                if write_unless_late(&context.dir, file, &text, seconds)? {
                    "adopted"
                } else {
                    "late"
                }
            }
        }
    };
    if matches!(outcome, "same" | "adopted")
        && let Some(id) = chosen.get(file)
    {
        posting::adopted(&to, file, &account, &comments, id)?;
    }
    lines.push(format!("{outcome} {file}"));
    Ok(Outcome::ok(lines))
}
