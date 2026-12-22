//! `larch audit-epic-run`: the deterministic half of `/audit-epic-run`
//! (#9213).
//!
//! `start` resolves the audited epic, checks that its forge can read it,
//! claims a run directory of the audit's own, and records there what every
//! later verb needs. It writes nothing to the forge and nothing outside that
//! directory. `decisions` reads what the operator decided on earlier audits
//! from where this one would be filed. The run directory and its `run.tsv` are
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
    audit_epic_run::{
        Claim, RUN_FILE, RunFacts,
        decisions::{self, DECISIONS_FILE},
        destination, read_run, settings,
    },
    forge::{EpicRef, Forge},
    implement_epic::table::one_line,
};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// The `audit-epic-run` verbs.
#[derive(Subcommand)]
pub enum AuditEpicRunCommand {
    /// Resolve the audited epic and claim this audit's run directory.
    Start(StartArgs),
    /// Read the operator's decisions on earlier audits into `decisions.md`.
    Decisions(DecisionsArgs),
}

#[derive(Args)]
pub struct DecisionsArgs {
    /// The run directory `start` claimed.
    #[arg(long)]
    pub run: PathBuf,
    /// How many audit items with a counted section to read, newest first.
    #[arg(long, default_value_t = decisions::DEFAULT_COUNT.to_string())]
    pub count: String,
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
        AuditEpicRunCommand::Decisions(args) => read_decisions(&args, |name| env::var(name).ok()),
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

/// `decisions`, reading its setting through `lookup`.
pub fn read_decisions(args: &DecisionsArgs, lookup: impl Fn(&str) -> Option<String>) -> Verb {
    let count =
        decisions::above_zero(&args.count).ok_or("--count must be a whole number above 0")?;
    let pages = settings::read(
        lookup,
        decisions::PAGES_SETTING,
        decisions::DEFAULT_PAGES,
        "a whole number above 0",
        decisions::above_zero,
    )?;
    let facts = read_run(&args.run)?;
    let file = args.run.join(DECISIONS_FILE);
    // A refused read must not leave an earlier one's file behind.
    if let Err(error) = fs::remove_file(&file)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(format!("{}: {error}", file.display()));
    }
    let Some(place) = facts.destination.place else {
        let key = facts.destination.key.unwrap_or_default();
        write_atomic(&file, &decisions::render_none(facts.forge.as_str(), &key))?;
        return Ok(decision_lines(&file, &[], 0, "none"));
    };
    let host = epic_host(&facts.epic)?;
    if host != facts.host {
        return Err(format!(
            "this checkout's forge is {host}, not the audit's {}",
            facts.host
        ));
    }
    let read = with_forge(&facts.epic, async |forge, _| {
        decisions::collect(forge, &place, count, pages).await
    })?;
    write_atomic(&file, &read.render())?;
    let items = read
        .items
        .iter()
        .map(|(item, _)| item.reference.as_str())
        .collect::<Vec<_>>();
    Ok(decision_lines(
        &file,
        &items,
        read.not_counted.len(),
        &place,
    ))
}

fn decision_lines(file: &Path, items: &[&str], not_counted: usize, destination: &str) -> Outcome {
    let named = if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(" ")
    };
    Outcome::ok(vec![
        format!("wrote {}", file.display()),
        format!("audits {}: {named}", items.len()),
        format!("not-counted {not_counted}"),
        format!("destination {destination}"),
    ])
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod decisions_tests;
