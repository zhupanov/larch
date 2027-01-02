//! The configuration (section 2). Each setting is read from a
//! `LARCH_IMPLEMENT_EPIC_<NAME>` environment variable; unset or blank keeps
//! the default, and a malformed value is refused rather than guessed.

use super::protocol;
use crate::VendorProgram;

/// One `/implement-epic` setting: its name and its default, as the docs list them.
pub const SETTINGS: [(&str, &str); 28] = [
    ("AGENTS", "12"),
    ("TOTAL", "10"),
    ("TRIPWIRE", "100"),
    ("TRIPWIRE_STEPS", "3"),
    ("DRIVER_CONTEXT", "200000"),
    ("CONTEXT", "150000"),
    ("AWAIT_SECONDS", "150"),
    ("AWAIT_POLL", "5"),
    ("WATCH_SECONDS", "60"),
    ("WAKE_SECONDS", "600"),
    ("MERGE_METHOD", "squash,merge,rebase"),
    (
        "LAND_LOCKS",
        "${XDG_STATE_HOME:-$HOME/.local/state}/larch/implement-epic/locks",
    ),
    ("SKILL_BUGS_REPO", "-"),
    ("PROTOCOL", "2"),
    ("LOOP_PID", "-"),
    ("PRICES", "-"),
    ("ROUND_LOCK_SECONDS", "60"),
    ("REVIEWERS", "-"),
    ("PROBE_SECONDS", "30"),
    ("CLI_SECONDS", "900"),
    ("CODEX_PLACES", "10"),
    ("CLAUDE_PLACES", "4"),
    ("GRACE_SECONDS", "2"),
    ("FIXER_CONTEXT", "150000"),
    ("HANDBACK_CONTEXT", "250000"),
    (
        "APPROVALS_STATE",
        "${XDG_STATE_HOME:-$HOME/.local/state}/larch-implement-epic-approvals",
    ),
    ("APPROVALS_LIFTS", "3"),
    ("APPROVALS_LIFT_SECONDS", "30"),
];

/// The environment prefix of every setting.
pub const ENV_PREFIX: &str = "LARCH_IMPLEMENT_EPIC_";

/// Protocol 2's limit per step, in cents, with `TRIPWIRE` unset (#9845).
pub const TRIPWIRE_CENTS: u64 = 10_000;

