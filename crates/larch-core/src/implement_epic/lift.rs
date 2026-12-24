//! A lift of an owed approval (#9198, #9199), and an issue's approvals-lift
//! section (#9201).
//!
//! Its settings, the project's approvals lock, the per-PR lift count, the
//! first note's lines, the report lines and the step note they leave, and
//! GitHub's admin merge at the agreed head; and GitLab's state file, report
//! lines and restore decisions, whose binding is [`binding`].
//!
//! The state directory, the settings, the lock and the count are one
//! definition for both bindings: GitLab's lift takes the same lock and counts
//! in the same files. The lock and the count live on the machine that lifts.
//! `APPROVALS_LIFT_SECONDS` is GitLab's alone.
//!
//! The marked section says the issue's PR may merge without the approval its
//! project requires; the filing marker must follow it; and the predicate
//! says whether a PR's project honours it.
//!
//! A marker alone proves nothing, since anyone who can edit an issue can
//! paste one. A section is honoured only when the issue's author and every
//! account that ever edited its body are at `Maintain` or above in the PR's
//! project: such accounts could change the approval rules anyway.

use super::forge::{
    AccessTier, Account, ApprovalTarget, Authorization, ChangeRequest, ChangeState, Failure,
    ForgeKind, Kept, LiftReport, LiftRequest, MergeResult, Owed, Requirement, RunForge,
};
use super::settings::ENV_PREFIX;
use super::table::reference_parts;
use serde::{Deserialize, Serialize};
use std::{
    fmt::{self, Write as _},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Lifts allowed per PR when `APPROVALS_LIFTS` is unset.
pub const DEFAULT_LIFTS: u32 = 3;

/// The window's cap in seconds when `APPROVALS_LIFT_SECONDS` is unset.
pub const DEFAULT_LIFT_SECONDS: u64 = 30;

/// The state directory's name under `$XDG_STATE_HOME` or `~/.local/state`.
pub const STATE_DIR_NAME: &str = "larch-implement-epic-approvals";

/// The most `.take` steps a lock is taken over through.
const TAKE_DEPTH: usize = 8;

/// Where lifts keep their lock and counts, how many lifts a PR may have, and
/// how long a GitLab window may last.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftSettings {
    pub state_dir: PathBuf,
    pub lifts: u32,
    /// GitLab's window cap in seconds.
    pub lift_seconds: u64,
}

/// Read `APPROVALS_STATE`, `APPROVALS_LIFTS` and `APPROVALS_LIFT_SECONDS`.
///
/// `lookup` is given every variable's full name. The state directory
/// defaults to
/// `${XDG_STATE_HOME:-$HOME/.local/state}/larch-implement-epic-approvals`,
/// outside every run directory and `TMPDIR`, so it outlives a run and a
/// reboot.
///
/// # Errors
/// Refuses a state directory that is not absolute, a lift count or a window
/// cap that is not a whole number above 0, and no `HOME` when the default is
/// needed.
pub fn lift_settings(lookup: impl Fn(&str) -> Option<String>) -> Result<LiftSettings, String> {
    let value = |name: &str| {
        lookup(name)
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let lifts = match value(&format!("{ENV_PREFIX}APPROVALS_LIFTS")) {
        None => DEFAULT_LIFTS,
        Some(text) => text
            .parse::<u32>()
            .ok()
            .filter(|lifts| *lifts > 0)
            .ok_or_else(|| format!("{ENV_PREFIX}APPROVALS_LIFTS must be a positive integer"))?,
    };
    let lift_seconds = match value(&format!("{ENV_PREFIX}APPROVALS_LIFT_SECONDS")) {
        None => DEFAULT_LIFT_SECONDS,
        Some(text) => text
            .parse::<u64>()
            .ok()
            .filter(|seconds| *seconds > 0)
            .ok_or_else(|| {
                format!("{ENV_PREFIX}APPROVALS_LIFT_SECONDS must be a positive integer")
            })?,
    };
    let state_dir = match value(&format!("{ENV_PREFIX}APPROVALS_STATE")) {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir),
        Some(_) => {
            return Err(format!(
                "{ENV_PREFIX}APPROVALS_STATE must be an absolute path"
            ));
        }
        None => {
            let base = if let Some(dir) =
                value("XDG_STATE_HOME").filter(|dir| Path::new(dir).is_absolute())
            {
                PathBuf::from(dir)
            } else {
                let home = value("HOME")
                    .ok_or_else(|| format!("HOME is unset: set {ENV_PREFIX}APPROVALS_STATE"))?;
                PathBuf::from(home).join(".local").join("state")
            };
            base.join(STATE_DIR_NAME)
        }
    };
    Ok(LiftSettings {
        state_dir,
        lifts,
        lift_seconds,
    })
}

/// A project as lifts know it: the forge's host and the project's numeric
/// id, so a renamed project keeps its lock and its counts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftPlace {
    pub host: String,
    pub project_id: u64,
}

