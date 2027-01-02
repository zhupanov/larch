//! The review panel's transport rules for one reviewer call (#9177).
//!
//! The request checks, the output parsers, the usage arithmetic and the
//! outcome classes. Pure: the adapter runs the CLI and hands its output here.

use super::{
    CodexEnvAuth, CursorCredential, VendorSessionHandle, VendorSessionVendor,
    auth::NO_OPEN_BROWSER_ON, claude_cache_lifetime, codex_env_auth_from_key,
    parse_codex_session_id,
};
use crate::{
    ChildEnvironment,
    accounts::AccountRoute,
    implement_epic::{cost::prices::Billing, panel_pins::Cli},
    redaction::REDACTED_TOKEN,
};
use regex::{NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{ffi::OsString, fmt::Write as _, sync::LazyLock};

/// Most characters of a failed call's first error line kept in its reason.
pub const FAILED_DETAIL_CHARS: usize = 200;

/// The failed detail of a call that ended well but gave no answer text.
pub const NO_ANSWER_TEXT: &str = "no answer text";

/// Why a request is refused before anything runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RequestError {
    /// The model is a dearer `-fast` mode.
    FastModel(String),
    /// The session handle belongs to another CLI.
    WrongSession,
    /// Codex is to log in by `OPENAI_API_KEY`, and the caller gives none.
    MissingKey,
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FastModel(model) => {
                write!(
                    formatter,
                    "`{model}` is a dearer -fast mode; pin the model itself"
                )
            }
            Self::WrongSession => formatter.write_str("the session belongs to another CLI"),
            Self::MissingKey => {
                formatter.write_str("codex is to log in by OPENAI_API_KEY, which is not set")
            }
        }
    }
}

impl std::error::Error for RequestError {}

/// The session vendor a CLI's handles carry.
#[must_use]
pub const fn session_vendor(cli: Cli) -> VendorSessionVendor {
    match cli {
        Cli::Codex => VendorSessionVendor::Codex,
        Cli::Cursor => VendorSessionVendor::Cursor,
        Cli::Sonnet | Cli::Opus | Cli::Fable => VendorSessionVendor::Claude,
    }
}

/// Check a request before anything runs: no `-fast` model, and a session of
/// the CLI's own vendor.
///
/// # Errors
/// Refuses a `-fast` model or a session of another vendor.
pub fn check_request(
    cli: Cli,
    model: &str,
    session: Option<&VendorSessionHandle>,
) -> Result<(), RequestError> {
    if model.ends_with("-fast") {
        return Err(RequestError::FastModel(model.to_owned()));
    }
    if let Some(handle) = session
        && handle.vendor() != session_vendor(cli)
    {
        return Err(RequestError::WrongSession);
    }
    Ok(())
}

/// The billing mode of one call.
#[must_use]
pub fn billing(cli: Cli, route: AccountRoute) -> Billing {
    cli.billing(route)
}

/// How one reviewer's process logs in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PanelAuth {
    /// The CLI's own login under the home directory; no key goes along.
    Login,
    OpenAiKey,
    CursorKey,
}

impl PanelAuth {
    /// The one key variable the process gets, if any.
    const fn key(self) -> Option<ChildEnvironment> {
        match self {
            Self::Login => None,
            Self::OpenAiKey => Some(ChildEnvironment::OpenAiApiKey),
            Self::CursorKey => Some(ChildEnvironment::CursorApiKey),
        }
    }

    /// The method as a `not logged in` reason names it, never a value.
    #[must_use]
    pub fn method(self) -> &'static str {
        self.key().map_or("its own login", ChildEnvironment::name)
    }
}

/// The variables every reviewer's process may have; its key comes on top.
const PANEL_VARIABLES: [ChildEnvironment; 7] = [
    ChildEnvironment::Path,
    ChildEnvironment::Home,
    ChildEnvironment::User,
    ChildEnvironment::LogName,
    ChildEnvironment::Lang,
    ChildEnvironment::LcAll,
    ChildEnvironment::TempDir,
];