/// Fixed limits the spec names but does not make configurable.
pub mod limits {
    /// A comment longer than this continues in a `:2` comment.
    pub const COMMENT_SPLIT: usize = 65_000;
    /// Protocol 2: the whole epic body's limit on GitHub, in characters.
    pub const GITHUB_BODY_LIMIT: usize = 65_536;
    /// Protocol 2: the whole epic body's limit on GitLab, in UTF-8 bytes,
    /// leaving room under its 1 MiB for a person's edits and `/epic`'s record.
    pub const GITLAB_BODY_LIMIT: usize = 900_000;
    /// A continuation has at most this many lines.
    pub const CONTINUATION_LINES: usize = 60;
    /// Fix rounds per finding before it escalates.
    pub const ROUNDS_PER_FINDING: u32 = 2;
    /// CI wait: poll, limit, infrastructure retries per job, no-CI probe.
    pub const CI_POLL_SECONDS: u64 = 30;
    pub const CI_LIMIT_SECONDS: u64 = 7_200;
    pub const CI_INFRA_RETRIES: u32 = 2;
    pub const CI_NONE_PROBE_SECONDS: u64 = 60;
    /// How long a head with no check waits when whether a workflow applies
    /// can't be told (GitHub, #9771).
    pub const CI_UNSURE_SECONDS: u64 = 300;
    /// How long checks that should come may take to register (GitHub, #9771).
    pub const CI_REGISTER_SECONDS: u64 = 900;
    /// Protocol 2: a head with a CI configuration and no pipeline has its CI
    /// started once this long into the wait.
    pub const CI_START_SECONDS: u64 = 120;
    /// Protocol 2: a failed start counts as the one started when a pipeline
    /// was created no earlier than this before the first try.
    pub const CI_START_ADOPT_SECONDS: i64 = 60;
    /// Protocol 2: tries of one read, and of a start, before the wait fails.
    pub const CI_READ_TRIES: u32 = 5;
    /// Protocol 2: polls in a row that read the open change as conflicting
    /// with its target, with no gating checks at its head, before the wait
    /// ends `conflict`.
    pub const CI_CONFLICT_POLLS: u32 = 2;
    /// Protocol 2: how long a wait gives an external check shown not to be
    /// required, from the first poll that saw it pending (#9770).
    pub const CI_OPTIONAL_SECONDS: i64 = 600;
    /// A job is slow when it is more than this factor and this many seconds
    /// over the base branch's same-named job.
    pub const SLOW_FACTOR: u64 = 2;
    pub const SLOW_SECONDS: u64 = 120;
    /// Landing: tries, lock poll, lock note interval, merge-status wait.
    pub const LANDING_TRIES: u32 = 5;
    /// The target's advances one landing brings into a PR, apart from its tries.
    pub const BASE_ADVANCES: u32 = 3;
    pub const LOCK_POLL_SECONDS: u64 = 10;
    pub const LOCK_NOTE_SECONDS: u64 = 300;
    /// How long a protocol-2 landing waits for its project's lock.
    pub const LANDING_QUEUE_SECONDS: u64 = 7_200;
    pub const MERGE_STATUS_SECONDS: u64 = 300;
    /// Post-merge wait on the default branch.
    pub const POST_MERGE_SECONDS: u64 = 3_600;
    /// Owner deadlines: the floor, and the floor with a CI wait.
    pub const DEADLINE_MINUTES: u64 = 10;
    pub const DEADLINE_CI_MINUTES: u64 = 30;
    /// How long after its brief a fixer's work moves its owner's deadline, as
    /// long as a CI wait may.
    pub const FIXER_WORK_SECONDS: i64 = 7_200;
    /// How long after its `stop:` a late owner may wait out its fixer.
    pub const LATE_FIXER_SECONDS: i64 = 3_600;
    /// Agents measure their context every this many tool calls.
    pub const MEASURE_EVERY_CALLS: u32 = 30;
    /// The local-command timeout in seconds, set through the Bash parameter.
    pub const LOCAL_COMMAND_SECONDS: u64 = 170;
    /// An epic's write lock (protocol 2): the longest wait for it, its poll,
    /// and the reads of a body that changed before the write gives up.
    pub const EPIC_LOCK_WAIT_SECONDS: u64 = 300;
    pub const EPIC_LOCK_POLL_SECONDS: u64 = 1;
    pub const EPIC_WRITE_TRIES: u32 = 5;
}

/// The resolved settings of one run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    pub agents: usize,
    /// How many child issues all runs on the machine work on at once (#10674).
    pub total: usize,
    /// The tripwire's limit in cents; `None` keeps the default of the run's
    /// protocol.
    pub tripwire_cents: Option<u64>,
    pub tripwire_steps: u64,
    pub driver_context: u64,
    pub context: u64,
    pub await_seconds: u64,
    pub await_poll: u64,
    pub watch_seconds: u64,
    pub wake_seconds: u64,
    pub merge_method: Vec<MergeMethod>,
    /// `None` keeps the default lock directory, resolved by the caller.
    pub land_locks: Option<String>,
    /// `None` logs the skill's own bugs only.
    pub skill_bugs_repo: Option<String>,
    /// A prices file in place of the shipped one (protocol 2); `None` keeps
    /// the shipped file.
    pub prices: Option<String>,
}

/// A merge method a landing may try.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "squash" => Some(Self::Squash),
            "merge" => Some(Self::Merge),
            "rebase" => Some(Self::Rebase),
            _ => None,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            agents: 12,
            total: 10,
            tripwire_cents: None,
            tripwire_steps: 3,
            driver_context: 200_000,
            context: 150_000,
            await_seconds: 150,
            await_poll: 5,
            watch_seconds: 60,
            wake_seconds: 600,
            merge_method: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
            land_locks: None,
            skill_bugs_repo: None,
            prices: None,
        }
    }
}

