//! Protocol 2's review panel: the pins in `reviewers.tsv`, one row per panel
//! role and CLI, and the pure half of the reviewer probe (#9176).
//!
//! Every reader of the pins (the `reviewers` probe, the transport, a step's
//! caller) parses them here, so all refuse the same faults. The live probe
//! runs in the adapters layer and returns [`ReviewerProbe`] values; this
//! module decides what a command's output means and how a result prints.

use super::{cost::prices::Billing, table::data_file_rows};
use crate::{
    PROBE_AUTH_RETRY_RC, VendorProgram, account_vendor, accounts::AccountRoute,
    external_auth_verdict, probe_attempt_rc, redact_secrets_only, strip_terminal_codes,
};
use regex::Regex;
use std::sync::LazyLock;

/// The pins file the skill ships.
pub const SHIPPED: &str = include_str!("../../../../skills/implement-epic/reviewers.tsv");

/// The header every pins file starts with, after its comments.
pub const HEADER: &str = "role\tcli\tmodel\teffort";

/// The most characters of a CLI's output a reason quotes.
pub const QUOTE_LIMIT: usize = 160;

/// Why a CLI the table has no row for is unavailable.
pub const NO_PIN: &str = "reviewers.tsv pins no model for it";

/// A panel role.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Role {
    Review,
    Discuss,
    Check,
}

impl Role {
    pub const ALL: [Self; 3] = [Self::Review, Self::Discuss, Self::Check];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Discuss => "discuss",
            Self::Check => "check",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.as_str() == text)
    }
}

/// A reviewer CLI, in the order the probe takes them.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Cli {
    Codex,
    Cursor,
    Opus,
    Fable,
}

impl Cli {
    /// Every CLI, in probe order.
    pub const ALL: [Self; 4] = [Self::Codex, Self::Cursor, Self::Opus, Self::Fable];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Opus => "opus",
            Self::Fable => "fable",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cli| cli.as_str() == text)
    }

    /// The executable on `PATH`.
    #[must_use]
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Opus | Self::Fable => "claude",
        }
    }

    /// The command that says whether the CLI is logged in.
    #[must_use]
    pub const fn status_command(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["login", "status"],
            Self::Cursor => &["agent", "status"],
            Self::Opus | Self::Fable => &["auth", "status"],
        }
    }

    /// The command that lists the CLI's models; Claude lists none.
    #[must_use]
    pub const fn list_command(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Codex => Some(&["debug", "models"]),
            Self::Cursor => Some(&crate::CURSOR_MODEL_LIST_ARGV),
            Self::Opus | Self::Fable => None,
        }
    }

    /// The vendor name larch's auth classifier knows the CLI by.
    #[must_use]
    pub const fn auth_tool(self) -> &'static str {
        self.binary()
    }

    /// The vendor whose account the CLI's calls use.
    #[must_use]
    pub const fn program(self) -> VendorProgram {
        match self {
            Self::Codex => VendorProgram::Codex,
            Self::Cursor => VendorProgram::Cursor,
            Self::Opus | Self::Fable => VendorProgram::Claude,
        }
    }

    /// How a call to the CLI that signs in by `route` is billed, by its
    /// vendor's account rules.
    #[must_use]
    pub fn billing(self, route: AccountRoute) -> Billing {
        if account_vendor(self.program()).metered(route) {
            Billing::Metered
        } else {
            Billing::Subscription
        }
    }
}

