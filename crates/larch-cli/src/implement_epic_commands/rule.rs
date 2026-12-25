//! `rule`: an operator's rule written into the epic's description (#9160).
//!
//! Under the epic's write lock, the same lock every checkpoint takes, each
//! try reads the description, puts the entry into that copy, folds the body
//! as a checkpoint does, and writes it with the compare-before-write. A
//! description changed since the read is made again on a new read, at most 5
//! tries. The entry is then read back from the epic.

use super::{
    Outcome, RuleArgs, Run, Verb,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    bindings::env,
    checkpoint::{clean_parts, post_parts},
    locks::{EpicLocks, hold, lock_dir, unlock, write_line},
    read_file,
};
use larch_core::implement_epic::{
    blocks::{self, parts},
    forge::{FailureKind, RunForge},
    rules,
    settings::{Settings, limits},
    utc_now,
};
use larch_core::{
    DescriptionWriter, check_shared_description_write, redact_issue_description_outbound,
};
use std::path::PathBuf;

/// The refusal after 5 tries of which at least one found the description
/// changed.
pub const CHANGED_FIVE_TIMES: &str = "the epic's description changed between the read and the write, 5 times: the epic is left as it is; run rule again";

/// The refusal after 5 tries whose writes each failed on a server error or
/// timeout and whose reads each found the description unchanged: the forge
/// failing, not another writer. `last` is the last try's failure.
#[must_use]
pub fn write_failed(last: &str) -> String {
    format!(
        "the epic's description could not be written: {} tries failed ({last}); the epic is left as it is; run rule again",
        limits::EPIC_WRITE_TRIES
    )
}

pub fn rule(args: &RuleArgs) -> Verb {
    let text = match &args.file {
        Some(path) => read_file(path)?,
        None => std::io::read_to_string(std::io::stdin())
            .map_err(|error| format!("standard input: {error}"))?,
    };
    let date = args
        .date
        .clone()
        .unwrap_or_else(|| utc_now().chars().take(10).collect());
    let entry = rules::entry(&date, &args.scope, &args.question, &text)?;
    let epic = normalize_epic(&args.epic)?;
    let settings = Run::settings()?;
    with_forge(&epic, async |forge, pace| {
        write_rule(forge, pace, &settings, &epic, &entry).await
    })
}

/// The refusal of a rule the description's redaction would change: the run
/// would obey other words than the operator's.
pub const NEEDS_PUBLIC_WORDING: &str = "rule needs public wording: the epic can't show this entry as it is written, since a local path or a secret in it would be redacted; nothing was written, and the same text is refused again: ask the operator for wording that can be published";

/// Write `entry` into `epic`'s description under the epic's write lock.
///
/// # Errors
/// Refuses an entry its publication would change, before any read or write,
/// as [`tries`] does, and when the lock can't be had.
pub async fn write_rule(
    forge: &dyn RunForge,
    pace: &Pace,
    settings: &Settings,
    epic: &str,
    entry: &[String],
) -> Result<Outcome, String> {
    let shown = entry.join("\n") + "\n";
    if redact_issue_description_outbound(&shown).as_ref() != Ok(&shown) {
        return Err(NEEDS_PUBLIC_WORDING.to_owned());
    }
    let owned = env("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let locks = EpicLocks::new(
        &lock_dir(settings, &owned),
        forge.kind(),
        &epic_host(epic)?,
        epic,
    );
    let line = write_line("rule", epic, "-");
    hold(pace, &locks.write, &line).await?;
    let result = tries(forge, epic, entry).await;
    unlock(&locks.write, &line);
    let (word, left) = result?;
    let mut lines = vec![format!("rule\t{word}\t{epic}")];
    lines.extend(left);
    Ok(Outcome::ok(lines))
}

async fn read(forge: &dyn RunForge, epic: &str) -> Result<String, String> {
    forge
        .read_epic(epic)
        .await
        .map(|view| view.body)
        .map_err(|error| error.to_string())
}

/// The body to write: `before` unfolded, with the entry, folded as a
/// checkpoint folds it. A protocol-1 epic is never folded.
fn compose(
    unfolded: &str,
    entry: &[String],
    forge: &dyn RunForge,
) -> Result<parts::FoldPlan, String> {
    let body = blocks::public_body(&rules::insert_entry(unfolded, entry)?)?;
    let protocol = blocks::read_block(unfolded, "state")
        .map(|content| blocks::state_protocol(&content))
        .transpose()?;
    let (limit, unit) = parts::limit(forge.kind());
    let size = parts::size(&body, forge.kind());
    if protocol == Some(1) && size > limit {
        return Err(format!(
            "the epic body would be {size} {unit} with the rule, over {limit}, and a protocol-1 epic is never folded: the epic is left as it is"
        ));
    }
    parts::plan_fold(&body, forge.kind())
}

/// The tries: `there` when the section holds the entry before any write,
/// `written` once a write is read back, with any `part <id> left` lines.
async fn tries(
    forge: &dyn RunForge,
    epic: &str,
    entry: &[String],
) -> Result<(&'static str, Vec<String>), String> {
    let mut sent = false;
    let mut posted = Vec::new();
    // Whether any try found the description changed, the last write
    // failure, and the body a failed write was sent against.
    let mut moved = false;
    let mut failed = String::new();
    let mut lost: Option<String> = None;
    for attempt in 0..=limits::EPIC_WRITE_TRIES {
        let before = read(forge, epic).await?;
        if let Some(sent_on) = lost.take() {
            moved |= sent_on != before;
        }
        if rules::holds(&before, entry)? {
            return Ok((if sent { "written" } else { "there" }, Vec::new()));
        }
        if attempt == limits::EPIC_WRITE_TRIES {
            break;
        }
        let unfolded = parts::unfold(forge, epic, &before).await?;
        let plan = compose(&unfolded, entry, forge)?;
        let ids = post_parts(forge, epic, &plan, &parts::listings(&before)?, &mut posted).await?;
        let body = plan.render(&ids)?;
        check_shared_description_write(&before, &body, DescriptionWriter::ImplementEpic)
            .map_err(|reason| format!("the body write is refused: {reason}"))?;
        sent = true;
        match forge.write_epic_body(epic, &before, &body).await {
            Ok(()) => {
                read_back(forge, epic, entry).await?;
                return Ok(("written", clean_parts(forge, epic, &body).await));
            }
            // A changed body is made again on a new read; a lost answer is
            // told by that read.
            Err(failure) if failure.kind == FailureKind::Conflict => moved = true,
            Err(failure) if matches!(failure.kind, FailureKind::Timeout | FailureKind::Other) => {
                failed = failure.to_string();
                lost = Some(before);
            }
            Err(failure) => return Err(failure.to_string()),
        }
    }
    if moved {
        Err(CHANGED_FIVE_TIMES.to_owned())
    } else {
        Err(write_failed(&failed))
    }
}

/// Read the epic again and check the entry is whole in its section.
async fn read_back(forge: &dyn RunForge, epic: &str, entry: &[String]) -> Result<(), String> {
    if rules::holds(&read(forge, epic).await?, entry)? {
        Ok(())
    } else {
        Err(format!(
            "the rule isn't read back from {epic}: run rule again, which writes it where it isn't there"
        ))
    }
}
