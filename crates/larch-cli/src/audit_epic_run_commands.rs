//! `larch audit-epic-run`: the deterministic half of `/audit-epic-run`
//! (#9213).
//!
//! `start` resolves the audited epic, checks that its forge can read it,
//! claims a run directory of the audit's own, and records there what every
//! later verb needs. It writes nothing to the forge and nothing outside that
//! directory. The run directory and its `run.tsv` are
//! [`larch_core::audit_epic_run`]'s.

use crate::implement_epic_commands::{
    Outcome, Verb,
    binding::{EpicRefusal, epic_host, resolve_epic_argument, with_forge},
    emit, id_suffix,
    version::Identity,
    write_atomic,
};
use clap::{Args, Subcommand};
use larch_core::{
    audit_epic_run::{Claim, RUN_FILE, RunFacts, destination},
    forge::{EpicRef, Forge},
    implement_epic::table::one_line,
};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

/// The `audit-epic-run` verbs.
#[derive(Subcommand)]
pub enum AuditEpicRunCommand {
    /// Resolve the audited epic and claim this audit's run directory.
    Start(StartArgs),
}

#[derive(Args)]
pub struct StartArgs {
    /// The epic: `owner/repo#N`, `group&N`, a URL of either, or a bare `N`,
    /// `#N` or `&N` resolved by `[larch-epics]` in `tools-config.toml`.
    #[arg(long)]
    pub epic: String,
    /// An existing directory, the session's: the run directory goes under it.
    #[arg(long)]
    pub scratch: PathBuf,
    /// Record that this audit files nothing.
    #[arg(long)]
    pub dry_run: bool,
}

/// Dispatch one verb: lines on stdout; a refusal as `refused <why>` on stderr
/// with exit 1.
pub fn run(command: AuditEpicRunCommand) -> ExitCode {
    emit(match command {
        AuditEpicRunCommand::Start(args) => start(&args, id_suffix),
    })
}

fn not_a_reference(text: &str) -> String {
    format!(
        "'{}' is not an epic reference: want owner/repo#N, group&N, an epic's URL, or N, #N, &N",
        one_line(text)
    )
}

/// The scratch directory as an absolute path one output line can hold.
fn scratch_dir(scratch: &Path) -> Result<PathBuf, String> {
    let absolute =
        std::path::absolute(scratch).map_err(|error| format!("{}: {error}", scratch.display()))?;
    if !absolute.is_dir() {
        return Err(format!("{} is not a directory", absolute.display()));
    }
    if absolute
        .to_str()
        .is_none_or(|text| text.contains(char::is_control))
    {
        return Err(format!(
            "{} holds a character no output line can hold",
            absolute.display()
        ));
    }
    Ok(absolute)
}

/// `start`, drawing the audit id's suffix from `suffix`.
pub fn start(args: &StartArgs, suffix: impl FnMut() -> u16) -> Verb {
    let scratch = scratch_dir(&args.scratch)?;
    let (mut epic, homes) = resolve_epic_argument(&args.epic).map_err(|refusal| match refusal {
        EpicRefusal::NotAReference(_) => not_a_reference(&args.epic),
        EpicRefusal::Rule(why) => why,
    })?;
    // A bare `012` resolves to `acme/widgets#012`, which is `acme/widgets#12`:
    // the directory records one name.
    if epic.contains('#') {
        epic = EpicRef::parse(&epic, &Forge::GitHub)
            .map_err(|_| not_a_reference(&args.epic))?
            .to_string();
    }
    let (view, forge, started) = with_forge(&epic, async |forge, pace| {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        Ok((view, forge.kind(), pace.now()))
    })?;
    let host = epic_host(&epic)?;
    let destination = destination(forge, &host, &homes)?;
    let claim = Claim::take(&scratch, &epic, started, suffix)?;
    let facts = RunFacts {
        audit: claim.audit.clone(),
        epic,
        forge,
        host,
        open: view.open,
        url: view.url,
        title: view.title,
        started,
        larch: Identity::running().version,
        dry_run: args.dry_run,
        destination,
    };
    if let Err(why) = write_atomic(&claim.dir.join(RUN_FILE), &facts.render()) {
        claim.release();
        return Err(why);
    }
    let mut lines = vec![
        format!("run {}", claim.dir.display()),
        format!("audit {}", facts.audit),
        format!(
            "epic {} {} {}",
            facts.epic,
            facts.forge.as_str(),
            facts.state()
        ),
        format!(
            "destination {}",
            facts.destination.place.as_deref().unwrap_or("none")
        ),
    ];
    if let Some(key) = &facts.destination.key {
        lines.push(format!("set {key}"));
    }
    Ok(Outcome::ok(lines))
}

#[cfg(test)]
mod tests;
