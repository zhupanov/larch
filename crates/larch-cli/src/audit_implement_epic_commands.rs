//! `larch audit-implement-epic`: the deterministic half of
//! `/audit-implement-epic` (#9128).
//!
//! Every verb is read-only on the forge. `collect` reads one epic and every
//! `/implement-epic` session comment on it through the same
//! [`RunForge`](larch_core::implement_epic::forge::RunForge) binding the run
//! itself uses, and writes the report and its evidence into a fresh local
//! directory. `rounds` copies one step's round files from its first PR.
//! `check` validates the skill's proposals against the evidence. The analysis
//! and the proposals themselves are the skill's judgment.

use crate::implement_commands::write_atomic;
use crate::implement_epic_commands::{
    Outcome, Run, Verb,
    binding::{normalize_epic, with_forge},
    emit, file_names,
};
use clap::{Args, Subcommand};
use larch_core::audit_epic_run::read::evidence::round_id;
use larch_core::implement_epic::{
    audit::{
        Fault, Gathered, gather, parse_sessions, proposals,
        report::{Audit, EpicFacts, evidence, render_evidence},
    },
    blocks, is_token, rounds,
    table::{StateTable, one_line},
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// The `audit-implement-epic` verbs.
#[derive(Subcommand)]
pub enum AuditImplementEpicCommand {
    /// Read an epic's /implement-epic session comments and write the audit report.
    Collect(CollectArgs),
    /// Copy one step's round files from its first PR into the audit directory.
    Rounds(RoundsArgs),
    /// Check the proposals file against the audit's evidence.
    Check(CheckArgs),
}

#[derive(Args)]
pub struct CollectArgs {
    /// The epic: `owner/repo#N`, `group&IID`, a URL, or a bare `N`, `#N` or
    /// `&IID` resolved by `[larch-epics]` in `tools-config.toml`.
    #[arg(long)]
    pub epic: String,
    /// A new or empty directory for the report and its evidence.
    #[arg(long)]
    pub out: PathBuf,
}

#[derive(Args)]
pub struct RoundsArgs {
    /// The directory `collect` wrote.
    #[arg(long)]
    pub dir: PathBuf,
    /// The step whose first PR holds the round files.
    #[arg(long)]
    pub step: String,
}

#[derive(Args)]
pub struct CheckArgs {
    /// The directory `collect` wrote.
    #[arg(long)]
    pub dir: PathBuf,
    /// The proposals file the skill wrote.
    #[arg(long)]
    pub proposals: PathBuf,
}

/// Exit code of `check` when the proposals break a rule.
pub const EXIT_INVALID_PROPOSALS: u8 = 2;

/// Dispatch one verb: lines on stdout; a refusal as `refused <why>` on stderr
/// with exit 1.
pub fn run(command: AuditImplementEpicCommand) -> ExitCode {
    emit(match command {
        AuditImplementEpicCommand::Collect(args) => collect(&args),
        AuditImplementEpicCommand::Rounds(args) => rounds_verb(&args),
        AuditImplementEpicCommand::Check(args) => check(&args),
    })
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Refuse an output directory that exists and holds anything.
fn fresh_dir(dir: &Path) -> Result<(), String> {
    if let Ok(mut entries) = fs::read_dir(dir)
        && entries.next().is_some()
    {
        return Err(format!("{} is not empty", dir.display()));
    }
    if dir.exists() && !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))
}

/// The epic reference `collect` recorded in `dir`.
fn recorded_epic(dir: &Path) -> Result<String, String> {
    read(&dir.join("epic"))?
        .lines()
        .find_map(|line| line.strip_prefix("epic ").map(str::to_owned))
        .ok_or_else(|| format!("{} names no epic", dir.join("epic").display()))
}

