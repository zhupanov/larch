//! `reviewers`: probe the review panel's CLIs against the pins in
//! `reviewers.tsv` (#9176). A new command, read by protocol 2 only.

use super::{Outcome, Run, Verb, account::EpicAccount, read_file};
use crate::agent_commands::with_reviewer_probe;
use larch_adapters::{
    NoopProcessObserver, PanelProbeContext, TokioProcessRunner, account_health::AccountAdmission,
    probe_panel, runtime::Cancellation,
};
use larch_core::implement_epic::{
    panel_pins::{PanelPins, ReviewerProbe, report_lines},
    settings::{ProbeLimits, probe_limits, reviewers_setting},
    utc_now,
};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

/// The run's reviewer log, one line per printed line.
pub const LOG: &str = "reviewers.log";

/// Probe the panel and print its lines; with `--run`, log them too.
///
/// # Errors
/// Refuses, probing nothing, a `--run` that is no run directory, a malformed
/// probe setting, or a pins file that is missing or broken.
pub fn reviewers(run: Option<&Path>, replace_account: bool) -> Verb {
    let run = run.map(Run::open).transpose()?;
    let lookup = |name: &str| super::bindings::env(name);
    let limits = probe_limits(lookup)?;
    let pins = read_pins(reviewers_setting(lookup))?;
    let account = run.as_ref().map(EpicAccount::of).transpose()?;
    if let Some(account) = account.as_ref().filter(|_| replace_account) {
        account.replace(&super::review_cli::call_environment().accounts)?;
    }
    let probes = probe_bound(account.as_ref(), &pins, &limits)?;
    let lines = report_lines(&probes);
    if let Some(run) = run {
        append_log(&run.dir.join(LOG), &utc_now(), &lines)?;
    }
    Ok(Outcome::ok(lines))
}

/// Probe the panel once `account`, an epic's, is held to the account this
/// process selects and to the identity of each login.
///
/// # Errors
/// As [`probe`], and refuses another account or identity than the epic's.
pub fn probe_bound(
    account: Option<&EpicAccount>,
    pins: &PanelPins,
    limits: &ProbeLimits,
) -> Result<Vec<ReviewerProbe>, String> {
    if let Some(account) = account {
        account.bind(&super::review_cli::call_environment().accounts)?;
    }
    probe(pins, limits, |admission| {
        account.map_or(Ok(()), |account| account.bind_identities(admission))
    })
}

/// The pins: the shipped file, or the file `REVIEWERS` names.
///
/// # Errors
/// Names a file that can't be read, or the table's faults.
pub fn read_pins(path: Option<String>) -> Result<PanelPins, String> {
    match path {
        None => PanelPins::shipped().map_err(|why| format!("the shipped reviewers.tsv: {why}")),
        Some(path) => {
            let path = PathBuf::from(path);
            let text = read_file(&path)?;
            PanelPins::parse(&text).map_err(|why| format!("{}: {why}", path.display()))
        }
    }
}

/// Probe the panel with this process's environment, or a test thread's own,
/// read as `agent check-reviewers` reads it.
///
/// # Errors
/// Names a probe that could not start: no runtime, working directory,
/// temporary root, or `HOME`; or why `admit` refused what the logins said.
/// Under configured accounts each login is asked who it is first.
pub fn probe(
    pins: &PanelPins,
    limits: &ProbeLimits,
    admit: impl FnOnce(&AccountAdmission) -> Result<(), String>,
) -> Result<Vec<ReviewerProbe>, String> {
    with_reviewer_probe(
        "implement-epic reviewers",
        false,
        false,
        &BTreeMap::new(),
        super::bindings::env_os,
        |runtime, config, reviewers, admission| {
            let given = super::review_cli::call_environment();
            let context = PanelProbeContext {
                reviewers,
                retry_limits: config.retry_limits,
                limits,
                environment: &given.variables,
                refused: &admission.refused,
            };
            let runner = TokioProcessRunner::new(Arc::new(NoopProcessObserver));
            let cancellation = Cancellation::new();
            for line in &admission.warnings {
                eprintln!("{line}");
            }
            admit(admission)?;
            Ok(runtime.block_on(probe_panel(&runner, pins, context, &cancellation)))
        },
    )?
}

/// Append `- <time> <line>` for each line.
///
/// # Errors
/// Names the file that could not be written.
pub fn append_log(path: &Path, time: &str, lines: &[String]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let mut text = String::new();
    for line in lines {
        let _ = writeln!(text, "- {time} {line}");
    }
    file.write_all(text.as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))
}
