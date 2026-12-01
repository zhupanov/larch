//! The loop driver's helpers (section 19): `start`, `end`, and `answer`.
//!
//! The loop directory keeps what links sessions: each session's brief and
//! hand-back, the next continuation, the questions asked, and the answers.

use super::{
    LoopAnswerArgs, LoopDirArgs, LoopStartArgs, Outcome, Verb,
    binding::{normalize_epic, with_forge},
    read_file, write_atomic,
};
use larch_core::implement_epic::{
    blocks, brief,
    looping::{End, answer_entry, decide_end, end_lines, parse_session},
    table::{WaitingKind, parse_waiting},
};
use std::fmt::Write as _;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

fn sessions(dir: &Path) -> u32 {
    read(dir, "sessions")
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

/// The session brief template shipped with the skill.
fn session_template() -> Result<PathBuf, String> {
    let root =
        env::var("CLAUDE_PLUGIN_ROOT").map_err(|_| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    Ok(Path::new(&root).join("skills/implement-epic/references/session.md"))
}

/// Start the next session: its number, continuation, answers, and prompt.
///
/// # Errors
/// Fails on a forge or file error.
pub fn start(args: &LoopStartArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let dir = args
        .scratch
        .join("implement-epic")
        .join(format!("loop-{}", epic.replace(['/', '#', '&', '!'], "-")));
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    write_atomic(&dir.join("epic"), &format!("{epic}\n"))?;
    let steps = with_forge(&epic, async |forge, _| {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        Ok(blocks::read_block(&view.body, "state")
            .and_then(|content| blocks::parse_state(&content).ok())
            .map_or_else(
                || "steps none".to_owned(),
                |state| blocks::steps_line(&state.table),
            ))
    })?;
    let template = read_file(&session_template()?)?;
    let lines = prepare(
        &dir,
        &epic,
        args.continuation.as_deref(),
        &steps,
        &template,
        &args.scratch,
    )?;
    Ok(Outcome::ok(lines))
}

/// Everything `start` does after reading the epic.
///
/// # Errors
/// Fails on a file error or a template that does not fill.
pub fn prepare(
    dir: &Path,
    epic: &str,
    given: Option<&Path>,
    steps: &str,
    template: &str,
    scratch: &Path,
) -> Result<Vec<String>, String> {
    let session = sessions(dir) + 1;
    let continuation = match given {
        Some(path) if session == 1 => path.display().to_string(),
        _ => {
            let next = read(dir, "next-continuation").trim().to_owned();
            if next.is_empty() {
                "epic".to_owned()
            } else {
                next
            }
        }
    };
    let answers = if dir.join("answers.md").is_file() {
        let path = dir.join(format!("answers-{session}.md"));
        fs::rename(dir.join("answers.md"), &path).map_err(|error| error.to_string())?;
        path.display().to_string()
    } else {
        "none".to_owned()
    };
    let previous = read(dir, &format!("session-{}.md", session.saturating_sub(1)));
    let spend = ["spend ", "finished ", "started "]
        .iter()
        .map(|prefix| {
            previous
                .lines()
                .find_map(|line| line.trim().strip_prefix(prefix))
                .and_then(|rest| rest.split_whitespace().last())
                .unwrap_or("-")
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let handback = dir.join(format!("session-{session}.md"));
    let values: BTreeMap<String, String> = [
        ("epic", epic.to_owned()),
        ("session", session.to_string()),
        ("loop", dir.display().to_string()),
        ("scratch", scratch.display().to_string()),
        ("continuation", continuation.clone()),
        ("answers", answers.clone()),
        ("handback", handback.display().to_string()),
    ]
    .into_iter()
    .filter(|(key, _)| template.contains(&format!("{{{{{key}}}}}")))
    .map(|(key, value)| (key.to_owned(), value))
    .collect();
    let filled = brief::fill(template, &values, &[])?;
    let brief_path = dir.join(format!("session-{session}-brief.md"));
    write_atomic(&brief_path, &filled)?;
    let mut recorded = read(dir, "sessions");
    let _ = writeln!(recorded, "{session}");
    write_atomic(&dir.join("sessions"), &recorded)?;
    Ok(vec![
        format!("loop {}", dir.display()),
        format!("session {session}"),
        format!("continuation {continuation}"),
        format!("answers {answers}"),
        steps.to_owned(),
        format!("spend {spend}"),
        format!("description session {session}"),
        format!(
            "prompt {}",
            brief::prompt_line(&brief_path.display().to_string())
        ),
    ])
}

/// Read the latest session's hand-back and decide the loop's next move.
///
/// # Errors
/// Fails on a file error.
pub fn conclude(dir: &Path) -> Result<Vec<String>, String> {
    let epic = read(dir, "epic").trim().to_owned();
    let session = sessions(dir);
    let text = read(dir, &format!("session-{session}.md"));
    let parsed = if text.trim().is_empty() {
        Err("the hand-back is missing".to_owned())
    } else {
        parse_session(&text, session)
    };
    let previous_broken = dir.join("broken").exists();
    let waiting = parsed.as_ref().ok().map_or_default(|handback| {
        parse_waiting(&read(Path::new(&handback.run), "waiting.tsv")).unwrap_or_default()
    });
    let summary = parsed
        .as_ref()
        .ok()
        .and_then(|handback| handback.summary.clone())
        .map(|path| read(Path::new(""), &path));
    let continuation = parsed
        .as_ref()
        .ok()
        .and_then(|handback| handback.continuation.clone());
    let end = decide_end(parsed, previous_broken, &waiting);
    match &end {
        End::Broken(_) => {
            write_atomic(&dir.join("broken"), "\n")?;
            write_atomic(&dir.join("next-continuation"), "epic\n")?;
        }
        End::Start(next) => {
            let _ = fs::remove_file(dir.join("broken"));
            write_atomic(&dir.join("next-continuation"), &format!("{next}\n"))?;
        }
        End::Ask { .. } => {
            let _ = fs::remove_file(dir.join("broken"));
            let mut asked = String::new();
            for row in waiting
                .iter()
                .filter(|row| row.kind == WaitingKind::Question)
            {
                let _ = writeln!(
                    asked,
                    "{}\t{}\t{}",
                    row.reference,
                    row.holds.join(","),
                    row.why
                );
            }
            write_atomic(&dir.join("asked.tsv"), &asked)?;
            write_atomic(
                &dir.join("next-continuation"),
                &format!("{}\n", continuation.unwrap_or_else(|| "epic".to_owned())),
            )?;
        }
        _ => {
            let _ = fs::remove_file(dir.join("broken"));
            write_atomic(&dir.join("next-continuation"), "epic\n")?;
        }
    }
    Ok(end_lines(&end, &epic, summary.as_deref()))
}

pub fn end(args: &LoopDirArgs) -> Verb {
    Ok(Outcome::ok(conclude(&args.dir)?))
}

/// Record one answer verbatim.
///
/// # Errors
/// Refuses a ref that was not asked.
pub fn record_answer(dir: &Path, reference: &str, answer: &str) -> Result<Vec<String>, String> {
    let asked = read(dir, "asked.tsv");
    if !asked
        .lines()
        .any(|line| line.split('\t').next() == Some(reference))
    {
        return Err(format!("`{reference}` was not asked"));
    }
    let mut answers = read(dir, "answers.md");
    answers.push_str(&answer_entry(reference, answer));
    write_atomic(&dir.join("answers.md"), &answers)?;
    Ok(vec![format!("answered {reference}")])
}

pub fn answer(args: &LoopAnswerArgs) -> Verb {
    Ok(Outcome::ok(record_answer(
        &args.dir,
        &args.reference,
        &args.answer,
    )?))
}
