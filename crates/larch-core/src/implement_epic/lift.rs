//! A lift of an owed approval (#9198, #9199), and an issue's approvals-lift
//! section (#9201).
//!
//! Its settings, the project's approvals lock, the per-PR lift count, the
//! first note's lines, the report lines and the step note they leave, and
//! GitHub's admin merge at the agreed head.
//!
//! The state directory, the settings, the lock and the count are one
//! definition for both bindings: GitLab's lift takes the same lock and counts
//! in the same files. The lock and the count live on the machine that lifts.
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
use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Lifts allowed per PR when `APPROVALS_LIFTS` is unset.
pub const DEFAULT_LIFTS: u32 = 3;

/// The state directory's name under `$XDG_STATE_HOME` or `~/.local/state`.
pub const STATE_DIR_NAME: &str = "larch-implement-epic-approvals";

/// The most `.take` steps a lock is taken over through.
const TAKE_DEPTH: usize = 8;

/// Where lifts keep their lock and counts, and how many lifts a PR may have.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiftSettings {
    pub state_dir: PathBuf,
    pub lifts: u32,
}

/// Read `APPROVALS_STATE` and `APPROVALS_LIFTS`.
///
/// `lookup` is given every variable's full name. The state directory
/// defaults to
/// `${XDG_STATE_HOME:-$HOME/.local/state}/larch-implement-epic-approvals`,
/// outside every run directory and `TMPDIR`, so it outlives a run and a
/// reboot.
///
/// # Errors
/// Refuses a state directory that is not absolute, a lift count that is not
/// a whole number above 0, and no `HOME` when the default is needed.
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
    Ok(LiftSettings { state_dir, lifts })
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
fn replace(path: &Path, line: &str) -> Result<(), String> {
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
    let what = owed_text(owed);
    format!(
        "{HEADING}\n\nThis project requires an approval to merge into `{branch}`: {what}.\n\n\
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

/// What `lift-section` prints for a requirement on `branch`: nothing for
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

/// What `/issue --approvals-lift` and `/epic --approvals-lift` add to each
/// issue they file, read back from `lift-section`'s output: nothing for
/// `none`, the one-line note for `kept`, the section for `lift`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Addition {
    None,
    Kept(String),
    Lift(String),
}

impl Addition {
    /// Read `lift-section`'s output.
    ///
    /// # Errors
    /// Text that is none of the three outputs.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::None);
        }
        let text = text.trim_end_matches('\n');
        if text.starts_with(HEADING)
            && text.ends_with(LIFT_MARKER)
            && text.matches(LIFT_MARKER).count() == 1
        {
            return Ok(Self::Lift(text.to_owned()));
        }
        if !text.contains('\n') && text.starts_with(KEPT_OPENING) && text.ends_with(").") {
            return Ok(Self::Kept(text.to_owned()));
        }
        Err("the approvals-lift text is not `lift-section` output".to_owned())
    }

    /// The requirement it came from: `none`, `kept` or `lift`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Kept(_) => "kept",
            Self::Lift(_) => "lift",
        }
    }

    /// What follows a body that `skill`'s filing `run` files as item `key`:
    /// the note, or the section and its filing marker; `None` for `none`.
    ///
    /// # Errors
    /// A `run` or `key` that is not a single token.
    pub fn tail(&self, skill: &str, run: &str, key: &str) -> Result<Option<String>, String> {
        match self {
            Self::None => Ok(None),
            Self::Kept(note) => Ok(Some(note.clone())),
            Self::Lift(section) => filed_by(skill, run, key)
                .map(|marker| Some(format!("{section}\n{marker}")))
                .ok_or_else(|| format!("`{run}` or `{key}` is no single token")),
        }
    }

    /// `body`, then a blank line and the [`Addition::tail`], with no trailing
    /// newline; `body` unchanged for `none`.
    ///
    /// # Errors
    /// As [`Addition::tail`].
    pub fn apply(&self, body: &str, skill: &str, run: &str, key: &str) -> Result<String, String> {
        Ok(self.tail(skill, run, key)?.map_or_else(
            || body.to_owned(),
            |tail| format!("{}\n\n{tail}", body.trim_end_matches('\n')),
        ))
    }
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

#[cfg(test)]
mod tests;