/// A command as a reason names it: `codex login status`.
#[must_use]
pub fn command_text(cli: Cli, arguments: &[&str]) -> String {
    std::iter::once(cli.binary())
        .chain(arguments.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One row of the pins file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pin {
    pub role: Role,
    pub cli: Cli,
    pub model: String,
    /// The reasoning effort passed to the CLI; `None` for `-`.
    pub effort: Option<String>,
}

/// A parsed pins file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelPins {
    pins: Vec<Pin>,
}

impl PanelPins {
    /// The shipped pins.
    ///
    /// # Errors
    /// Names the shipped file's faults (a test proves it has none).
    pub fn shipped() -> Result<Self, String> {
        Self::parse(SHIPPED)
    }

    /// Parse a pins file. Every fault is named with its line number, and a
    /// file with any fault pins nothing.
    ///
    /// # Errors
    /// The faults, `; `-separated.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut pins: Vec<Pin> = Vec::new();
        let (lines, mut faults) = data_file_rows(text, HEADER, |_| {});
        for (number, line) in lines {
            let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
            if cells.len() != 4 || cells.iter().any(|cell| cell.is_empty()) {
                faults.push(format!(
                    "line {number}: a row needs 4 non-empty fields, not `{}`",
                    line.replace('\t', " ")
                ));
                continue;
            }
            let role = Role::parse(cells[0]);
            if role.is_none() {
                faults.push(format!(
                    "line {number}: `{}` is no role (review, discuss, check)",
                    cells[0]
                ));
            }
            let cli = Cli::parse(cells[1]);
            if cli.is_none() {
                faults.push(format!(
                    "line {number}: `{}` is no CLI (codex, cursor, opus, fable)",
                    cells[1]
                ));
            }
            let model = cells[2];
            if model.ends_with("-fast") {
                faults.push(format!(
                    "line {number}: `{model}` is a dearer -fast mode; pin the model itself"
                ));
            }
            let (Some(role), Some(cli)) = (role, cli) else {
                continue;
            };
            if pins.iter().any(|pin| pin.role == role && pin.cli == cli) {
                faults.push(format!(
                    "line {number}: {} {} is pinned twice",
                    role.as_str(),
                    cli.as_str()
                ));
                continue;
            }
            pins.push(Pin {
                role,
                cli,
                model: model.to_owned(),
                effort: (cells[3] != "-").then(|| cells[3].to_owned()),
            });
        }
        if faults.is_empty() {
            Ok(Self { pins })
        } else {
            Err(faults.join("; "))
        }
    }

    /// Every pin, in table order.
    #[must_use]
    pub fn pins(&self) -> &[Pin] {
        &self.pins
    }

    /// The row of `role` and `cli` alone, so that a probe asks that one CLI
    /// for that one model.
    #[must_use]
    pub fn only(&self, role: Role, cli: Cli) -> Self {
        Self {
            pins: self.pin(role, cli).cloned().into_iter().collect(),
        }
    }

    /// The pin of one role and CLI.
    #[must_use]
    pub fn pin(&self, role: Role, cli: Cli) -> Option<&Pin> {
        self.pins
            .iter()
            .find(|pin| pin.role == role && pin.cli == cli)
    }

    /// The distinct models the table pins for `cli`, in table order.
    #[must_use]
    pub fn models(&self, cli: Cli) -> Vec<String> {
        let mut models: Vec<String> = Vec::new();
        for pin in self.pins.iter().filter(|pin| pin.cli == cli) {
            if !models.contains(&pin.model) {
                models.push(pin.model.clone());
            }
        }
        models
    }
}

/// Split `gpt-<version>-<family>` into its dotted version (trailing zeros
/// dropped, so `6.3.0` is `6.3`) and its family.
fn gpt_version(model: &str) -> Option<(Vec<u64>, &str)> {
    let (version, family) = model.strip_prefix("gpt-")?.split_once('-')?;
    if family.is_empty() {
        return None;
    }
    let mut numbers = version
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                None
            } else {
                part.parse::<u64>().ok()
            }
        })
        .collect::<Option<Vec<u64>>>()?;
    while numbers.len() > 1 && numbers.last() == Some(&0) {
        numbers.pop();
    }
    Some((numbers, family))
}

/// The listed models newer than the pins: of the form `gpt-<version>-<family>`,
/// of a pinned model's family, and numerically later than the latest pinned
/// version of that family. Oldest first, each once.
#[must_use]
pub fn newer_models(pinned: &[String], listed: &[String]) -> Vec<String> {
    let mut latest: Vec<(&str, Vec<u64>)> = Vec::new();
    for (version, family) in pinned.iter().filter_map(|model| gpt_version(model)) {
        match latest.iter_mut().find(|(known, _)| *known == family) {
            Some((_, known)) if *known < version => *known = version,
            Some(_) => {}
            None => latest.push((family, version)),
        }
    }
    let mut newer: Vec<(Vec<u64>, &str)> = Vec::new();
    for model in listed {
        let Some((version, family)) = gpt_version(model) else {
            continue;
        };
        let later = latest
            .iter()
            .any(|(known, pinned)| *known == family && version > *pinned);
        if later && !newer.iter().any(|(_, seen)| *seen == model.as_str()) {
            newer.push((version, model.as_str()));
        }
    }
    newer.sort();
    newer
        .into_iter()
        .map(|(_, model)| model.to_owned())
        .collect()
}

/// The `.models[].slug` values of `codex debug models`; `None` when the
/// output is no such list.
#[must_use]
pub fn parse_codex_models(stdout: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    value
        .get("models")?
        .as_array()?
        .iter()
        .map(|model| model.get("slug")?.as_str().map(str::to_owned))
        .collect()
}