impl Settings {
    /// Read every setting through `lookup`, given the name without its prefix.
    ///
    /// # Errors
    /// Names the first malformed setting.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let value = |name: &str| {
            lookup(&format!("{ENV_PREFIX}{name}"))
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let number = |name: &str, default: u64| positive_integer(&lookup, name, default);
        let defaults = Self::default();
        let tripwire_cents = match value("TRIPWIRE") {
            None => defaults.tripwire_cents,
            Some(text) => parse_dollars(&text)
                .filter(|cents| *cents > 0)
                .map(Some)
                .ok_or_else(|| format!("{ENV_PREFIX}TRIPWIRE must be a positive dollar amount"))?,
        };
        let merge_method = match value("MERGE_METHOD") {
            None => defaults.merge_method,
            Some(text) => parse_merge_methods(&text).ok_or_else(|| {
                format!("{ENV_PREFIX}MERGE_METHOD must list squash, merge, rebase")
            })?,
        };
        Ok(Self {
            agents: usize::try_from(number("AGENTS", 12)?).unwrap_or(usize::MAX),
            total: usize::try_from(number("TOTAL", 10)?).unwrap_or(usize::MAX),
            tripwire_cents,
            tripwire_steps: number("TRIPWIRE_STEPS", 3)?,
            driver_context: driver_context_setting(&lookup)?,
            context: number("CONTEXT", 150_000)?,
            await_seconds: number("AWAIT_SECONDS", 150)?,
            await_poll: number("AWAIT_POLL", 5)?,
            watch_seconds: number("WATCH_SECONDS", 60)?,
            wake_seconds: number("WAKE_SECONDS", 600)?,
            merge_method,
            land_locks: value("LAND_LOCKS"),
            skill_bugs_repo: value("SKILL_BUGS_REPO"),
            prices: prices_setting(&lookup),
        })
    }
}

/// A whole number above 0, unset or blank meaning `default`.
fn positive_integer(
    lookup: impl Fn(&str) -> Option<String>,
    name: &str,
    default: u64,
) -> Result<u64, String> {
    lookup(&format!("{ENV_PREFIX}{name}"))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .map_or(Ok(default), |text| {
            text.parse::<u64>()
                .ok()
                .filter(|number| *number > 0)
                .ok_or_else(|| format!("{ENV_PREFIX}{name} must be a positive integer"))
        })
}

/// The session agent's context limit, in tokens: `DRIVER_CONTEXT`, unset or
/// blank meaning 200000.
///
/// [`Settings`] holds it too; a reader that needs it alone takes it from
/// here, so that no other malformed setting refuses it.
///
/// # Errors
/// Refuses a value that is not a whole number above 0.
pub fn driver_context_setting(lookup: impl Fn(&str) -> Option<String>) -> Result<u64, String> {
    positive_integer(lookup, "DRIVER_CONTEXT", 200_000)
}

/// The prices file in place of the shipped one: `PRICES`, unset or blank
/// meaning none.
///
/// [`Settings`] holds it too; a reader that needs it alone takes it from
/// here, so that no other malformed setting refuses it.
#[must_use]
pub fn prices_setting(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    lookup(&format!("{ENV_PREFIX}PRICES"))
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty())
}

/// Parse a run protocol number: `1`, `2` or `3`.
#[must_use]
pub fn parse_protocol(text: &str) -> Option<u8> {
    match text.trim() {
        "1" => Some(1),
        "2" => Some(2),
        "3" => Some(3),
        _ => None,
    }
}

/// The protocol a new loop takes, always 2: `PROTOCOL` unset, blank or `2`,
/// so a script that sets `2` keeps working.
///
/// Kept apart from [`Settings`] because only `loop-start` reads it.
///
/// # Errors
/// Refuses any value other than `2`.
pub fn protocol_setting(lookup: impl Fn(&str) -> Option<String>) -> Result<u8, String> {
    lookup(&format!("{ENV_PREFIX}PROTOCOL"))
        .filter(|text| !text.trim().is_empty())
        .map_or(Ok(2), |text| match parse_protocol(&text) {
            Some(protocol) if protocol::runs(protocol) => Ok(protocol),
            _ => Err(format!("{ENV_PREFIX}PROTOCOL must be 2 or unset")),
        })
}