/// Of what the caller has `given`, the variables every reviewer's process may
/// have, its probes included; no key.
#[must_use]
pub fn panel_variables(
    given: &[(ChildEnvironment, OsString)],
) -> Vec<(ChildEnvironment, OsString)> {
    given
        .iter()
        .filter(|(key, _)| PANEL_VARIABLES.contains(key))
        .cloned()
        .collect()
}

/// The whole environment of one reviewer's process (#9785). It has no
/// `Debug`, since it holds the key.
pub struct PanelEnvironment {
    auth: PanelAuth,
    entries: Vec<(ChildEnvironment, OsString)>,
    /// Matches the process's key.
    key_text: Option<Regex>,
}

/// Matches `secret` as it is, and with any of its characters escaped as JSON
/// may escape them, in a JSON text within another too.
fn key_text(secret: &str) -> Regex {
    let mut pattern = String::new();
    for character in secret.chars() {
        let literal = regex::escape(character.encode_utf8(&mut [0; 4]));
        let _ = write!(pattern, r"(?:{literal}|");
        for unit in character.encode_utf16(&mut [0; 2]) {
            let _ = write!(pattern, r"\\+u(?i:{unit:04x})");
        }
        let short = match character {
            '"' | '\\' | '/' => Some(literal.as_str()),
            '\u{8}' => Some("b"),
            '\u{c}' => Some("f"),
            '\n' => Some("n"),
            '\r' => Some("r"),
            '\t' => Some("t"),
            _ => None,
        };
        if let Some(short) = short {
            let _ = write!(pattern, r"|\\+{short}");
        }
        pattern.push(')');
    }
    RegexBuilder::new(&pattern)
        .size_limit(usize::MAX)
        .build()
        .expect("a pattern of escaped characters")
}

impl PanelEnvironment {
    /// Of what the caller has `given`, what `cli` may have: [`PANEL_VARIABLES`]
    /// and the key it logs in by. Codex also gets a given `CODEX_HOME`, where
    /// its login and its sessions are, and Claude a [`claude_cache_lifetime`].
    /// Codex takes `OPENAI_API_KEY` only with
    /// `codex_env_key`, and Cursor a usable `CURSOR_API_KEY`; each other
    /// call uses the CLI's own login.
    ///
    /// # Errors
    /// Refuses `codex_env_key` with no usable key given.
    pub fn new(
        cli: Cli,
        codex_env_key: bool,
        given: &[(ChildEnvironment, OsString)],
    ) -> Result<Self, RequestError> {
        let value = |wanted: ChildEnvironment| {
            given
                .iter()
                .rfind(|(key, _)| *key == wanted)
                .and_then(|(_, value)| value.to_str())
        };
        let (auth, secret) = match cli {
            Cli::Codex if codex_env_key => {
                let key = value(ChildEnvironment::OpenAiApiKey)
                    .filter(|key| codex_env_auth_from_key(Some(key)) == CodexEnvAuth::Include)
                    .ok_or(RequestError::MissingKey)?;
                (PanelAuth::OpenAiKey, Some(key.to_owned()))
            }
            Cli::Cursor => value(ChildEnvironment::CursorApiKey)
                .and_then(CursorCredential::parse)
                .map_or((PanelAuth::Login, None), |key| {
                    (PanelAuth::CursorKey, Some(key.expose().to_owned()))
                }),
            Cli::Codex | Cli::Sonnet | Cli::Opus | Cli::Fable => (PanelAuth::Login, None),
        };
        let mut entries = panel_variables(given);
        // An unconfigured session's own Codex home. A managed launch gets the
        // selected one from the process runner.
        if cli == Cli::Codex {
            entries.extend(
                given
                    .iter()
                    .filter(|(key, _)| *key == ChildEnvironment::CodexHome)
                    .cloned(),
            );
        }
        if matches!(cli, Cli::Sonnet | Cli::Opus | Cli::Fable) {
            let chosen = value(ChildEnvironment::ClaudeCodePromptCacheTtl);
            entries.push(claude_cache_lifetime(chosen.map(OsString::from)));
        }
        entries.push((
            ChildEnvironment::NoOpenBrowser,
            OsString::from(NO_OPEN_BROWSER_ON),
        ));
        if let (Some(key), Some(secret)) = (auth.key(), &secret) {
            entries.push((key, OsString::from(secret)));
        }
        Ok(Self {
            auth,
            entries,
            key_text: secret.as_deref().map(str::trim).map(key_text),
        })
    }

