//! Round files on a PR under protocol 2 (#9178): every file of a step's
//! review is posted on a PR of the step as soon as it is written and read
//! back from every PR of the step; only the run's own account counts, and a
//! fixed rule says which comment of a name counts. Round numbers are reserved
//! under the step's round lock, so no number is given twice.
//!
//! Under protocol 1, `round`, `round-post` and `round-fetch` are version 58's,
//! in `steps`.

use super::{
    Outcome, RoundAdoptArgs, RoundArgs, RoundFetchArgs, RoundPostArgs, Run, Verb,
    binding::{is_gitlab, with_forge},
    bindings, checkpoint, file_names, locks, read_file, steps, write_atomic,
};
use larch_core::implement_epic::{
    caps::REVIEW_CAP, forge::RunForge, rounds, settings::round_lock_seconds_setting,
    table::reference_parts, utc_now,
};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The lock's file in the step directory.
const LOCK: &str = ".round.lock";

/// The lock under which a dead holder's lock is removed.
const RECLAIM: &str = ".round.lock.reclaim";

/// The copies the continuation carried from an earlier run.
const CARRIED: &str = "carried";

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
fn check_pr(run: &Run, pr: &str) -> Result<(), String> {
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
fn lock_seconds() -> Result<f64, String> {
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

/// The names the continuation carried into `dir` and no fetch replaced.
pub(super) fn read_carried(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join(CARRIED))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether the `reviewed` gate counts a file of this name once trusted: a
/// protocol-2 round file or a session file.
pub(super) fn is_counted(name: &str) -> bool {
    rounds::is_round_file_name(name)
        && (rounds::round_of_any(name).is_some() || name.starts_with("session-"))
}

/// Whether the continuation carried into `dir` a file the gate counts and no
/// fetch replaced it: only then has a fetch something to replace. Carried
/// hand-backs, logs and other files never count, so they ask for no fetch.
pub(super) fn carries_counted(dir: &Path) -> bool {
    read_carried(dir).iter().any(|name| is_counted(name))
}

/// Rule 6: write each chosen file the directory lacks, replace a carried
/// copy, and keep every other local file and every local marker vote.
async fn fetch(forge: &dyn RunForge, context: &Context) -> Result<Vec<String>, String> {
    if context.prs.is_empty() {
        return Ok(vec!["none".to_owned()]);
    }
    let account = run_account(forge).await?;
    let comments = comments_of(forge, &context.prs).await?;
    let selection = rounds::select(&context.step, &comments, &account);
    let mut carried = read_carried(&context.dir);
    let carried_before = carried.len();
    let mut results = Vec::new();
    for (name, content) in &selection.files {
        let path = context.dir.join(name);
        if fs::symlink_metadata(&path).is_err() {
            write_atomic(&path, content)?;
            results.push(format!("fetched {name}"));
            continue;
        }
        let local = fs::read_to_string(&path).unwrap_or_default();
        if rounds::is_vote(name) && rounds::is_marker_vote(&local) {
            results.push(format!("kept {name}"));
        } else if carried.contains(name) {
            write_atomic(&path, content)?;
            carried.retain(|entry| entry != name);
            results.push(format!("fetched {name} over its carried copy"));
        } else {
            results.push(format!("kept {name}"));
        }
    }
    if carried.len() != carried_before {
        let mut text = carried.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        write_atomic(&context.dir.join(CARRIED), &text)?;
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
    fetch(forge, &context).await
}

/// Reserve the next round by creating `round-<n>` exclusively, under the
/// round lock; a number already taken gives the next.
fn reserve(context: &Context) -> Result<u32, String> {
    let names = file_names(&context.dir);
    let mut number = rounds::next_round_any(names.iter().map(String::as_str));
    loop {
        let path = context.dir.join(format!("round-{number}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let prs = if context.prs.is_empty() {
                    "-".to_owned()
                } else {
                    context.prs.join(",")
                };
                writeln!(file, "{}\t{prs}", utc_now())
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                return Ok(number);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                number = number.saturating_add(1);
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
}

/// The review rounds that count toward the step's cap, from the step
/// directory's files: a migrated step's version-58 rounds too (#9141).
fn review_rounds(context: &Context) -> Vec<u32> {
    let dir = &context.dir;
    let names = file_names(dir);
    rounds::cap_rounds(
        &names,
        |name| fs::read_to_string(dir.join(name)).ok(),
        context.migrated,
    )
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

/// The text of a lock whose process is gone. An entry that is no regular
/// file, or names no process, is no lock and is never taken.
fn dead_holder(path: &Path) -> Option<String> {
    if !fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let pid: u32 = text.split_whitespace().next()?.parse().ok()?;
    (!locks::alive(pid)).then_some(text)
}

/// Remove `path` only while it holds `line`.
fn release(path: &Path, line: &str) {
    if fs::read_to_string(path).ok().as_deref() == Some(line) {
        let _ = fs::remove_file(path);
    }
}

/// Remove a dead holder's lock under the reclaim lock, re-reading it there
/// and removing it only while it is still the dead one's. Returns whether it
/// was removed.
fn reclaim(dir: &Path, path: &Path, dead: &str) -> Result<bool, String> {
    let reclaim = dir.join(RECLAIM);
    let line = format!(
        "{} reclaim {}\n",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    if !locks::create(&reclaim, &line)? {
        if let Some(stale) = dead_holder(&reclaim) {
            release(&reclaim, &stale);
        }
        return Ok(false);
    }
    let removed = dead_holder(path).as_deref() == Some(dead) && fs::remove_file(path).is_ok();
    release(&reclaim, &line);
    Ok(removed)
}

impl RoundLock {
    /// Take `dir`'s round lock, waiting up to `seconds` while a live process
    /// holds it and reclaiming a dead holder's.
    ///
    /// # Errors
    /// Names the holder when the wait runs out, or the file that failed.
    pub(super) fn take(dir: &Path, who: &str, seconds: f64) -> Result<Self, String> {
        let path = dir.join(LOCK);
        let line = format!(
            "{} {who} {}\n",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        // A wait too long for a `Duration` or an `Instant` has no deadline.
        let deadline = Duration::try_from_secs_f64(seconds)
            .ok()
            .and_then(|wait| Instant::now().checked_add(wait));
        loop {
            if locks::create(&path, &line)? {
                return Ok(Self { path, line });
            }
            if let Some(dead) = dead_holder(&path)
                && reclaim(dir, &path, &dead)?
            {
                continue;
            }
            let left = deadline.map_or(Duration::MAX, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            if left.is_zero() {
                let holder = fs::read_to_string(&path).unwrap_or_else(|_| "no lock".to_owned());
                return Err(format!(
                    "the round lock {} is held by {}: nothing was counted",
                    path.display(),
                    holder.trim()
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
    write_atomic(&dir.join(file), content)?;
    Ok(true)
}

/// `round`: version 58's with `--dir` or under protocol 1; under protocol 2
/// fetch, then reserve the next round under the lock.
pub fn round(args: &RoundArgs) -> Verb {
    let (Some(run), Some(step)) = (&args.run, &args.step) else {
        let dir = args
            .dir
            .as_deref()
            .ok_or_else(|| "round needs --dir, or --run and --step".to_owned())?;
        return steps::round(dir);
    };
    let opened = Run::open(run)?;
    if opened.protocol()? != 2 {
        if !args.prs.is_empty() {
            return Err("--prs is protocol 2's: this run is protocol 1".to_owned());
        }
        return steps::round(&opened.step_dir(step)?);
    }
    // A malformed lock setting is refused before anything is fetched.
    let seconds = lock_seconds()?;
    let context = Context::new(&opened, step, &args.prs)?;
    let mut lines = with_forge(&opened.epic(), async |forge, _| {
        fetch(forge, &context).await
    })?;
    let number = reserve_locked(&context, seconds)?;
    lines.push(format!("round {number}"));
    Ok(Outcome::ok(lines))
}

/// Reserve a step's next round under its round lock, as `round` does under
/// protocol 2, with no fetch: `land-record`'s round after agreement (#9195).
///
/// # Errors
/// Names an unknown step, a lock not taken, or a reservation not written.
pub(super) fn reserve_round(run: &Run, step: &str) -> Result<u32, String> {
    reserve_locked(&Context::new(run, step, &[])?, lock_seconds()?)
}

fn reserve_locked(context: &Context, seconds: f64) -> Result<u32, String> {
    let lock = RoundLock::take(&context.dir, &format!("round of {}", context.step), seconds)?;
    let number = reserve(context)?;
    drop(lock);
    Ok(number)
}

/// `round-post`: version 58's under protocol 1, where `--pr` may name the
/// step's first PR (#9317); under protocol 2 post the file on `--pr`, a
/// Codex total only once.
pub fn round_post(args: &RoundPostArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        if let Some(pr) = args.pr.as_deref() {
            check_pr(&run, pr)?;
        }
        return steps::round_post(args);
    }
    let pr = args
        .pr
        .as_deref()
        .ok_or_else(|| "round-post needs --pr under protocol 2".to_owned())?;
    check_pr(&run, pr)?;
    let dir = Context::new(&run, &args.step, &[])?.dir;
    if !rounds::is_round_file_name(&args.file) {
        return Err(format!("`{}` is not a round file name", args.file));
    }
    if rounds::is_codex_total(&args.file) {
        return with_forge(&run.epic(), async |forge, _| {
            let what = args.what.as_deref();
            let there = post_total(forge, &args.step, &dir, (pr, &args.file), what).await?;
            let word = if there { "there" } else { "posted" };
            Ok(Outcome::ok(vec![format!("{word} {pr} {}", args.file)]))
        });
    }
    let content = read_file(&dir.join(&args.file))?;
    let what = args
        .what
        .clone()
        .unwrap_or_else(|| rounds::describe(&args.file));
    let body = rounds::compose_protocol_two_comment(&args.step, &args.file, &what, &content)?;
    with_forge(&run.epic(), async |forge, _| {
        forge
            .post_comment(pr, &body)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Outcome::ok(vec![format!("posted {pr} {}", args.file)]))
    })
}

/// Post a Codex total `file` of the step directory on `pr`, once, saying
/// what it is with `what` (else from its name): `true` when the run's
/// account posted the same text of it there already, nothing posted.
///
/// # Errors
/// A file that cannot be read, a forge read or post that fails.
pub(super) async fn post_total(
    forge: &dyn RunForge,
    step: &str,
    dir: &Path,
    (pr, file): (&str, &str),
    what: Option<&str>,
) -> Result<bool, String> {
    let content = read_file(&dir.join(file))?;
    let what = what.map_or_else(|| rounds::describe(file), str::to_owned);
    let body = rounds::compose_protocol_two_comment(step, file, &what, &content)?;
    let account = run_account(forge).await?;
    let there = comments_of(forge, &[pr.to_owned()])
        .await?
        .iter()
        .any(|comment| {
            comment.author == account
                && rounds::parse_comment(step, &comment.body)
                    == Some((file.to_owned(), content.clone()))
        });
    if !there {
        forge
            .post_comment(pr, &body)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(there)
}

/// `round-fetch`: version 58's under protocol 1; under protocol 2 read every
/// PR of the step.
pub fn round_fetch(args: &RoundFetchArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        if !args.prs.is_empty() {
            return Err("--prs is protocol 2's: this run is protocol 1".to_owned());
        }
        return steps::round_fetch(args);
    }
    let context = Context::new(&run, &args.step, &args.prs)?;
    let lines = with_forge(&run.epic(), async |forge, _| fetch(forge, &context).await)?;
    Ok(Outcome::ok(lines))
}

/// `round-review`: fetch, then under the lock count the review rounds that
/// ran and reserve the next, or exit 3 at the cap.
pub fn round_review(args: &RoundFetchArgs) -> Verb {
    let seconds = lock_seconds()?;
    let (run, context) = protocol_two(&args.run, &args.step, &args.prs, "round-review")?;
    let mut lines = with_forge(&run.epic(), async |forge, _| fetch(forge, &context).await)?;
    let lock = RoundLock::take(
        &context.dir,
        &format!("round-review of {}", args.step),
        seconds,
    )?;
    let ran = review_rounds(&context);
    if ran.len() >= REVIEW_CAP {
        drop(lock);
        lines.push(format!(
            "capped {REVIEW_CAP}: review rounds {}",
            joined(&ran)
        ));
        return Ok(Outcome::with_code(lines, 3));
    }
    let number = reserve(&context)?;
    drop(lock);
    lines.push(format!("review {} of {REVIEW_CAP}", ran.len() + 1));
    lines.push(format!("round {number}"));
    Ok(Outcome::ok(lines))
}

/// `round-count`: fetch, then count the review rounds that ran.
pub fn round_count(args: &RoundFetchArgs) -> Verb {
    let (run, context) = protocol_two(&args.run, &args.step, &args.prs, "round-count")?;
    let mut lines = with_forge(&run.epic(), async |forge, _| fetch(forge, &context).await)?;
    let ran = review_rounds(&context);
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
    let account = run_account(forge).await?;
    let comments = comments_of(forge, &[pr.to_owned()]).await?;
    Ok(rounds::select(step, &comments, &account).files.remove(file))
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
    step: &str,
    dir: &Path,
    pr: &str,
    file: &str,
    seconds: f64,
) -> Vec<String> {
    match read_file(&dir.join(file)) {
        Ok(local) => post_text_and_adopt(forge, step, dir, pr, file, &local, seconds).await,
        Err(why) => vec![format!("unposted {file} {why}")],
    }
}

/// [`post_and_adopt`] of `local`, the file as the caller read it (#9181):
/// a file linked at the path while the post runs is never posted, and the
/// PR's answer is read back over it.
pub(super) async fn post_text_and_adopt(
    forge: &dyn RunForge,
    step: &str,
    dir: &Path,
    pr: &str,
    file: &str,
    local: &str,
    seconds: f64,
) -> Vec<String> {
    let (posted, chosen) = post_text(forge, step, pr, file, local).await;
    vec![posted, adopt_text(dir, pr, file, local, chosen, seconds)]
}

/// The post of [`post_text_and_adopt`]: its line, then the text of the
/// comment of `file` that counts on `pr` after it, for [`adopt_text`].
pub(super) async fn post_text(
    forge: &dyn RunForge,
    step: &str,
    pr: &str,
    file: &str,
    local: &str,
) -> (String, Result<Option<String>, String>) {
    let there = counting(forge, step, pr, file).await.ok().flatten();
    if let Some(text) = there {
        return (format!("posted {file} there already"), Ok(Some(text)));
    }
    let posted =
        match rounds::compose_protocol_two_comment(step, file, &rounds::describe(file), local) {
            Ok(body) => forge
                .post_comment(pr, &body)
                .await
                .map_err(|error| error.to_string()),
            Err(why) => Err(why),
        };
    let line = match posted {
        Ok(_) => format!("posted {file}"),
        Err(why) => format!("unposted {file} {why}"),
    };
    (line, counting(forge, step, pr, file).await)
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
            Ok(Some(text)) if current.as_deref() == Some(text.as_str()) => format!("same {file}"),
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
    let local = read_file(&context.dir.join(file))?;
    let (skipped, chosen) = with_forge(&run.epic(), async |forge, _| {
        let account = run_account(forge).await?;
        let comments = comments_of(forge, std::slice::from_ref(&args.pr)).await?;
        let mut selection = rounds::select(&args.step, &comments, &account);
        Ok((selection.skipped, selection.files.remove(file)))
    })?;
    let prefix = format!("skipped {file} comment ");
    let mut lines: Vec<String> = skipped
        .into_iter()
        .filter(|line| line.starts_with(&prefix))
        .collect();
    let outcome = if rounds::is_vote(file) && rounds::is_marker_vote(&local) {
        "kept"
    } else {
        match chosen {
            None => "none",
            Some(text) if text == local => "same",
            Some(text) => {
                if write_unless_late(&context.dir, file, &text, seconds)? {
                    "adopted"
                } else {
                    "late"
                }
            }
        }
    };
    lines.push(format!("{outcome} {file}"));
    Ok(Outcome::ok(lines))
}