/// A reviewers file in place of the shipped `reviewers.tsv`: `REVIEWERS`,
/// unset or blank keeping the shipped one.
///
/// Kept apart from [`Settings`], like the probe limits, because only the
/// reviewer probe reads it.
#[must_use]
pub fn reviewers_setting(lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    lookup(&format!("{ENV_PREFIX}REVIEWERS"))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Protocol 2's two limits on a step owner's context, in tokens.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContextTiers {
    /// From here a fresh fixer makes each later round's fixes.
    pub fixer: u64,
    /// From here the owner finishes what is in hand and hands back `more`.
    pub hand_back: u64,
}

/// Read `FIXER_CONTEXT` (default 150000) and `HANDBACK_CONTEXT` (default
/// 250000).
///
/// Kept apart from [`Settings`] because only protocol 2 reads them: a
/// version-58 run's `CONTEXT` never moves them, and a malformed one fails no
/// protocol-1 verb.
///
/// # Errors
/// Refuses a value that is not a whole number of tokens above 0, and a fixer
/// limit not below the hand-back limit.
pub fn context_tiers(lookup: impl Fn(&str) -> Option<String>) -> Result<ContextTiers, String> {
    let read = |name: &str, default: u64| positive_integer(&lookup, name, default);
    let tiers = ContextTiers {
        fixer: read("FIXER_CONTEXT", 150_000)?,
        hand_back: read("HANDBACK_CONTEXT", 250_000)?,
    };
    if tiers.fixer >= tiers.hand_back {
        return Err(format!(
            "{ENV_PREFIX}FIXER_CONTEXT ({}) must be below {ENV_PREFIX}HANDBACK_CONTEXT ({})",
            tiers.fixer, tiers.hand_back
        ));
    }
    Ok(tiers)
}

/// A number of seconds above 0 as a setting gave it, fractions allowed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Seconds {
    pub duration: std::time::Duration,
    /// The value as written, for messages (`timed out after 0.2s`).
    pub text: String,
}

/// Parse `30` or `0.5` as seconds above 0.
#[must_use]
pub fn parse_seconds(text: &str) -> Option<Seconds> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(whole) || !digits(fraction) {
        return None;
    }
    let value: f64 = text.parse().ok()?;
    let duration = std::time::Duration::try_from_secs_f64(value).ok()?;
    (!duration.is_zero()).then(|| Seconds {
        duration,
        text: text.to_owned(),
    })
}

/// The reviewer probe's limits: each probe command's watchdog, and the grace
/// between its TERM and its KILL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeLimits {
    pub probe: Seconds,
    pub grace: Seconds,
}

fn read_seconds(
    lookup: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: &str,
) -> Result<Seconds, String> {
    let text = lookup(&format!("{ENV_PREFIX}{name}"))
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| default.to_owned());
    parse_seconds(&text)
        .ok_or_else(|| format!("{ENV_PREFIX}{name} must be a number of seconds above 0"))
}

/// Read `PROBE_SECONDS` (default 30) and `GRACE_SECONDS` (default 2).
///
/// # Errors
/// Refuses a value that is not a number of seconds above 0.
pub fn probe_limits(lookup: impl Fn(&str) -> Option<String>) -> Result<ProbeLimits, String> {
    Ok(ProbeLimits {
        probe: read_seconds(&lookup, "PROBE_SECONDS", "30")?,
        grace: read_seconds(&lookup, "GRACE_SECONDS", "2")?,
    })
}

/// Read a reviewer call's limits: `CLI_SECONDS` (default 900) as the call's
/// watchdog, and `GRACE_SECONDS` (default 2) between its TERM and its KILL.
///
/// # Errors
/// Refuses a value that is not a number of seconds above 0.
pub fn cli_limits(lookup: impl Fn(&str) -> Option<String>) -> Result<ProbeLimits, String> {
    Ok(ProbeLimits {
        probe: read_seconds(&lookup, "CLI_SECONDS", "900")?,
        grace: read_seconds(&lookup, "GRACE_SECONDS", "2")?,
    })
}

