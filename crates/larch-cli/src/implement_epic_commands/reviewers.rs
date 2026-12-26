//! `reviewers`: probe the review panel's CLIs against the pins in
//! `reviewers.tsv` (#9176). A new command, read by protocol 2 only.

use super::{Outcome, Run, Verb, read_file};
use crate::agent_commands::with_reviewer_probe;
use larch_adapters::{
    NoopProcessObserver, PanelProbeContext, TokioProcessRunner,
    account_health::{AccountReport, account_programs, evidence_path, inspect_accounts},
    probe_panel,
    runtime::Cancellation,
};
use larch_core::accounts::AccountHealth;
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
pub fn reviewers(run: Option<&Path>) -> Verb {
    let run = run.map(Run::open).transpose()?;
    let lookup = |name: &str| super::bindings::env(name);
    let limits = probe_limits(lookup)?;
    let pins = read_pins(reviewers_setting(lookup))?;
    if let Some(run) = &run {
        super::review_cli::bind_account(&run.dir, &super::review_cli::call_environment().accounts)?;
    }
    let probes = probe(&pins, &limits)?;
    let lines = report_lines(&probes);
    if let Some(run) = run {
        append_log(&run.dir.join(LOG), &utc_now(), &lines)?;
    }
    Ok(Outcome::ok(lines))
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
/// temporary root, or `HOME`; or a record of account identities that can't be
/// read. Under configured accounts each login is also asked who it is.
pub fn probe(pins: &PanelPins, limits: &ProbeLimits) -> Result<Vec<ReviewerProbe>, String> {
    with_reviewer_probe(
        "implement-epic reviewers",
        false,
        false,
        &BTreeMap::new(),
        super::bindings::env_os,
        |runtime, config, reviewers| {
            let given = super::review_cli::call_environment();
            let context = PanelProbeContext {
                reviewers,
                retry_limits: config.retry_limits,
                limits,
                environment: &given.variables,
            };
            let runner = TokioProcessRunner::new(Arc::new(NoopProcessObserver));
            let cancellation = Cancellation::new();
            let mut probes = runtime.block_on(probe_panel(&runner, pins, context, &cancellation));
            let Ok(decision) = &given.accounts else {
                return Ok(probes);
            };
            if !decision.is_managed() {
                return Ok(probes);
            }
            let evidence = evidence_path(&super::bindings::env_os)
                .ok_or_else(|| "HOME is unset".to_owned())?;
            let reports = runtime.block_on(inspect_accounts(
                &runner,
                decision,
                &account_programs(),
                &evidence,
                u64::try_from(jiff::Timestamp::now().as_second()).unwrap_or_default(),
                &cancellation,
            ))?;
            apply_health(&mut probes, &reports);
            Ok(probes)
        },
    )?
}

/// Leave out every CLI whose login can't be used, and warn of a login that
/// ends soon.
fn apply_health(probes: &mut [ReviewerProbe], reports: &[AccountReport]) {
    for report in reports {
        if report.is_usable() {
            if matches!(report.health, AccountHealth::Expiring { .. }) {
                eprintln!("{}", report.line());
            }
            continue;
        }
        for probe in probes
            .iter_mut()
            .filter(|probe| probe.cli.program() == report.program)
        {
            probe.unavailable = Some(report.line());
        }
    }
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