impl LiftPlace {
    /// The project's approvals lock: `<dir>/<host>_<project id>.lock`.
    #[must_use]
    pub fn lock(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}_{}.lock", self.host, self.project_id))
    }

    /// PR `number`'s lift count: `<dir>/<host>_<project id>_<number>.lifts`,
    /// one line a lift.
    #[must_use]
    pub fn count(&self, dir: &Path, number: u64) -> PathBuf {
        dir.join(format!("{}_{}_{number}.lifts", self.host, self.project_id))
    }
}

/// Whether process `pid` is alive. A process of another user is alive.
#[must_use]
pub fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        !matches!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        )
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// A lock's line: `<pid> <detail>`, the detail naming what holds it (the
/// state file's path on GitLab, the PR on GitHub).
#[must_use]
pub fn lock_line(pid: u32, detail: &str) -> String {
    format!("{pid} {detail}\n")
}

/// The pid and detail a lock's line names, as [`lock_line`] writes it; `None`
/// when it is no such line.
#[must_use]
pub fn lock_holder(line: &str) -> Option<(u32, &str)> {
    let (pid, detail) = line.strip_suffix('\n').unwrap_or(line).split_once(' ')?;
    Some((pid.parse().ok()?, detail))
}

fn temporary(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.as_os_str().to_owned();
    name.push(format!(
        ".new-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(name)
}

/// Create `path` holding `line`, whole: written to a file of its own, then
/// hard-linked into place, so it is never seen half-written. Returns whether
/// it was made; `false` when it is there already.
///
/// # Errors
/// Names a file that can't be written or linked.
pub fn create(path: &Path, line: &str) -> Result<bool, String> {
    let aside = temporary(path);
    fs::write(&aside, line).map_err(|error| format!("{}: {error}", aside.display()))?;
    let linked = fs::hard_link(&aside, path);
    let _ = fs::remove_file(&aside);
    match linked {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Replace `path` with `line`, whole: written aside, then renamed over it.
pub(crate) fn replace(path: &Path, line: &str) -> Result<(), String> {
    let aside = temporary(path);
    fs::write(&aside, line).map_err(|error| format!("{}: {error}", aside.display()))?;
    fs::rename(&aside, path).map_err(|error| {
        let _ = fs::remove_file(&aside);
        format!("{}: {error}", path.display())
    })
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Remove `path` only while it holds `line`: only its holder removes a lock.
fn release(path: &Path, line: &str) {
    if fs::read_to_string(path).is_ok_and(|now| now == line) {
        let _ = fs::remove_file(path);
    }
}

/// A project's approvals lock, held until dropped.
#[derive(Debug)]
pub struct ApprovalsLock {
    path: PathBuf,
    line: String,
}

impl ApprovalsLock {
    /// Try once to take the lock at `path` with `line`. A lock whose process
    /// is gone (`alive` false) is taken over under `<lock>.take`, held the
    /// same way; a dead take-over's lock is taken over under
    /// `<lock>.take.take`. However many take one dead lock over at once,
    /// exactly one ends up holding it. `None` when a live process holds it.
    ///
    /// # Errors
    /// Names a lock file that can't be written or read.
    pub fn take(
        path: &Path,
        line: &str,
        alive: &dyn Fn(u32) -> bool,
    ) -> Result<Option<Self>, String> {
        Ok(take_at(path, line, alive, 0)?.then(|| Self {
            path: path.to_owned(),
            line: line.to_owned(),
        }))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Keep the lock held past this process: a GitLab restore that left
    /// something lifted keeps it, so the project's lifts wait until a later
    /// `approvals restore` takes it over from the dead pid.
    pub const fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for ApprovalsLock {
    fn drop(&mut self) {
        release(&self.path, &self.line);
    }
}

fn take_at(
    path: &Path,
    line: &str,
    alive: &dyn Fn(u32) -> bool,
    depth: usize,
) -> Result<bool, String> {
    if depth > TAKE_DEPTH {
        return Ok(false);
    }
    if create(path, line)? {
        return Ok(true);
    }
    let holder = match fs::read_to_string(path) {
        Ok(holder) => holder,
        // Released since: one more try, as a newcomer.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return create(path, line),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let pid = holder
        .split_whitespace()
        .next()
        .and_then(|pid| pid.parse::<u32>().ok());
    if pid.is_some_and(alive) {
        return Ok(false);
    }
    let take = with_suffix(path, ".take");
    if !take_at(&take, line, alive, depth + 1)? {
        return Ok(false);
    }
    // Holding the take-over lock, the lock is replaced only while it still
    // holds the dead line read above.
    let taken = match fs::read_to_string(path) {
        Ok(now) if now == holder => replace(path, line).map(|()| true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => create(path, line),
        Ok(_) => Ok(false),
        Err(error) => Err(format!("{}: {error}", path.display())),
    };
    release(&take, line);
    taken
}

/// The lifts a count file records: one line each; none when it is missing.
///
/// # Errors
/// Names a count file that can't be read.
pub fn lifts_used(path: &Path) -> Result<u32, String> {
    let text = super::read_optional_file(path)?;
    Ok(
        u32::try_from(text.lines().filter(|line| !line.trim().is_empty()).count())
            .unwrap_or(u32::MAX),
    )
}

/// Count one lift: append `<UTC time>\t<head>\t<pid>` to the count file,
/// whole. Called under the project's approvals lock alone.
///
/// # Errors
/// Names a count file that can't be read or written.
pub fn count_lift(path: &Path, head: &str) -> Result<(), String> {
    let mut text = super::read_optional_file(path)?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let _ = writeln!(text, "{}\t{head}\t{}", super::utc_now(), std::process::id());
    replace(path, &text)
}

/// What owes the approval, as a `lift` line lists it: the items joined by
/// `; `.
#[must_use]
pub fn owed_text(owed: &[Owed]) -> String {
    owed.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// The first two lines of every lift's first note, on both forges.
#[must_use]
pub fn note_head(authorization: &Authorization, pr: &str, head: &str) -> String {
    format!(
        "<!-- larch:approval-lift {} {} {pr} {head} -->\nlarch merges this PR without its approval, at `{head}`, authorized by {}.\n",
        authorization.kind.as_str(),
        authorization.reference,
        authorization.text()
    )
}

/// Whether a reference may stand in a note's marker: a nonempty word with
/// no `<`, `>`, or `--`.
fn markable(reference: &str) -> bool {
    !reference.is_empty()
        && !reference.contains("--")
        && !reference
            .chars()
            .any(|character| character.is_whitespace() || matches!(character, '<' | '>'))
}

/// The step note a lift's `bypassed` line leaves.
///
/// That is `approvals bypassed <what>`, `|` in `<what>` written as `/`. It
/// reads `land`'s line
/// (`approvals`, `bypassed`, `<what>`, `<PR URL>`, tab-separated) or a
/// hand-back's `approvals:` line, its tabs written as `|`.
#[must_use]
pub fn bypassed_note(line: &str) -> Option<String> {
    let line = line.trim().replace('\t', "|");
    let rest = line.strip_prefix("approvals|bypassed|")?;
    let (what, _url) = rest.rsplit_once('|')?;
    let what = what.trim();
    (!what.is_empty()).then(|| format!("approvals bypassed {}", what.replace('|', "/")))
}

/// `note` with `added` after it and a `; `.
///
/// A note of `-` or none becomes `added` alone. A note that already ends
/// with `added` is kept, so a record made again adds nothing.
#[must_use]
pub fn with_note(note: &str, added: &str) -> String {
    let note = note.trim();
    if note.is_empty() || note == "-" {
        return added.to_owned();
    }
    if note == added || note.ends_with(&format!("; {added}")) {
        return note.to_owned();
    }
    format!("{note}; {added}")
}

/// GitHub's lift (#9199): one admin merge at the agreed head.
///
/// GitHub records the merge as a bypass of the base branch's review rules.
/// The lift changes no repository setting; the lift count is the only state
/// it writes. In order: the PR read again ([`reread`]), the project's
/// approvals lock, the count against the cap, the caller's
/// `still_authorized`, the first note, the merges ([`send_merges`]), the lock
/// released, and the second note.
///
/// A forge read that fails before anything is sent is `lifted none`.
///
/// # Errors
/// A merge call that fails (after its second note).
pub async fn admin_merge(
    forge: &dyn RunForge,
    place: &LiftPlace,
    request: &LiftRequest<'_>,
) -> Result<LiftReport, Failure> {
    let pr = request.change;
    let head = request.head;
    let (change, owed) = match reread(forge, request).await {
        Ok(Ok(read)) => read,
        Ok(Err(report)) => return Ok(report),
        Err(failure) => return Ok(LiftReport::none(format!("a read failed: {failure}"))),
    };
    let Some((_, number)) = reference_parts(pr, '#') else {
        return Ok(LiftReport::none(format!("{pr} is no PR reference")));
    };
    let settings = request.settings;
    if let Err(error) = fs::create_dir_all(&settings.state_dir) {
        return Ok(LiftReport::none(format!(
            "{}: {error}",
            settings.state_dir.display()
        )));
    }
    let lock_path = place.lock(&settings.state_dir);
    let line = lock_line(std::process::id(), pr);
    let lock = match ApprovalsLock::take(&lock_path, &line, &alive) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return Ok(LiftReport::none(format!(
                "another lift holds {}",
                lock_path.display()
            )));
        }
        Err(why) => return Ok(LiftReport::none(why)),
    };
    let count = place.count(&settings.state_dir, number);
    match lifts_used(&count) {
        Ok(used) if used >= settings.lifts => return Ok(LiftReport::none(cap(settings))),
        Ok(_) => {}
        Err(why) => return Ok(LiftReport::none(why)),
    }
    if let Err(why) = (request.still_authorized)().await {
        return Ok(LiftReport::none(format!("no longer authorized: {why}")));
    }
    let what = owed_text(&owed);
    let note = format!(
        "{}\nThe merge is an admin merge, which bypasses these review rules of `{}`: {what}.\n",
        note_head(request.authorization, pr, head),
        change.base
    );
    if let Err(failure) = forge.post_comment(pr, &note).await {
        return Ok(LiftReport::none(format!("note refused: {failure}")));
    }
    let (stop, answer) = send_merges(forge, request, &count).await;
    drop(lock);
    let report = match (stop, answer) {
        (Some(why), _) => LiftReport::none(why),
        (None, Err(failure)) => {
            let _ = forge
                .post_comment(pr, &second_note(head, Err(&failure.to_string())))
                .await;
            return Err(failure);
        }
        (None, Ok(result)) => lift_outcome(result, &what, &change.url),
    };
    let outcome = match &report.result {
        MergeResult::Merged { commit, .. } => Ok(commit.as_str()),
        _ => Err(report
            .lines
            .first()
            .and_then(|line| line.strip_prefix("lifted none\t"))
            .unwrap_or("not merged")),
    };
    // The merge happened or not whatever this note's answer.
    let _ = forge.post_comment(pr, &second_note(head, outcome)).await;
    Ok(report)
}

/// `lifted none` for a PR whose lifts are all used.
fn cap(settings: &LiftSettings) -> String {
    format!("the lifts-per-PR cap ({}) is used", settings.lifts)
}

/// The PR read again before a lift: open, marked ready, at `head`, its
/// requirement `lift`, and, read after the requirement, the same base branch
/// and head. The PR as read first and what owes its approval, or the
/// `lifted none` report.
async fn reread(
    forge: &dyn RunForge,
    request: &LiftRequest<'_>,
) -> Result<Result<(ChangeRequest, Vec<Owed>), LiftReport>, Failure> {
    let (pr, head) = (request.change, request.head);
    let change = forge.read_change(pr).await?;
    let kept = if change.state != ChangeState::Open {
        Some(Kept::NotOpen)
    } else if change.draft {
        Some(Kept::Draft)
    } else if change.head != head {
        Some(Kept::HeadMoved(change.head.clone()))
    } else {
        None
    };
    if let Some(kept) = kept {
        return Ok(Err(LiftReport::none(kept.to_string())));
    }
    let Some(first) = request.merge.methods.first().copied() else {
        return Ok(Err(LiftReport::none("no merge method")));
    };
    let target = ApprovalTarget::Change {
        change: pr,
        head,
        methods: &[first],
    };
    let owed = match forge.approval_requirement(target).await? {
        Requirement::Lift(owed) => owed,
        Requirement::Kept(kept) => return Ok(Err(LiftReport::none(kept.to_string()))),
        Requirement::None => return Ok(Err(LiftReport::none("no approval is owed"))),
    };
    let again = forge.read_change(pr).await?;
    if again.base != change.base {
        return Ok(Err(LiftReport::none(format!(
            "the base branch changed from {} to {}",
            change.base, again.base
        ))));
    }
    if again.head != head {
        return Ok(Err(LiftReport::none(
            Kept::HeadMoved(again.head).to_string(),
        )));
    }
    if !markable(&request.authorization.reference) {
        return Ok(Err(LiftReport::none(
            "the authorization's reference is not one word",
        )));
    }
    Ok(Ok((change, owed)))
}

/// Send the admin merge in the landing's method order, the next method only
/// after a "not allowed" answer, each merge counted just before it is sent
/// and only while the cap allows. Why it stopped before a merge, if it did,
/// and the last answer.
async fn send_merges(
    forge: &dyn RunForge,
    request: &LiftRequest<'_>,
    count: &Path,
) -> (Option<String>, Result<MergeResult, Failure>) {
    let mut answer = Ok(MergeResult::MethodNotAllowed);
    for method in &request.merge.methods {
        match lifts_used(count) {
            Ok(used) if used >= request.settings.lifts => {
                return (Some(cap(request.settings)), answer);
            }
            Ok(_) => {}
            Err(why) => return (Some(why), answer),
        }
        if let Err(why) = count_lift(count, request.head) {
            return (Some(why), answer);
        }
        answer = forge
            .merge(request.change, request.head, *method, request.merge.squash)
            .await;
        if !matches!(answer, Ok(MergeResult::MethodNotAllowed)) {
            break;
        }
    }
    (None, answer)
}

/// The report of an admin merge's answer.
fn lift_outcome(result: MergeResult, what: &str, url: &str) -> LiftReport {
    let why = match &result {
        MergeResult::Merged { .. } => {
            return LiftReport {
                lines: vec![format!("bypassed\t{what}\t{url}")],
                result,
                left_lifted: false,
                merge_failure: None,
            };
        }
        MergeResult::ReviewRequired(review) => format!("GitHub refused the bypass: {}", review.why),
        MergeResult::HeadMoved => "the head moved before the merge".to_owned(),
        MergeResult::Conflict(message) => format!("conflict: {message}"),
        MergeResult::MethodNotAllowed => "no merge method is allowed".to_owned(),
        MergeResult::Queued => "GitHub queued the PR".to_owned(),
        MergeResult::QueueRed(why) => format!("the queue removed the PR: {why}"),
    };
    LiftReport {
        lines: vec![format!("lifted none\t{why}")],
        result,
        left_lifted: false,
        merge_failure: None,
    }
}

/// The second note: whether the admin merge merged, at which commit, or why
/// not.
fn second_note(head: &str, outcome: Result<&str, &str>) -> String {
    match outcome {
        Ok(commit) => {
            format!("larch's admin merge of this PR at `{head}` merged it as `{commit}`.\n")
        }
        Err(why) => {
            format!("larch's admin merge of this PR at `{head}` did not merge it: {why}.\n")
        }
    }
}

/// The lift section's own marker, its last line.
pub const LIFT_MARKER: &str = "<!-- larch:approvals-lift -->";

/// The skills that may write a filing marker.
pub const FILING_SKILLS: [&str; 3] = ["issue", "epic", "implement-epic"];

/// The heading that opens the section.
pub const HEADING: &str = "## Merging without an approval";

/// How the section's first sentence opens, before the branch.
const SECTION_OPENING: &str = "This project requires an approval to merge into `";

/// The forge's sentence: how the merge without an approval is made there.
#[must_use]
pub const fn forge_sentence(kind: ForgeKind) -> &'static str {
    match kind {
        ForgeKind::GitHub => {
            "It is merged by an admin merge of that PR at that head; nothing in the repository's settings changes."
        }
        ForgeKind::GitLab => {
            "The requirement's settings are lifted for that merge, then restored and read back; if a run is stopped in that window, the next run restores them."
        }
    }
}

/// The section for a project whose requirement on `branch` is `lift <owed>`.
#[must_use]
pub fn section(kind: ForgeKind, branch: &str, owed: &[Owed]) -> String {
    section_text(kind, branch, &owed_text(owed))
}

/// The section with `what` the requirement owes already spelled out.
fn section_text(kind: ForgeKind, branch: &str, what: &str) -> String {
    format!(
        "{HEADING}\n\n{SECTION_OPENING}{branch}`: {what}.\n\n\
         The run that merges this issue's PR may merge it without one, for that merge alone, \
         once the PR is green and reviewed to agreement, at its agreed head.\n{}\n\n{LIFT_MARKER}\n",
        forge_sentence(kind)
    )
}

/// How the `kept` note opens, before its reason.
const KEPT_OPENING: &str =
    "Its PR needs a person's approval to merge: larch keeps this project's requirement (";

/// The one-line note for a project whose requirement is `kept <why>`.
#[must_use]
pub fn kept_note(why: &str) -> String {
    format!("{KEPT_OPENING}{why}).\n")
}

/// The text about a requirement on `branch`: nothing for
/// `none`, the kept note, or the section.
#[must_use]
pub fn text_for(kind: ForgeKind, branch: &str, requirement: &Requirement) -> String {
    match requirement {
        Requirement::None => String::new(),
        Requirement::Kept(why) => kept_note(&why.to_string()),
        Requirement::Lift(owed) => section(kind, branch, owed),
    }
}

/// The filing marker `<!-- larch:filed-by <skill> <run> <key> -->`; `None`
/// when the skill is not one that files, or `run` or `key` is not a single
/// token.
#[must_use]
pub fn filed_by(skill: &str, run: &str, key: &str) -> Option<String> {
    let token = |value: &str| !value.is_empty() && !value.chars().any(char::is_whitespace);
    (FILING_SKILLS.contains(&skill) && token(run) && token(key))
        .then(|| format!("<!-- larch:filed-by {skill} {run} {key} -->"))
}

/// Whether `line` is a filing marker.
fn is_filing_marker(line: &str) -> bool {
    let Some(inner) = line
        .trim_end_matches('\r')
        .strip_prefix("<!-- larch:filed-by ")
        .and_then(|rest| rest.strip_suffix(" -->"))
    else {
        return false;
    };
    let parts: Vec<&str> = inner.split(' ').collect();
    matches!(parts.as_slice(), [skill, run, key]
        if FILING_SKILLS.contains(skill) && !run.is_empty() && !key.is_empty())
}

/// Why a body's markers do not hold, or `None` when they do: the body has
/// the lift marker, and a filing marker line after the first one.
#[must_use]
pub fn markers_missing(issue: &str, body: &str) -> Option<String> {
    let Some(at) = body.find(LIFT_MARKER) else {
        return Some(format!("{issue} has no approvals-lift section"));
    };
    let after = &body[at + LIFT_MARKER.len()..];
    if after.lines().skip(1).any(is_filing_marker) {
        None
    } else {
        Some(format!(
            "{issue}'s approvals-lift section has no filing marker after it"
        ))
    }
}

/// Whether the reader would take `body` for one that carries a lift section.
#[must_use]
pub fn carries_lift_section(body: &str) -> bool {
    markers_missing("", body).is_none()
}

/// `body` without the section and filing marker an earlier `/issue` or
/// `/epic` put after it; `None` unless they end the body exactly as written
/// there, so no text a person added is dropped unseen.
#[must_use]
pub fn without_lift_section(body: &str) -> Option<&str> {
    let start = body.rfind(&format!("\n\n{HEADING}\n"))?;
    let rest = &body[..start];
    let (section, marker) = body[start + 2..].trim_end().rsplit_once('\n')?;
    (is_written_section(section) && is_filing_marker(marker) && !carries_lift_section(rest))
        .then_some(rest)
}

/// Whether `text` is a [`section`] for either forge, with nothing added.
fn is_written_section(text: &str) -> bool {
    let Some((branch, what)) = text
        .strip_prefix(HEADING)
        .and_then(|rest| rest.strip_prefix("\n\n"))
        .and_then(|rest| rest.strip_prefix(SECTION_OPENING))
        .and_then(|rest| rest.split_once("`: "))
        .and_then(|(branch, rest)| Some((branch, rest.split_once(".\n\n")?.0)))
    else {
        return false;
    };
    is_branch(branch)
        && what.split("; ").all(is_owed)
        && [ForgeKind::GitHub, ForgeKind::GitLab]
            .into_iter()
            .any(|kind| section_text(kind, branch, what).trim_end() == text)
}

/// Whether `text` can be a branch name: one word.
fn is_branch(text: &str) -> bool {
    !text.is_empty() && !text.contains(char::is_whitespace)
}

/// Whether `text` is one [`Owed`] as [`owed_text`] writes it. A rule's name
/// is free text on one line, so only its place is checked; one with `; ` in
/// it is not recognized, and its section stays for a person to judge.
fn is_owed(text: &str) -> bool {
    let count = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let reviews = |text: &str| text.strip_suffix(" approving review(s)").is_some_and(count);
    let required = |text: &str| {
        text.strip_suffix(')')
            .and_then(|text| text.rsplit_once(" ("))
            .is_some_and(|(name, required)| !name.is_empty() && count(required))
    };
    if text.contains('\n') {
        return false;
    }
    if let Some(branch) = text.strip_prefix("code owners on ") {
        return is_branch(branch);
    }
    if let Some(rest) = text.strip_prefix("protection on ") {
        return rest.split_once(": ").is_some_and(|(branch, rest)| {
            is_branch(branch) && reviews(rest.strip_suffix(", last push approval").unwrap_or(rest))
        });
    }
    if let Some(rest) = text.strip_prefix("ruleset ") {
        return rest.rsplit_once(": ").is_some_and(|(name, rest)| {
            !name.is_empty() && (rest == "code owners" || reviews(rest))
        });
    }
    if let Some(rest) = text.strip_prefix("approvals before merge ") {
        return rest
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(count);
    }
    text.strip_prefix("MR rule ")
        .or_else(|| text.strip_prefix("rule "))
        .is_some_and(required)
}

/// Whether an issue's lift section is honoured for a PR in `pr_project`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Honoured {
    Honoured,
    NotHonoured(String),
}

impl std::fmt::Display for Honoured {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Honoured => formatter.write_str("honoured"),
            Self::NotHonoured(why) => write!(formatter, "not honoured: {why}"),
        }
    }
}

/// Whether `account` is at `Maintain` or above in `project`; `Err` names
/// the read that failed.
async fn maintains(forge: &dyn RunForge, project: &str, account: &Account) -> Result<bool, String> {
    forge
        .access_level(project, account)
        .await
        .map(|tier| tier >= AccessTier::Maintain)
        .map_err(|_| format!("can't read {}'s access in {project}", account.login))
}

/// Whether `issue`'s lift section, read live, is honoured for a PR in `pr_project`.
///
/// It is when the markers hold, and the author and every editor of the body
/// are at `Maintain` or above in `pr_project`. Any read that fails is `not
/// honoured`.
pub async fn lift_section_honoured(
    forge: &dyn RunForge,
    issue: &str,
    pr_project: &str,
) -> Honoured {
    match check(forge, issue, pr_project).await {
        Ok(()) => Honoured::Honoured,
        Err(why) => Honoured::NotHonoured(why),
    }
}

async fn check(forge: &dyn RunForge, issue: &str, pr_project: &str) -> Result<(), String> {
    let view = forge
        .read_issue(issue)
        .await
        .map_err(|_| format!("can't read {issue}"))?;
    if let Some(why) = markers_missing(issue, &view.body) {
        return Err(why);
    }
    let author = view
        .author
        .ok_or_else(|| format!("can't read {issue}'s author"))?;
    if !maintains(forge, pr_project, &author).await? {
        return Err(format!(
            "{issue}'s author, {}, is below Maintain in {pr_project}",
            author.login
        ));
    }
    let editors = forge
        .issue_editors(issue)
        .await
        .map_err(|_| format!("can't read {issue}'s edit history"))?;
    for editor in editors {
        if !maintains(forge, pr_project, &editor).await? {
            return Err(format!(
                "{issue}'s description was changed by {}, below Maintain in {pr_project}",
                editor.login
            ));
        }
    }
    Ok(())
}

/// The state file: `<host>_<project id>.<UTC time>.<pid>.json`, the time as
/// `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn state_path(state_dir: &Path, host: &str, project_id: u64, utc: &str, pid: u32) -> PathBuf {
    state_dir.join(format!("{host}_{project_id}.{utc}.{pid}.json"))
}

/// Whether `name` is a state file of the project `<host>_<project id>`.
#[must_use]
pub fn is_project_state(name: &str, host: &str, project_id: u64) -> bool {
    let prefix = format!("{host}_{project_id}.");
    name.strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(".json"))
        .is_some_and(|middle| {
            middle
                .split_once('.')
                .is_some_and(|(utc, pid)| !utc.is_empty() && pid.parse::<u32>().is_ok())
        })
}

/// The first note: its header, then each setting and the value it is lifted
/// to. It never carries the operator's own words.
#[must_use]
pub fn first_note(
    authorization: &Authorization,
    pr: &str,
    head: &str,
    lifted: &[(String, String)],
) -> String {
    let mut note = note_head(authorization, pr, head);
    note.push('\n');
    for (setting, value) in lifted {
        let _ = writeln!(note, "- `{setting}` is lifted to `{value}`");
    }
    note
}

/// One tab-separated report line of a lift or a restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportLine {
    Paused(Vec<u64>),
    Restored {
        what: String,
        seconds: u64,
    },
    LiftedNone(String),
    MergedInWindow(Vec<u64>),
    AutoMergeNotSetAgain {
        iid: u64,
        why: String,
    },
    ChangedLeft(String),
    MergedLeft(String),
    Differs(String),
    LeftLifted {
        setting: String,
        value: String,
        call: String,
    },
    AutoMergeUnresolved {
        iid: u64,
        why: String,
    },
}

fn iids(list: &[u64]) -> String {
    list.iter()
        .map(|iid| format!("!{iid}"))
        .collect::<Vec<_>>()
        .join(",")
}

impl ReportLine {
    /// Whether this line means the restore did not finish, so the state file
    /// and the lock are kept.
    #[must_use]
    pub const fn is_left(&self) -> bool {
        matches!(
            self,
            Self::LeftLifted { .. } | Self::AutoMergeUnresolved { .. }
        )
    }
}

impl fmt::Display for ReportLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paused(list) => write!(f, "paused\t{}", iids(list)),
            Self::Restored { what, seconds } => write!(f, "restored\t{what}\t{seconds}"),
            Self::LiftedNone(why) => write!(f, "lifted none\t{why}"),
            Self::MergedInWindow(list) => write!(f, "merged in the window\t{}", iids(list)),
            Self::AutoMergeNotSetAgain { iid, why } => {
                write!(f, "auto-merge not set again\t!{iid}: {why}")
            }
            Self::ChangedLeft(setting) => write!(f, "changed, left\t{setting}"),
            Self::MergedLeft(setting) => write!(f, "merged, left\t{setting}"),
            Self::Differs(setting) => write!(f, "differs\t{setting}"),
            Self::LeftLifted {
                setting,
                value,
                call,
            } => write!(f, "left lifted\t{setting}\t{value}\t{call}"),
            Self::AutoMergeUnresolved { iid, why } => {
                write!(f, "auto-merge unresolved\t!{iid}: {why}")
            }
        }
    }
}