    #[must_use]
    pub const fn auth(&self) -> PanelAuth {
        self.auth
    }

    #[must_use]
    pub fn entries(&self) -> &[(ChildEnvironment, OsString)] {
        &self.entries
    }

    /// Whether `text` holds the process's key, JSON-escaped or not.
    #[must_use]
    pub fn holds_key(&self, text: &str) -> bool {
        self.key_text.as_ref().is_some_and(|key| key.is_match(text))
    }

    /// `text` with the process's key replaced, wherever the CLI repeated it,
    /// JSON-escaped or not. A protocol stream is parsed before it is masked:
    /// decoding a string can give the key back, and a key may equal a
    /// protocol field's text.
    #[must_use]
    pub fn masked(&self, text: &str) -> String {
        self.key_text.as_ref().map_or_else(
            || text.to_owned(),
            |key| key.replace_all(text, NoExpand(REDACTED_TOKEN)).into_owned(),
        )
    }
}

/// Tokens one call used. Reasoning is a part of output, never added to it;
/// `cache_write_1h` is a part of `cache_write`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PanelUsage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
    pub output: u64,
    pub reasoning: u64,
}

impl PanelUsage {
    /// Whether the call used no tokens at all.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.input == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.cache_write_1h == 0
            && self.output == 0
            && self.reasoning == 0
    }

    pub(crate) const fn add(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_write_1h = self.cache_write_1h.saturating_add(other.cache_write_1h);
        self.output = self.output.saturating_add(other.output);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
    }

    /// The call's own tokens: this running total less `baseline`, field by
    /// field, none in a field that fell below it.
    #[must_use]
    pub const fn less_baseline(&self, baseline: &Self) -> Self {
        Self {
            input: self.input.saturating_sub(baseline.input),
            cache_read: self.cache_read.saturating_sub(baseline.cache_read),
            cache_write: self.cache_write.saturating_sub(baseline.cache_write),
            cache_write_1h: self.cache_write_1h.saturating_sub(baseline.cache_write_1h),
            output: self.output.saturating_sub(baseline.output),
            reasoning: self.reasoning.saturating_sub(baseline.reasoning),
        }
    }

    /// The higher of both, field by field.
    #[must_use]
    pub fn highest(&self, other: &Self) -> Self {
        Self {
            input: self.input.max(other.input),
            cache_read: self.cache_read.max(other.cache_read),
            cache_write: self.cache_write.max(other.cache_write),
            cache_write_1h: self.cache_write_1h.max(other.cache_write_1h),
            output: self.output.max(other.output),
            reasoning: self.reasoning.max(other.reasoning),
        }
    }

    /// Whether a field of this running total is below `baseline`'s, as no
    /// later total of one conversation can be (#9794).
    #[must_use]
    pub const fn fell_below(&self, baseline: &Self) -> bool {
        self.input < baseline.input
            || self.cache_read < baseline.cache_read
            || self.cache_write < baseline.cache_write
            || self.cache_write_1h < baseline.cache_write_1h
            || self.output < baseline.output
            || self.reasoning < baseline.reasoning
    }
}

fn field(object: &Value, key: &str) -> u64 {
    object.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Whether `usage` holds a whole number at each counter of `needed`, and at
/// each of `others` it holds.
fn counts(usage: &Value, needed: [&str; 2], others: &[&str]) -> bool {
    needed
        .iter()
        .all(|key| usage.get(key).is_some_and(Value::is_u64))
        && others
            .iter()
            .all(|key| usage.get(key).is_none_or(Value::is_u64))
}

/// Sum Codex's `turn.completed` usage over a `--json` event stream.
///
/// Codex's `input_tokens` holds the cache reads and the cache writes, and
/// `OpenAI` bills each token at one of the three rates, so input is
/// `input_tokens` less both. Lines that are not JSON objects are skipped.
#[must_use]
pub fn codex_usage(stream: &str) -> PanelUsage {
    let mut total = PanelUsage::default();
    for line in stream.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("turn.completed") {
            continue;
        }
        let Some(usage) = event.get("usage") else {
            continue;
        };
        let cached = field(usage, "cached_input_tokens");
        let written = field(usage, "cache_write_input_tokens");
        total.add(PanelUsage {
            input: field(usage, "input_tokens")
                .saturating_sub(cached)
                .saturating_sub(written),
            cache_read: cached,
            cache_write: written,
            cache_write_1h: 0,
            output: field(usage, "output_tokens"),
            reasoning: field(usage, "reasoning_output_tokens"),
        });
    }
    total
}