/// The limits of a search in an epic's final review.
///
/// One conversation can have a large
/// part of an epic there: half of those measured in the review of epic #10465 took more
/// than 900 s, the longest 1,547 s, with half of what one can have now (#10748). So
/// without `CLI_SECONDS` it has an hour. A value that is given holds for it too.
///
/// # Errors
/// As [`cli_limits`].
pub fn search_limits(lookup: impl Fn(&str) -> Option<String>) -> Result<ProbeLimits, String> {
    Ok(ProbeLimits {
        probe: read_seconds(&lookup, "CLI_SECONDS", "3600")?,
        ..cli_limits(lookup)?
    })
}

/// `GRACE_SECONDS` (default 2) alone, between a call's TERM and its KILL.
///
/// # Errors
/// Refuses a value that is not a number of seconds above 0.
pub fn grace_setting(lookup: impl Fn(&str) -> Option<String>) -> Result<Seconds, String> {
    read_seconds(&lookup, "GRACE_SECONDS", "2")
}

/// How long a protocol-2 round command waits for a step's round lock, in
/// seconds: `ROUND_LOCK_SECONDS`, unset or blank meaning 60; `0` tries once.
///
/// Kept apart from [`Settings`] because only the round commands read it.
///
/// # Errors
/// Refuses anything but a number of seconds, 0 or more.
pub fn round_lock_seconds_setting(lookup: impl Fn(&str) -> Option<String>) -> Result<f64, String> {
    lookup(&format!("{ENV_PREFIX}ROUND_LOCK_SECONDS"))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .map_or(Ok(60.0), |text| {
            text.parse::<f64>()
                .ok()
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .ok_or_else(|| {
                    format!("{ENV_PREFIX}ROUND_LOCK_SECONDS must be a number of seconds, 0 or more")
                })
        })
}