/// What a restore does with one recorded setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingRestore {
    /// It still has the lifted value: write the recorded value back.
    WriteBack,
    /// A person changed it, or it was deleted: leave it (`changed, left`).
    ChangedLeft,
    /// An MR rule on a merged MR, which GitLab refuses to change
    /// (`merged, left`).
    MergedLeft,
}

/// The restore's decision for one setting from what it reads now: `None`
/// when the setting is gone.
#[must_use]
pub fn restore_setting(
    lifted: &str,
    current: Option<&str>,
    merged_mr_rule: bool,
) -> SettingRestore {
    match current {
        Some(value) if value == lifted => {
            if merged_mr_rule {
                SettingRestore::MergedLeft
            } else {
                SettingRestore::WriteBack
            }
        }
        _ => SettingRestore::ChangedLeft,
    }
}

/// The window's time left, in seconds, `elapsed` seconds after it opened;
/// every wait inside it is cut to this.
#[must_use]
pub const fn window_left(cap: u64, elapsed: u64) -> u64 {
    cap.saturating_sub(elapsed)
}

/// One `approvals restore` line's word for one state file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreWord {
    UnderWay,
    Restored,
    AlreadyRestored,
    ChangedLeft,
    Left,
}

impl fmt::Display for RestoreWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnderWay => "under way",
            Self::Restored => "restored",
            Self::AlreadyRestored => "already restored",
            Self::ChangedLeft => "changed, left",
            Self::Left => "left",
        })
    }
}