/// What a call's output says of the tokens it spent (#9794).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Spending {
    /// It reported its usage.
    Reported,
    /// The model answered or worked, and that usage was not reported whole.
    Unreported,
    /// A Codex turn started, with no work and no usage of it seen.
    Started,
    /// None of these.
    NoneSeen,
}

/// What a Codex `--json` event stream, whole, says of the call's spending:
/// each item of a turn is paid work until the turn's usage is reported.
#[must_use]
pub fn codex_spending(stream: &str) -> Spending {
    let mut spending = Spending::NoneSeen;
    for line in stream.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("turn.completed") => {
                let whole = event.get("usage").is_some_and(|usage| {
                    counts(
                        usage,
                        ["input_tokens", "output_tokens"],
                        &[
                            "cached_input_tokens",
                            "cache_write_input_tokens",
                            "reasoning_output_tokens",
                        ],
                    )
                });
                if !whole {
                    return Spending::Unreported;
                }
                spending = Spending::Reported;
            }
            Some("turn.started") => {
                spending = if spending == Spending::NoneSeen {
                    Spending::Started
                } else {
                    Spending::Unreported
                };
            }
            // An item of type `error` is a warning about the configuration.
            Some(kind)
                if kind.starts_with("item.")
                    && event.pointer("/item/type").and_then(Value::as_str) != Some("error") =>
            {
                spending = Spending::Unreported;
            }
            _ => {}
        }
    }
    spending
}

/// The error messages in a Codex `--json` event stream, one per line.
///
/// Each `error` event's `message` and each `turn.failed` event's
/// `error.message`: in `--json` mode Codex writes its turn errors there, not
/// to standard error. `item.completed` items of type `error` are config
/// warnings and are left out.
#[must_use]
pub fn codex_error_text(stream: &str) -> String {
    let mut text = String::new();
    for line in stream.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let message = match event.get("type").and_then(Value::as_str) {
            Some("error") => event.get("message"),
            Some("turn.failed") => event.get("error").and_then(|error| error.get("message")),
            _ => None,
        };
        if let Some(message) = message.and_then(Value::as_str) {
            text.push_str(message);
            text.push('\n');
        }
    }
    text
}

/// The Codex thread id a call reports: exactly one `thread.started` event.
#[must_use]
pub fn codex_thread_id(stream: &str) -> Option<String> {
    // Keep only the JSON event lines; the parser refuses anything else.
    let mut events = String::new();
    for line in stream
        .lines()
        .filter(|line| line.trim_start().starts_with('{'))
    {
        events.push_str(line);
        events.push('\n');
    }
    parse_codex_session_id(&events)
        .ok()
        .map(|handle| handle.session_id().to_owned())
}

/// A Cursor or Claude JSON result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JsonResult {
    /// The answer text (`result`), empty when absent.
    pub answer: String,
    /// The reported `session_id`, if any.
    pub session_id: Option<String>,
    pub usage: PanelUsage,
    /// Whether the result reported its usage, every counter a whole number.
    pub usage_seen: bool,
    /// `is_error: true` or a `subtype` other than `success`.
    pub is_error: bool,
}

