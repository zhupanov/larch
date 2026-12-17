//! The approval lift's pure parts (#9198).
//!
//! Its settings, the names of its lock, state and count files, the per-PR
//! lift count, the first note's header, the report lines, and the restore's
//! decision for one setting, and the state file's format.
//!
//! The state directory, `APPROVALS_STATE`, `APPROVALS_LIFTS`, the project
//! lock and the per-PR count are shared with the GitHub binding.
//! `APPROVALS_LIFT_SECONDS` is GitLab's alone.

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::settings::ENV_PREFIX;

/// Lifts allowed per PR when `APPROVALS_LIFTS` is unset.
pub const DEFAULT_LIFTS: u32 = 3;

/// The window's cap in seconds when `APPROVALS_LIFT_SECONDS` is unset.
pub const DEFAULT_LIFT_SECONDS: u64 = 30;

/// The lift's settings, each read from `LARCH_IMPLEMENT_EPIC_<NAME>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiftSettings {
    /// Where lift state, counts and locks live.
    pub state_dir: PathBuf,
    /// Lifts allowed per PR.
    pub lifts: u32,
    /// The window's cap in seconds.
    pub lift_seconds: u64,
}

fn setting(lookup: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    lookup(&format!("{ENV_PREFIX}{name}"))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// The lift's settings. `APPROVALS_STATE` defaults to
/// `${XDG_STATE_HOME:-$HOME/.local/state}/larch-implement-epic-approvals`,
/// read through the same `lookup`.
///
/// # Errors
/// Refuses a malformed value, and a state directory that is not absolute or
/// has no home to default under.
pub fn lift_settings(lookup: impl Fn(&str) -> Option<String>) -> Result<LiftSettings, String> {
    let state_dir = if let Some(dir) = setting(&lookup, "APPROVALS_STATE") {
        PathBuf::from(dir)
    } else {
        let base = lookup("XDG_STATE_HOME")
            .filter(|dir| !dir.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                lookup("HOME")
                    .filter(|home| !home.trim().is_empty())
                    .map(|home| Path::new(&home).join(".local/state"))
            })
            .ok_or_else(|| {
                format!("{ENV_PREFIX}APPROVALS_STATE is unset and neither XDG_STATE_HOME nor HOME is set")
            })?;
        base.join("larch-implement-epic-approvals")
    };
    if !state_dir.is_absolute() {
        return Err(format!(
            "{ENV_PREFIX}APPROVALS_STATE must be an absolute path"
        ));
    }
    let lifts = setting(&lookup, "APPROVALS_LIFTS").map_or(Ok(DEFAULT_LIFTS), |text| {
        text.parse::<u32>()
            .map_err(|_| format!("{ENV_PREFIX}APPROVALS_LIFTS must be a whole number, 0 or more"))
    })?;
    let lift_seconds = setting(&lookup, "APPROVALS_LIFT_SECONDS")
        .map_or(Ok(DEFAULT_LIFT_SECONDS), |text| {
            text.parse::<u64>()
                .ok()
                .filter(|seconds| *seconds > 0)
                .ok_or_else(|| {
                    format!("{ENV_PREFIX}APPROVALS_LIFT_SECONDS must be a whole number of seconds, 1 or more")
                })
        })?;
    Ok(LiftSettings {
        state_dir,
        lifts,
        lift_seconds,
    })
}

/// A host as it appears in a file name: anything but `[A-Za-z0-9.-]` becomes
/// `_`, so a host with a port stays one path component.
fn host_part(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The project's lock: `<state dir>/<host>_<project id>.lock`, keyed by the
/// forge's numeric project id so a renamed project keeps its lock.
#[must_use]
pub fn lock_path(state_dir: &Path, host: &str, project_id: u64) -> PathBuf {
    state_dir.join(format!("{}_{project_id}.lock", host_part(host)))
}

/// The lock a dead lock is taken over under: `<lock>.take`.
#[must_use]
pub fn takeover_path(lock: &Path) -> PathBuf {
    let mut name = lock.as_os_str().to_owned();
    name.push(".take");
    PathBuf::from(name)
}

/// A lock file's content: the pid and the state file's path, one a line.
#[must_use]
pub fn lock_content(pid: u32, state_file: &Path) -> String {
    format!("{pid}\n{}\n", state_file.display())
}

/// The pid and state file a lock's content names, or `None` when malformed.
#[must_use]
pub fn parse_lock(content: &str) -> Option<(u32, PathBuf)> {
    let mut lines = content.lines();
    let pid = lines
        .next()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|pid| *pid > 0)?;
    let state = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())?;
    lines.next().is_none().then(|| (pid, PathBuf::from(state)))
}