/// `approvals restore`'s exit code: 3 when any file is `left`, otherwise 0.
#[must_use]
pub fn restore_exit(words: &[RestoreWord]) -> i32 {
    if words.contains(&RestoreWord::Left) {
        3
    } else {
        0
    }
}

/// A recorded setting's or paused MR's outcome, marked once it is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// Written back, or set again.
    Restored,
    /// Restored, but its other fields changed meanwhile.
    Differs,
    /// Changed by a person, or deleted, and left.
    ChangedLeft,
    /// An MR rule on a merged MR, left as lifted.
    MergedLeft,
    /// A paused MR that was not set again; its note asks its author to.
    NotSetAgain,
    /// A paused MR that merged or closed, or a record dropped.
    Dropped,
}

/// One approval setting the lift changed, with its value before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedSetting {
    /// What it is, as the notes and report lines name it.
    pub name: String,
    /// The value before the lift, as the forge reads it whole.
    pub original: String,
    /// The value the lift set.
    pub lifted: String,
    /// Its other fields as read before the lift, so a restore can tell
    /// whether they changed meanwhile (`differs`).
    #[serde(default)]
    pub rest: String,
    /// Whether it is one of the lifted MR's own rules.
    #[serde(default)]
    pub mr_rule: bool,
    /// Set once it is settled.
    #[serde(default)]
    pub outcome: Option<Outcome>,
}