/// The first non-blank line of a CLI's output, its terminal codes removed
/// and any secret redacted, at most [`QUOTE_LIMIT`] characters.
#[must_use]
pub fn first_line(text: &str) -> Option<String> {
    strip_terminal_codes(text)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            redact_secrets_only(line)
                .trim_end()
                .chars()
                .take(QUOTE_LIMIT)
                .collect()
        })
}

static LOGGED_OUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)not logged in|logged out|not authenticated|unauthenticated|login required")
        .expect("static logged-out regex must compile")
});

/// `loggedIn` of `claude auth status`'s JSON, when its output is that.
#[must_use]
pub fn claude_logged_in(stdout: &str) -> Option<bool> {
    serde_json::from_str::<serde_json::Value>(stdout.trim())
        .ok()?
        .get("loggedIn")?
        .as_bool()
}

/// One status attempt's class, as larch's reviewer probe loops take it: `0`
/// logged in, an auth retry when the output says the CLI is logged out (even
/// on exit 0), else the probe's own class of the exit.
#[must_use]
pub fn status_attempt_rc(cli: Cli, exit_code: i32, stdout: &str, stderr: &str) -> i32 {
    let claude_out =
        matches!(cli, Cli::Opus | Cli::Fable) && claude_logged_in(stdout) == Some(false);
    let logged_out = claude_out
        || LOGGED_OUT.is_match(&strip_terminal_codes(stdout))
        || LOGGED_OUT.is_match(&strip_terminal_codes(stderr));
    if logged_out {
        return PROBE_AUTH_RETRY_RC;
    }
    if exit_code == 0 {
        return 0;
    }
    probe_attempt_rc(
        exit_code,
        false,
        external_auth_verdict(cli.auth_tool(), [stdout, stderr]),
    )
}

/// The reasons a CLI is unavailable, in rule order.
pub mod why {
    /// `not installed: no <binary> on PATH`.
    #[must_use]
    pub fn not_installed(binary: &str) -> String {
        format!("not installed: no {binary} on PATH")
    }

    /// `not logged in (<command>): <first line of its output>`.
    #[must_use]
    pub fn not_logged_in(command: &str, output: &str) -> String {
        format!(
            "not logged in ({command}): {}",
            super::first_line(output).unwrap_or_else(|| "no output".to_owned())
        )
    }

    /// `<command> timed out after <n>s`.
    #[must_use]
    pub fn timed_out(command: &str, seconds: &str) -> String {
        format!("{command} timed out after {seconds}s")
    }

    /// `<command> failed: <first line of its error output>`.
    #[must_use]
    pub fn failed(command: &str, detail: &str) -> String {
        format!(
            "{command} failed: {}",
            super::first_line(detail).unwrap_or_else(|| "no output".to_owned())
        )
    }

    /// `the pinned <model> is not listed by <command>`.
    #[must_use]
    pub fn not_listed(model: &str, command: &str) -> String {
        format!("the pinned {model} is not listed by {command}")
    }
}

/// The first pinned model a CLI's list lacks, as its reason.
///
/// # Errors
/// `the pinned <model> is not listed by <command>`.
pub fn check_listed(pinned: &[String], listed: &[String], command: &str) -> Result<(), String> {
    pinned
        .iter()
        .find(|model| !listed.contains(model))
        .map_or(Ok(()), |model| Err(why::not_listed(model, command)))
}

/// What the probe found for one CLI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewerProbe {
    pub cli: Cli,
    /// The distinct models the table pins for the CLI, in table order.
    pub models: Vec<String>,
    /// Why the CLI can't review; `None` when it can.
    pub unavailable: Option<String>,
    pub billing: Billing,
    /// Listed Codex models newer than the pins (Codex only, when available).
    pub newer: Vec<String>,
}

impl ReviewerProbe {
    #[must_use]
    pub const fn available(&self) -> bool {
        self.unavailable.is_none()
    }
}

/// The printed lines: a `reviewer` line per CLI, each `newer codex` line
/// right after Codex's `ok` line, then a `billing` line per CLI.
#[must_use]
pub fn report_lines(probes: &[ReviewerProbe]) -> Vec<String> {
    let mut lines = Vec::new();
    for probe in probes {
        let cli = probe.cli.as_str();
        match &probe.unavailable {
            None => {
                lines.push(format!("reviewer {cli} ok {}", probe.models.join(",")));
                lines.extend(
                    probe
                        .newer
                        .iter()
                        .map(|model| format!("newer {cli} {model}")),
                );
            }
            Some(why) => lines.push(format!("reviewer {cli} unavailable {why}")),
        }
    }
    for probe in probes {
        lines.push(format!(
            "billing {} {}",
            probe.cli.as_str(),
            probe.billing.as_str()
        ));
    }
    lines
}

#[cfg(test)]
mod tests;