/// Parse a Cursor or Claude `--output-format json` result. `None` when the
/// output is not one JSON object.
#[must_use]
pub fn parse_json_result(cli: Cli, stdout: &str) -> Option<JsonResult> {
    let value: Value = serde_json::from_str(stdout.trim()).ok()?;
    if !value.is_object() {
        return None;
    }
    let is_error = value.get("is_error").and_then(Value::as_bool) == Some(true)
        || value
            .get("subtype")
            .and_then(Value::as_str)
            .is_some_and(|subtype| subtype != "success");
    let empty = Value::Null;
    let usage_value = value.get("usage").unwrap_or(&empty);
    let usage_seen = if cli == Cli::Cursor {
        counts(
            usage_value,
            ["inputTokens", "outputTokens"],
            &["cacheReadTokens", "cacheWriteTokens", "reasoningTokens"],
        )
    } else {
        counts(
            usage_value,
            ["input_tokens", "output_tokens"],
            &["cache_read_input_tokens", "cache_creation_input_tokens"],
        ) && usage_value.get("cache_creation").is_none_or(|creation| {
            creation.is_object()
                && ["ephemeral_1h_input_tokens", "ephemeral_5m_input_tokens"]
                    .iter()
                    .all(|name| creation.get(name).is_none_or(Value::is_u64))
        })
    };
    let usage = if cli == Cli::Cursor {
        PanelUsage {
            input: field(usage_value, "inputTokens"),
            cache_read: field(usage_value, "cacheReadTokens"),
            cache_write: field(usage_value, "cacheWriteTokens"),
            cache_write_1h: 0,
            output: field(usage_value, "outputTokens"),
            reasoning: field(usage_value, "reasoningTokens"),
        }
    } else {
        let cache_write = field(usage_value, "cache_creation_input_tokens");
        let one_hour = usage_value
            .get("cache_creation")
            .map_or(0, |creation| field(creation, "ephemeral_1h_input_tokens"));
        PanelUsage {
            input: field(usage_value, "input_tokens"),
            cache_read: field(usage_value, "cache_read_input_tokens"),
            cache_write,
            cache_write_1h: one_hour.min(cache_write),
            output: field(usage_value, "output_tokens"),
            reasoning: 0,
        }
    };
    Some(JsonResult {
        answer: value
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        session_id: value
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        usage,
        usage_seen,
        is_error,
    })
}

/// The class of one call's outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Answered,
    TimedOut {
        seconds: String,
    },
    NotLoggedIn,
    RateLimited,
    Capacity,
    SessionLost,
    Failed {
        status: Option<i32>,
        detail: String,
    },
    /// The runner could not run or watch the CLI, such as a spawn error;
    /// its wire class is `failed`.
    RunnerError {
        detail: String,
    },
    NoSession,
    OtherSession,
    Stopped,
}

impl Outcome {
    /// The class's wire name.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::TimedOut { .. } => "timed-out",
            Self::NotLoggedIn => "not-logged-in",
            Self::RateLimited => "rate-limited",
            Self::Capacity => "capacity",
            Self::SessionLost => "session-lost",
            Self::Failed { .. } | Self::RunnerError { .. } => "failed",
            Self::NoSession => "no-session",
            Self::OtherSession => "other-session",
            Self::Stopped => "stopped",
        }
    }

    /// The reason a caller prints beside the class.
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::TimedOut { seconds } => format!("timed out after {seconds}s"),
            Self::Failed { status, detail } => match (status, detail.is_empty()) {
                (None, true) => "killed by a signal".to_owned(),
                (None, false) => format!("killed by a signal: {detail}"),
                (Some(code), true) => format!("exit {code}"),
                (Some(code), false) => format!("exit {code}: {detail}"),
            },
            Self::RunnerError { detail } => format!("not run: {detail}"),
            other => other.as_str().to_owned(),
        }
    }

    /// Whether the caller may make attempt 2.
    #[must_use]
    pub const fn earns_retry(&self) -> bool {
        !matches!(self, Self::Answered | Self::Stopped)
    }

    /// Whether attempt 2 starts a new session instead of resuming.
    #[must_use]
    pub const fn starts_new_session(&self) -> bool {
        matches!(self, Self::SessionLost)
    }
}