/// The epic body's final state table, read by the shared reader under
/// protocol 2's rules (it reads both protocols' records); an unreadable one is a fault.
fn final_state(body: &str, faults: &mut Vec<Fault>) -> Option<StateTable> {
    match blocks::read_state(body, 2) {
        Ok(state) => state.map(|read| read.state.table),
        Err(why) => {
            faults.push(Fault {
                session: "-".to_owned(),
                block: "state".to_owned(),
                why: one_line(&format!("the state block is unreadable: {why}")),
                unreadable: true,
            });
            None
        }
    }
}

/// Write what `collect` read: the epic's facts, its body blocks, and each
/// session's joined comment text, for the skill to read as evidence.
fn write_inputs(
    out: &Path,
    facts: &EpicFacts,
    bodies: [(&str, Option<&String>); 2],
    gathered: &Gathered,
) -> Result<(), String> {
    write_atomic(
        &out.join("epic"),
        &format!(
            "epic {}\nforge {}\nstate {}\nurl {}\n",
            facts.reference,
            facts.forge,
            if facts.open { "open" } else { "closed" },
            facts.url
        ),
    )?;
    for (name, text) in bodies {
        if let Some(text) = text {
            write_atomic(&out.join(name), text)?;
        }
    }
    // Session keys passed `is_session_key`, so each is a safe directory name.
    for (key, blocks) in &gathered.sessions {
        for (name, joined) in blocks {
            write_atomic(
                &out.join("sessions").join(key).join(format!("{name}.md")),
                &joined.text,
            )?;
        }
    }
    Ok(())
}

pub fn collect(args: &CollectArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let settings = Run::settings()?;
    let (view, unfolded, comments, kind) = with_forge(&epic, async |forge, _| {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        let unfolded = blocks::parts::unfold(forge, &epic, &view.body).await;
        let comments = forge
            .comments(&epic)
            .await
            .map_err(|error| error.to_string())?;
        Ok((view, unfolded, comments, forge.kind()))
    })?;
    fresh_dir(&args.out)?;
    let mut unattributed = Vec::new();
    // A part that can't be put back makes the state unreadable, never empty.
    let (body, state) = match unfolded {
        Ok(body) => {
            let state = final_state(&body, &mut unattributed);
            (body, state)
        }
        Err(why) => {
            unattributed.push(Fault {
                session: "-".to_owned(),
                block: "state".to_owned(),
                why: one_line(&format!("the state block is unreadable: {why}")),
                unreadable: true,
            });
            (view.body.clone(), None)
        }
    };
    let state_text = blocks::read_block(&body, "state");
    let plan_text = blocks::read_block(&body, "plan");
    let facts = EpicFacts {
        reference: epic,
        forge: kind.as_str().to_owned(),
        open: view.open,
        url: view.url,
        state,
        has_plan: plan_text.is_some(),
    };
    let gathered = gather(&comments);
    let sessions = parse_sessions(&gathered);
    unattributed.extend(
        gathered
            .faults
            .iter()
            .filter(|fault| fault.session == "-")
            .cloned(),
    );
    let out = &args.out;
    write_inputs(
        out,
        &facts,
        [
            ("state.md", state_text.as_ref()),
            ("plan.md", plan_text.as_ref()),
        ],
        &gathered,
    )?;
    let report = Audit {
        epic: &facts,
        sessions: &sessions,
        unattributed: &unattributed,
        ignored: &gathered.ignored_ids(),
        driver_context: settings.driver_context,
    }
    .render();
    write_atomic(&out.join("summary.md"), &report)?;
    write_atomic(
        &out.join("evidence.tsv"),
        &render_evidence(&evidence(&facts, &sessions)),
    )?;
    let faults = unattributed.len() + sessions.iter().map(|s| s.faults.len()).sum::<usize>();
    Ok(Outcome::ok(vec![
        format!(
            "epic {} {} {}",
            facts.reference,
            facts.forge,
            if facts.open { "open" } else { "closed" }
        ),
        format!("sessions {}", sessions.len()),
        format!("ignored {}", gathered.ignored.len()),
        format!("faults {faults}"),
        format!("summary {}", out.join("summary.md").display()),
        format!("evidence {}", out.join("evidence.tsv").display()),
        verdict(sessions.len(), gathered.ignored.len(), faults).to_owned(),
    ]))
}