/// The state file: `<host>_<project id>.<UTC time>.<pid>.json`, the time as
/// `YYYYMMDDTHHMMSSZ`.
#[must_use]
pub fn state_path(state_dir: &Path, host: &str, project_id: u64, utc: &str, pid: u32) -> PathBuf {
    state_dir.join(format!("{}_{project_id}.{utc}.{pid}.json", host_part(host)))
}

/// Whether `name` is a state file of the project `<host>_<project id>`.
#[must_use]
pub fn is_project_state(name: &str, host: &str, project_id: u64) -> bool {
    let prefix = format!("{}_{project_id}.", host_part(host));
    name.strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(".json"))
        .is_some_and(|middle| {
            middle
                .split_once('.')
                .is_some_and(|(utc, pid)| !utc.is_empty() && pid.parse::<u32>().is_ok())
        })
}

/// The per-PR lift count's file: `<host>_<project id>_<PR>.lifts`, holding
/// the number of lifts taken as one decimal line.
#[must_use]
pub fn count_path(state_dir: &Path, host: &str, project_id: u64, pr: u64) -> PathBuf {
    state_dir.join(format!("{}_{project_id}_{pr}.lifts", host_part(host)))
}

/// The lifts taken so far from a count file's content: an absent file is 0.
///
/// # Errors
/// Refuses content that is not one whole number, so a damaged count lifts
/// nothing rather than resetting.
pub fn parse_count(content: Option<&str>) -> Result<u32, String> {
    content.map_or(Ok(0), |text| {
        text.trim()
            .parse::<u32>()
            .map_err(|_| format!("the lift count file holds {text:?}, not a number"))
    })
}

/// Take one lift: the new count, or the `lifted none` reason when the cap is
/// used.
///
/// # Errors
/// `the lifts-per-PR cap (<n>) is used` when `taken` has reached `cap`.
pub fn take_lift(taken: u32, cap: u32) -> Result<u32, String> {
    if taken >= cap {
        Err(format!("the lifts-per-PR cap ({cap}) is used"))
    } else {
        Ok(taken + 1)
    }
}

/// What authorizes a lift, as it is published.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Authorization {
    /// The approvals-lift section of an issue, such as `#12`.
    Section { issue: String },
    /// The operator's answer `lift` to a question, such as `q3`.
    Answer { question: String },
    /// The operator's standing grant, such as `g1`. `words` stay in the run's
    /// own records and are never published.
    Grant { grant: String, words: String },
}

impl Authorization {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Section { .. } => "section",
            Self::Answer { .. } => "answer",
            Self::Grant { .. } => "grant",
        }
    }

    fn reference(&self) -> &str {
        match self {
            Self::Section { issue } => issue,
            Self::Answer { question } => question,
            Self::Grant { grant, .. } => grant,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Section { issue } => format!("the approvals-lift section of {issue}"),
            Self::Answer { question } => format!("the operator's answer \"lift\" to {question}"),
            Self::Grant { grant, .. } => format!("the operator's standing grant {grant}"),
        }
    }
}

/// The first note's opening two lines, the same on both forges.
#[must_use]
pub fn first_note_header(authorization: &Authorization, pr: &str, head: &str) -> String {
    format!(
        "<!-- larch:approval-lift {} {} {pr} {head} -->\nlarch merges this PR without its approval, at `{head}`, authorized by {}.\n",
        authorization.kind(),
        authorization.reference(),
        authorization.text()
    )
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
    let mut note = first_note_header(authorization, pr, head);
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
pub mod live;

#[cfg(test)]
mod tests;