/// One other MR whose auto-merge was paused, recorded before the cancel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PausedMr {
    pub iid: u64,
    pub head: String,
    pub merge_user: String,
    pub strategy: String,
    pub squash: bool,
    pub should_remove_source_branch: bool,
    pub force_remove_source_branch: bool,
    /// Set once it is settled.
    #[serde(default)]
    pub outcome: Option<Outcome>,
}

/// The lift's state file, written before any change and updated as the lift
/// and its restore go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiftState {
    pub host: String,
    pub project_id: u64,
    pub pr: u64,
    /// The lifted MR's reference, such as `g/p!12`, which a later restore
    /// reads and writes through.
    #[serde(default)]
    pub change: String,
    pub head: String,
    pub pid: u32,
    /// The settings recorded, in the order they were lifted.
    #[serde(default)]
    pub settings: Vec<RecordedSetting>,
    /// The other MRs paused.
    #[serde(default)]
    pub paused: Vec<PausedMr>,
    /// The other MRs whose auto-merge was cancelled and noted, as the
    /// second note lists them.
    #[serde(default)]
    pub paused_iids: Vec<u64>,
    /// Whether the first note was posted, so the second one is owed once the
    /// restore finishes.
    #[serde(default)]
    pub noted: bool,
    /// Unix seconds of the first settings write.
    #[serde(default)]
    pub window_opened: Option<u64>,
    /// Unix seconds once every setting's outcome is marked.
    #[serde(default)]
    pub window_closed: Option<u64>,
    /// Whether the restore finished.
    #[serde(default)]
    pub restored: bool,
}