/// How many calls of `cli` may run at once over the whole run: `CODEX_PLACES`, unset or
/// blank meaning 10, or `CLAUDE_PLACES`, meaning 4. Cursor, which only stands in, has the
/// places that Codex has by default.
///
/// Kept apart from [`Settings`] because only a call of protocol 3 reads it.
///
/// # Errors
/// Refuses a value that is not a whole number above 0.
pub fn places_setting(
    cli: VendorProgram,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<usize, String> {
    let (name, default) = match cli {
        VendorProgram::Codex => ("CODEX_PLACES", 10),
        VendorProgram::Claude => ("CLAUDE_PLACES", 4),
        VendorProgram::Cursor => return Ok(10),
    };
    let places = positive_integer(lookup, name, default)?;
    Ok(usize::try_from(places).unwrap_or(usize::MAX))
}

/// The loop's process from `LOOP_PID`: `None` when unset or blank, so larch
/// finds it itself.
///
/// Kept apart from [`Settings`] because only `loop-start` and `loop-end`
/// read it.
///
/// # Errors
/// Refuses anything but a positive process id.
pub fn loop_pid_setting(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<u32>, String> {
    lookup(&format!("{ENV_PREFIX}LOOP_PID"))
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .map(|text| {
            text.parse::<u32>()
                .ok()
                .filter(|pid| *pid > 0)
                .ok_or_else(|| format!("{ENV_PREFIX}LOOP_PID must be a process id"))
        })
        .transpose()
}

/// Parse `12`, `12.5`, or `$12.50` into cents.
#[must_use]
pub fn parse_dollars(text: &str) -> Option<u64> {
    let text = text.trim().trim_start_matches('$');
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() || fraction.len() > 2 || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cents = format!("{fraction:0<2}").parse::<u64>().ok()?;
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(cents)
}

/// Render cents as dollars with two decimals.
#[must_use]
pub fn dollars(cents: u64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

/// Parse a comma list of merge methods: each known, none repeated.
#[must_use]
pub fn parse_merge_methods(text: &str) -> Option<Vec<MergeMethod>> {
    let mut methods = Vec::new();
    for word in text.split(',').map(str::trim) {
        let method = MergeMethod::parse(word)?;
        if methods.contains(&method) {
            return None;
        }
        methods.push(method);
    }
    Some(methods)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(key, value)| (format!("{ENV_PREFIX}{key}"), (*value).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn defaults_hold_without_settings() {
        assert_eq!(Settings::from_lookup(lookup(&[])), Ok(Settings::default()));
        assert_eq!(SETTINGS.len(), 28);
        let listed = SETTINGS.iter().find(|(name, _)| *name == "TRIPWIRE");
        let cents = listed.and_then(|(_, default)| parse_dollars(default));
        assert_eq!(cents, Some(TRIPWIRE_CENTS));
    }

    #[test]
    fn settings_parse_and_refuse_malformed_values() {
        let settings = Settings::from_lookup(lookup(&[
            ("AGENTS", "3"),
            ("TOTAL", "4"),
            ("TRIPWIRE", "$7.5"),
            ("MERGE_METHOD", "merge, squash"),
            ("SKILL_BUGS_REPO", "me/bugs"),
            ("LAND_LOCKS", " "),
            ("PRICES", "/x/prices.tsv"),
        ]))
        .expect("settings");
        assert_eq!((settings.agents, settings.total), (3, 4));
        assert_eq!(settings.tripwire_cents, Some(750));
        assert_eq!(
            settings.merge_method,
            [MergeMethod::Merge, MergeMethod::Squash]
        );
        assert_eq!(settings.skill_bugs_repo.as_deref(), Some("me/bugs"));
        assert_eq!(settings.land_locks, None);
        assert_eq!(settings.prices.as_deref(), Some("/x/prices.tsv"));
        for (name, value) in [
            ("AGENTS", "0"),
            ("AGENTS", "x"),
            ("TOTAL", "0"),
            ("TRIPWIRE", "1.234"),
            ("TRIPWIRE", "0"),
            ("MERGE_METHOD", "squash,squash"),
            ("MERGE_METHOD", "fast"),
        ] {
            assert!(
                Settings::from_lookup(lookup(&[(name, value)])).is_err(),
                "{name}={value}"
            );
        }
    }

    #[test]
    fn the_driver_context_reads_apart_from_the_others() {
        let read = |set: &[(&str, &str)]| driver_context_setting(lookup(set));
        assert_eq!(read(&[]), Ok(Settings::default().driver_context));
        assert_eq!(read(&[("DRIVER_CONTEXT", " ")]), Ok(200_000));
        assert_eq!(read(&[("DRIVER_CONTEXT", " 9000 ")]), Ok(9_000));
        assert_eq!(read(&[("MERGE_METHOD", "fast")]), Ok(200_000));
        for value in ["0", "lots", "-1"] {
            let refused = Err(format!(
                "{ENV_PREFIX}DRIVER_CONTEXT must be a positive integer"
            ));
            assert_eq!(read(&[("DRIVER_CONTEXT", value)]), refused, "{value}");
        }
    }

    #[test]
    fn the_prices_file_reads_apart_from_the_others() {
        let read = |set: &[(&str, &str)]| prices_setting(lookup(set));
        assert_eq!(read(&[]), None);
        assert_eq!(read(&[("PRICES", " ")]), None);
        assert_eq!(
            read(&[("PRICES", " /x/prices.tsv "), ("MERGE_METHOD", "fast")]).as_deref(),
            Some("/x/prices.tsv")
        );
    }

    #[test]
    fn protocol_setting_takes_two_and_refuses_one_as_removed() {
        for setting in [&[][..], &[("PROTOCOL", " ")], &[("PROTOCOL", "2")]] {
            assert_eq!(protocol_setting(lookup(setting)), Ok(2));
        }
        for value in ["1", "3", "two", "0", "12"] {
            assert_eq!(
                protocol_setting(lookup(&[("PROTOCOL", value)])),
                Err(format!("{ENV_PREFIX}PROTOCOL must be 2 or unset")),
                "{value}"
            );
        }
        // The other settings never read it, so a malformed value fails no other verb.
        assert_eq!(
            Settings::from_lookup(lookup(&[("PROTOCOL", "3")])),
            Ok(Settings::default())
        );
    }

    /// #10748: a search of a whole epic has more time, unless a value is given.
    #[test]
    fn a_search_of_an_epic_has_an_hour_or_what_is_given() {
        for (given, seconds) in [("", 3_600), ("1200", 1_200)] {
            let calls = search_limits(lookup(&[("CLI_SECONDS", given)])).expect("limits");
            assert_eq!(calls.probe.duration.as_secs(), seconds);
            assert_eq!(calls.grace.duration.as_secs(), 2);
        }
        assert!(search_limits(lookup(&[("CLI_SECONDS", "0")])).is_err());
    }

    #[test]
    fn reviewer_settings_read_apart_from_the_others() {
        assert_eq!(reviewers_setting(lookup(&[])), None);
        assert_eq!(reviewers_setting(lookup(&[("REVIEWERS", " ")])), None);
        assert_eq!(
            reviewers_setting(lookup(&[("REVIEWERS", "/x/reviewers.tsv")])).as_deref(),
            Some("/x/reviewers.tsv")
        );
        let calls = cli_limits(lookup(&[])).expect("defaults");
        assert_eq!(calls.probe.duration, std::time::Duration::from_mins(15));
        assert_eq!(calls.grace.duration, std::time::Duration::from_secs(2));
        let calls = cli_limits(lookup(&[("CLI_SECONDS", "0.5"), ("GRACE_SECONDS", "0.2")]))
            .expect("fractions");
        assert_eq!(calls.probe.duration, std::time::Duration::from_millis(500));
        assert_eq!(calls.grace.duration, std::time::Duration::from_millis(200));
        assert!(cli_limits(lookup(&[("CLI_SECONDS", "0")])).is_err());
        let places = |cli, pairs| places_setting(cli, lookup(pairs));
        let given = &[("CODEX_PLACES", "3"), ("CLAUDE_PLACES", "0")];
        assert_eq!(places(VendorProgram::Codex, &[]), Ok(10));
        assert_eq!(places(VendorProgram::Codex, given), Ok(3));
        assert_eq!(places(VendorProgram::Claude, &[]), Ok(4));
        let more = &[("CLAUDE_PLACES", "7")];
        assert_eq!(places(VendorProgram::Claude, more), Ok(7));
        assert!(places(VendorProgram::Claude, given).is_err());
        assert_eq!(places(VendorProgram::Cursor, given), Ok(10));
        let limits = probe_limits(lookup(&[])).expect("defaults");
        assert_eq!(limits.probe.duration, std::time::Duration::from_secs(30));
        assert_eq!(limits.grace.duration, std::time::Duration::from_secs(2));
        let limits = probe_limits(lookup(&[
            ("PROBE_SECONDS", "0.2"),
            ("GRACE_SECONDS", "0.5"),
        ]))
        .expect("fractions");
        assert_eq!(limits.probe.duration, std::time::Duration::from_millis(200));
        assert_eq!(limits.probe.text, "0.2");
        assert_eq!(limits.grace.duration, std::time::Duration::from_millis(500));
        for (name, value) in [
            ("PROBE_SECONDS", "0"),
            ("PROBE_SECONDS", "0.0"),
            ("PROBE_SECONDS", "abc"),
            ("PROBE_SECONDS", "-1"),
            ("PROBE_SECONDS", ".5"),
            ("PROBE_SECONDS", "1."),
            ("GRACE_SECONDS", "inf"),
            ("GRACE_SECONDS", "1e3"),
        ] {
            assert_eq!(
                probe_limits(lookup(&[(name, value)])),
                Err(format!(
                    "{ENV_PREFIX}{name} must be a number of seconds above 0"
                )),
                "{name}={value}"
            );
        }
        // No other verb reads them, so a malformed value fails no other verb.
        assert_eq!(
            Settings::from_lookup(lookup(&[("PROBE_SECONDS", "abc")])),
            Ok(Settings::default())
        );
    }

    #[test]
    fn context_tiers_default_and_refuse_a_fixer_limit_not_below_the_hand_back_limit() {
        assert_eq!(
            context_tiers(lookup(&[])),
            Ok(ContextTiers {
                fixer: 150_000,
                hand_back: 250_000
            })
        );
        assert_eq!(
            context_tiers(lookup(&[
                ("FIXER_CONTEXT", "100000"),
                ("HANDBACK_CONTEXT", " ")
            ])),
            Ok(ContextTiers {
                fixer: 100_000,
                hand_back: 250_000
            })
        );
        assert_eq!(
            context_tiers(lookup(&[("FIXER_CONTEXT", "250000")])),
            Err(format!(
                "{ENV_PREFIX}FIXER_CONTEXT (250000) must be below {ENV_PREFIX}HANDBACK_CONTEXT (250000)"
            ))
        );
        for (name, value) in [
            ("FIXER_CONTEXT", "x"),
            ("FIXER_CONTEXT", "0"),
            ("HANDBACK_CONTEXT", "-1"),
            ("HANDBACK_CONTEXT", "2.5e5"),
        ] {
            assert_eq!(
                context_tiers(lookup(&[(name, value)])),
                Err(format!("{ENV_PREFIX}{name} must be a positive integer")),
                "{name}={value}"
            );
        }
        // `CONTEXT` is protocol 1's alone, and no other verb reads the tiers.
        assert_eq!(
            context_tiers(lookup(&[("CONTEXT", "90000")])).map(|tiers| tiers.hand_back),
            Ok(250_000)
        );
        assert_eq!(
            Settings::from_lookup(lookup(&[("FIXER_CONTEXT", "x")])),
            Ok(Settings::default())
        );
    }

    #[test]
    fn loop_pid_setting_takes_a_process_id() {
        assert_eq!(loop_pid_setting(lookup(&[])), Ok(None));
        assert_eq!(loop_pid_setting(lookup(&[("LOOP_PID", " ")])), Ok(None));
        assert_eq!(
            loop_pid_setting(lookup(&[("LOOP_PID", "42")])),
            Ok(Some(42))
        );
        for value in ["x", "0", "-1", "4.2"] {
            assert_eq!(
                loop_pid_setting(lookup(&[("LOOP_PID", value)])),
                Err(format!("{ENV_PREFIX}LOOP_PID must be a process id")),
                "{value}"
            );
        }
        assert_eq!(
            Settings::from_lookup(lookup(&[("LOOP_PID", "x")])),
            Ok(Settings::default())
        );
    }

    #[test]
    fn round_lock_seconds_take_a_number_of_seconds() {
        assert_eq!(round_lock_seconds_setting(lookup(&[])), Ok(60.0));
        assert_eq!(
            round_lock_seconds_setting(lookup(&[("ROUND_LOCK_SECONDS", "0.2")])),
            Ok(0.2)
        );
        assert_eq!(
            round_lock_seconds_setting(lookup(&[("ROUND_LOCK_SECONDS", "0")])),
            Ok(0.0)
        );
        assert_eq!(
            round_lock_seconds_setting(lookup(&[("ROUND_LOCK_SECONDS", "100000")])),
            Ok(100_000.0)
        );
        for value in ["x", "-1", "inf", "NaN"] {
            assert!(
                round_lock_seconds_setting(lookup(&[("ROUND_LOCK_SECONDS", value)])).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn dollars_round_trip() {
        assert_eq!(parse_dollars("20"), Some(2_000));
        assert_eq!(parse_dollars("0.05"), Some(5));
        assert_eq!(parse_dollars("x"), None);
        assert_eq!(parse_dollars("1.x"), None);
        assert_eq!(parse_dollars(".5"), None);
        assert_eq!(dollars(2_005), "20.05");
        assert_eq!(MergeMethod::Rebase.as_str(), "rebase");
    }
}
