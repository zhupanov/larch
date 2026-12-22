//! `larch audit-epic-run`: the deterministic half of `/audit-epic-run`
//! (#9213).
//!
//! `start` resolves the audited epic, checks that its forge can read it,
//! claims a run directory of the audit's own, and records there what every
//! later verb needs. It writes nothing to the forge and nothing outside that
//! directory. The run directory and its `run.tsv` are
//! [`larch_core::audit_epic_run`]'s.
//!
//! `read` turns the epic's records into the run directory's tables, once, and
//! `rounds` copies one step's round files there (#9216).

use crate::implement_epic_commands::{
    Outcome, Verb,
    binding::{EpicRefusal, epic_host, resolve_epic_argument, with_forge},
    emit, file_names, id_suffix,
    version::Identity,
    write_atomic,
};
use clap::{Args, Subcommand};
use larch_core::{
    audit_epic_run::{
        Claim, RUN_FILE, RunFacts, destination,
        read::{
            ACCOUNTS_FILE, EVIDENCE_FILE, Records, SESSIONS_DIR, SESSIONS_FILE, STATE_TEXT,
            TIMELINE_FILE,
            body::read_body,
            evidence::round_id,
            rounds::{choose, step_protocol},
        },
        read_run,
    },
    forge::{EpicRef, Forge},
    implement_epic::{blocks, is_token, table::one_line},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// The `audit-epic-run` verbs.
#[derive(Subcommand)]
pub enum AuditEpicRunCommand {
    /// Resolve the audited epic and claim this audit's run directory.
    Start(StartArgs),
    /// Read the epic's records into the run directory's tables.
    Read(ReadArgs),
    /// Copy one step's round files into the run directory.
    Rounds(RoundsArgs),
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

#[derive(Args)]
pub struct ReadArgs {
    /// The run directory `start` printed.
    #[arg(long)]
    pub run: PathBuf,
}

#[derive(Args)]
pub struct RoundsArgs {
    /// The run directory, after `read`.
    #[arg(long)]
    pub run: PathBuf,
    /// The step whose PRs hold the round files.
    #[arg(long)]
    pub step: String,
}

/// Dispatch one verb: lines on stdout; a refusal as `refused <why>` on stderr
/// with exit 1.
pub fn run(command: AuditEpicRunCommand) -> ExitCode {
    emit(match command {
        AuditEpicRunCommand::Start(args) => start(&args, id_suffix),
        AuditEpicRunCommand::Read(args) => read(&args),
        AuditEpicRunCommand::Rounds(args) => rounds(&args),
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

/// `read`: the epic's records as the run directory's tables.
pub fn read(args: &ReadArgs) -> Verb {
    let facts = read_run(&args.run)?;
    let sessions = args.run.join(SESSIONS_DIR);
    let taken = || {
        format!(
            "{} was read already: start another audit to read the epic again",
            args.run.display()
        )
    };
    if sessions.symlink_metadata().is_ok() {
        return Err(taken());
    }
    let epic = &facts.epic;
    let (view, body, comments) = with_forge(epic, async |forge, _| {
        let view = forge
            .read_epic(epic)
            .await
            .map_err(|error| error.to_string())?;
        let body = read_body(forge, epic, &view.body).await?;
        let comments = forge
            .comments(epic)
            .await
            .map_err(|error| error.to_string())?;
        Ok((view, body, comments))
    })?;
    let records = Records::read(body, &comments);
    // The exclusive create claims the directory for this read alone.
    fs::create_dir(&sessions).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => taken(),
        _ => format!("{}: {error}", sessions.display()),
    })?;
    for (path, text) in records.files() {
        write_atomic(&args.run.join(path), &text)?;
    }
    let mut lines = vec![format!(
        "epic {epic} {} {}",
        facts.forge.as_str(),
        if view.open { "open" } else { "closed" }
    )];
    lines.extend(records.counts());
    lines.push(format!(
        "evidence {}",
        args.run.join(EVIDENCE_FILE).display()
    ));
    lines.push(records.verdict().to_owned());
    Ok(Outcome::ok(lines))
}

/// `rounds`: one step's round files, from its PRs.
pub fn rounds(args: &RoundsArgs) -> Verb {
    let step = &args.step;
    if !is_token(step) {
        return Err(format!("`{}` is not a step name", one_line(step)));
    }
    let facts = read_run(&args.run)?;
    let table = |name: &str| {
        let path = args.run.join(name);
        fs::read_to_string(&path).map_err(|error| {
            format!(
                "{}: {error}: run larch audit-epic-run read first, on an epic whose state it can read",
                path.display()
            )
        })
    };
    let state = table(STATE_TEXT)?;
    let prs = blocks::parse_state_for(&state, 2)?
        .table
        .get(step)
        .map(|row| row.mr.clone())
        .filter(|prs| !prs.is_empty())
        .ok_or_else(|| format!("step `{step}` has no PR"))?;
    let protocol = step_protocol(
        step,
        &table(SESSIONS_FILE)?,
        &table(TIMELINE_FILE)?,
        blocks::state_protocol(&state)?,
    );
    let read = if protocol == 2 { &prs[..] } else { &prs[..1] };
    let comments = with_forge(&facts.epic, async |forge, _| {
        let mut comments = Vec::new();
        for pr in read {
            let posted = forge
                .comments(pr)
                .await
                .map_err(|error| format!("{pr}: {error}"))?;
            comments.extend(posted);
        }
        Ok(comments)
    })?;
    let accounts = table(ACCOUNTS_FILE)?;
    let accounts: Vec<&str> = accounts.lines().skip(1).collect();
    let dir = args.run.join("rounds").join(step);
    let chosen = choose(step, protocol, comments, &accounts, &file_names(&dir));
    let mut lines = Vec::new();
    for (file, content) in &chosen.files {
        let path = dir.join(file);
        write_atomic(&path, content)?;
        lines.push(format!("round {} {}", round_id(step, file), path.display()));
    }
    lines.extend(
        chosen
            .ignored
            .iter()
            .map(|why| format!("ignored {}", one_line(why))),
    );
    Ok(Outcome::ok(lines))
}

#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod tests;