impl LiftState {
    /// A new state file's content, before any change.
    #[must_use]
    pub const fn new(host: String, project_id: u64, pr: u64, head: String, pid: u32) -> Self {
        Self {
            host,
            project_id,
            pr,
            change: String::new(),
            head,
            pid,
            settings: Vec::new(),
            paused: Vec::new(),
            paused_iids: Vec::new(),
            noted: false,
            window_opened: None,
            window_closed: None,
            restored: false,
        }
    }

    /// The state as written to its file.
    ///
    /// # Errors
    /// When it does not serialize.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|mut text| {
                text.push('\n');
                text
            })
            .map_err(|error| format!("lift state: {error}"))
    }

    /// A state file's content.
    ///
    /// # Errors
    /// When it is not a lift state.
    pub fn parse(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|error| format!("lift state: {error}"))
    }

    /// The settings whose outcome is still outstanding: what a later restore
    /// reads and writes.
    pub fn outstanding_settings(&self) -> impl Iterator<Item = &RecordedSetting> {
        self.settings
            .iter()
            .filter(|setting| setting.outcome.is_none())
    }

    /// The paused MRs still outstanding. They are set again only once every
    /// setting is settled, so until then this is every unsettled one.
    pub fn outstanding_paused(&self) -> impl Iterator<Item = &PausedMr> {
        self.paused.iter().filter(|mr| mr.outcome.is_none())
    }

    /// Whether every recorded setting is settled, so paused MRs may be set
    /// again.
    #[must_use]
    pub fn settings_settled(&self) -> bool {
        self.outstanding_settings().next().is_none()
    }

    /// The seconds the settings were lifted, once the window is recorded.
    #[must_use]
    pub fn seconds_lifted(&self) -> Option<u64> {
        Some(self.window_closed?.saturating_sub(self.window_opened?))
    }
}

pub mod binding;
pub mod disk;
pub mod left;
pub mod live;

#[cfg(test)]
mod tests;