static NOT_LOGGED_IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)not logged in|log ?in required|please (log|sign) ?in|unauthori[sz]ed|authentication|HTTP 401",
    )
    .expect("not-logged-in pattern")
});
static RATE_LIMITED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)rate.?limit|too many requests|HTTP 429|quota|usage limit")
        .expect("rate-limited pattern")
});
static CAPACITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)no session slots|overloaded|(at|over) capacity|HTTP (503|529)|service unavailable",
    )
    .expect("capacity pattern")
});
/// Whether the CLI says the session `id` itself is not there: only that id,
/// quoted or not, may stand between the word and the verdict, on one line,
/// since `thread resume failed: host not found` says nothing of the session.
/// The id is read by exact case, since two ids may differ in case alone.
fn session_lost(text: &str, id: &str) -> bool {
    let id = regex::escape(id);
    Regex::new(&format!(
        r#"(?ix)
        \bno\x20(such|matching)\x20(session|conversation|thread|chat|rollout)\b
        | \bno\x20(session|conversation|thread|chat|rollout)s?\x20(was\x20|were\x20)?found\b
        | \b(session|conversation|thread|chat|rollout)
          (\x20(with\x20)?id)? :? \x20?
          (["'`]?(?-ix:{id})["'`]?\x20)?
          (not\x20found|does\x20not\x20exist|doesn.t\x20exist|no\x20longer\x20exists)\b"#
    ))
    .expect("session-lost pattern")
    .is_match(text)
}

/// What the adapter saw of one finished call.
#[derive(Clone, Debug, Default)]
pub struct CallEnd<'a> {
    /// The exit status; `None` when a signal ended it.
    pub status: Option<i32>,
    /// The call ran past its time limit.
    pub timed_out: bool,
    /// The time limit as given, for the reason.
    pub seconds: &'a str,
    /// The session the call resumed, if any.
    pub resumed: Option<&'a str>,
    /// The CLI reported an error result (Cursor or Claude).
    pub error_result: bool,
    /// The answer text, empty when none.
    pub answer: &'a str,
    /// The CLI's standard error, and any error text its output held.
    pub error_text: &'a str,
    /// The runner's own error, neither a timeout nor a stop: the CLI could
    /// not be started or watched.
    pub runner_error: Option<&'a str>,
}

/// Classify a call that ran to its end or its time limit.
///
/// The order: timeout, then the named errors, then a runner error, then a
/// lost session, then failed. A successful call still owes its session
/// checks ([`check_session`]).
///
/// A call that ended well with no answer text and no error text fails with
/// [`NO_ANSWER_TEXT`]: it never counts as answered.
#[must_use]
pub fn classify(end: &CallEnd<'_>) -> Outcome {
    if end.timed_out {
        return Outcome::TimedOut {
            seconds: end.seconds.to_owned(),
        };
    }
    let failed = end.status != Some(0) || end.error_result || end.runner_error.is_some();
    if !failed && !end.answer.is_empty() {
        return Outcome::Answered;
    }
    let text = if end.error_text.trim().is_empty() {
        end.answer
    } else {
        end.error_text
    };
    if NOT_LOGGED_IN.is_match(text) {
        return Outcome::NotLoggedIn;
    }
    if RATE_LIMITED.is_match(text) {
        return Outcome::RateLimited;
    }
    if CAPACITY.is_match(text) {
        return Outcome::Capacity;
    }
    // The CLI never answered for itself, so it says nothing of the session.
    if let Some(message) = end.runner_error {
        return Outcome::RunnerError {
            detail: first_line(message),
        };
    }
    // Only the CLI's own error saying so: neither a silent failure nor an
    // answer that mentions a missing session loses it (#9783).
    if end
        .resumed
        .is_some_and(|id| session_lost(end.error_text, id))
    {
        return Outcome::SessionLost;
    }
    let detail = first_line(text);
    Outcome::Failed {
        status: end.status,
        detail: if detail.is_empty() && !failed {
            NO_ANSWER_TEXT.to_owned()
        } else {
            detail
        },
    }
}

/// The first non-empty line of `text`, trimmed, at most
/// [`FAILED_DETAIL_CHARS`] characters.
fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .chars()
        .take(FAILED_DETAIL_CHARS)
        .collect()
}

/// Check the session an answered call reported: a first call must report
/// one; a resumed call must report the one it resumed.
#[must_use]
pub fn check_session(resumed_id: Option<&str>, reported: Option<&str>) -> Option<Outcome> {
    match (resumed_id, reported) {
        (None, None) => Some(Outcome::NoSession),
        (Some(expected), Some(got)) if expected != got => Some(Outcome::OtherSession),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