/// `collect`'s verdict: `audit` with a readable session; `nothing-to-audit`
/// when the epic carries no marked comment at all; `nothing-readable` when
/// marked comments exist but each was ignored or faulty.
const fn verdict(sessions: usize, ignored: usize, faults: usize) -> &'static str {
    if sessions > 0 {
        "verdict audit"
    } else if ignored == 0 && faults == 0 {
        "verdict nothing-to-audit"
    } else {
        "verdict nothing-readable"
    }
}

pub fn rounds_verb(args: &RoundsArgs) -> Verb {
    if !is_token(&args.step) {
        return Err(format!("`{}` is not a step name", args.step));
    }
    let epic = recorded_epic(&args.dir)?;
    let state = blocks::parse_state_for(&read(&args.dir.join("state.md"))?, 2)?;
    let pr = state
        .table
        .get(&args.step)
        .and_then(|step| step.mr.first().cloned())
        .ok_or_else(|| format!("step `{}` has no PR", args.step))?;
    let dir = args.dir.join("rounds").join(&args.step);
    let present = file_names(&dir);
    let comments = with_forge(&epic, async |forge, _| {
        forge.comments(&pr).await.map_err(|error| error.to_string())
    })?;
    let marked: Vec<rounds::MarkedComment> = comments
        .into_iter()
        .map(rounds::MarkedComment::from)
        .collect();
    let restored = rounds::restore(&args.step, &marked, &present);
    let mut lines = vec![format!("pr {pr}")];
    for (file, content) in &restored.files {
        write_atomic(&dir.join(file), content)?;
        lines.push(format!(
            "round {} {}",
            round_id(&args.step, file),
            dir.join(file).display()
        ));
    }
    lines.extend(
        restored
            .ignored
            .iter()
            .map(|why| format!("ignored {}", one_line(why))),
    );
    Ok(Outcome::ok(lines))
}

/// Every citable id: the evidence file's ids and the round files copied.
fn known_ids(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut known: BTreeSet<String> = read(&dir.join("evidence.tsv"))?
        .lines()
        .skip(1)
        .filter_map(|line| line.split('\t').next())
        .map(str::to_owned)
        .collect();
    known.extend(round_ids(dir));
    Ok(known)
}

/// The id of every round file `rounds` copied into the run directory `dir`: an
/// entry that `rounds` could not have written is none.
pub fn round_ids(dir: &Path) -> BTreeSet<String> {
    let mut known = BTreeSet::new();
    if let Ok(steps) = fs::read_dir(dir.join("rounds")) {
        for step in steps.filter_map(Result::ok) {
            let step_name = step.file_name().to_string_lossy().into_owned();
            if !is_token(&step_name) {
                continue;
            }
            for file in fs::read_dir(step.path()).into_iter().flatten().flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                if rounds::is_round_file_name(&name)
                    && file.file_type().is_ok_and(|kind| kind.is_file())
                {
                    known.insert(round_id(&step_name, &name));
                }
            }
        }
    }
    known
}

pub fn check(args: &CheckArgs) -> Verb {
    let known = known_ids(&args.dir)?;
    let text = read(&args.proposals)?;
    Ok(match proposals::check(&text, &known) {
        Ok(count) => Outcome::ok(vec![format!("proposals {count}"), "check ok".to_owned()]),
        Err(faults) => {
            let mut lines = vec!["check invalid".to_owned()];
            lines.extend(
                faults
                    .iter()
                    .map(|fault| format!("fault {}", one_line(fault))),
            );
            Outcome::with_code(lines, EXIT_INVALID_PROPOSALS)
        }
    })
}

#[cfg(test)]
mod tests;
