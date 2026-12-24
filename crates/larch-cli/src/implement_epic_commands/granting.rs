//! The operator's standing grant (#9203), under protocol 2: `loop-grant`
//! records it, `loop-hold` ends every open one, a `hold` answer to a lift
//! question ends those naming its PR's project, and the loop's end ends the
//! rest. Every write here is under the loop's ledger lock.
//!
//! `waiting-settle --lift` takes a grant (see `lifting.rs`).

use super::{
    LoopGrantArgs, LoopHoldArgs, Outcome, Verb,
    binding::{Pace, is_gitlab},
    checks::read_optional,
    ledger::{self, LEDGER},
    operator_answers::hold_ledger,
    origins::{add_word, host_inputs, read_inputs, write_inputs},
    write_atomic,
};
use larch_core::implement_epic::{
    grants::{
        GRANTS, Grant, end_grants, grant_entry, grant_refusal, hold_ended, hold_entry, hold_head,
        loop_ended, loop_ended_cell, next_grant, parse_grants, render_grants, split_projects,
    },
    ledger::cell_text,
    operator_answers::{ASKED, parse_asked},
    origins::{Input, WORDS, Word, cut_hold, parse_words, put_hold, said, said_grant, take_grant},
    table::project_of,
    utc_now,
};
use std::{fs, path::Path};

#[cfg(test)]
use super::origins::typed_here;

/// Protocol 1's refusal of `verb`.
fn protocol_one(verb: &str) -> String {
    format!("{verb} refused: protocol 1 has no standing grant")
}

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

/// A loop file that writes build on (`grants.tsv`, `granted.tsv`,
/// `answers.md`): empty when missing.
///
/// # Errors
/// Names the file when it is there but can't be read.
pub(super) fn read_ledger(path: &Path) -> Result<String, String> {
    read_optional(path).map(Option::unwrap_or_default)
}

/// Whether the loop directory `dir` is protocol 2's, with its ledger.
pub(super) fn protocol_two(dir: &Path) -> bool {
    let pinned = read(dir, "protocol");
    pinned.strip_suffix('\n').unwrap_or(&pinned) == "2" && dir.join(LEDGER).exists()
}

/// Whether a session of the loop in `dir` runs now: the ledger's last line
/// has verdict `-` and there is no `asked.tsv`.
fn mid_session(dir: &Path) -> Result<bool, String> {
    let rows = ledger::ledger(dir)?;
    Ok(rows.last().is_some_and(|last| last.verdict == "-") && !dir.join(ASKED).exists())
}

/// The id of the loop under way in `dir`.
///
/// # Errors
/// Says there is none: no loop id, or the ledger records the loop's end.
fn under_way(dir: &Path) -> Result<String, String> {
    let id = read(dir, "loop").trim().to_owned();
    if id.is_empty() {
        return Err(format!(
            "no loop is under way: {} has no loop id",
            dir.display()
        ));
    }
    let rows = ledger::ledger(dir)?;
    let asked = !parse_asked(&read(dir, ASKED))?.is_empty();
    if loop_ended(&rows, asked) {
        return Err("no loop is under way: the loop's ledger records its end".to_owned());
    }
    Ok(id)
}

/// Append `entry` to the loop's `answers.md`; when it can't be read or
/// written, put `grants.tsv` back to `before`.
fn add_answer(dir: &Path, entry: &str, before: &str) -> Result<(), String> {
    let path = dir.join("answers.md");
    read_ledger(&path)
        .and_then(|answers| write_atomic(&path, &format!("{answers}{entry}")))
        .inspect_err(|_| {
            let _ = write_atomic(&dir.join(GRANTS), before);
        })
}

pub fn grant(args: &LoopGrantArgs) -> Verb {
    Ok(Outcome::ok(give_from(
        &args.dir,
        &args.projects,
        &args.words,
        &host_inputs()?,
        &Pace::real(),
    )?))
}

/// `loop-grant`: record the operator's standing grant for `projects` in
/// `words`, and between sessions add it to `answers.md`.
///
/// # Errors
/// Refuses protocol 1, no loop under way, a malformed or unnamed project,
/// empty words, words none of `inputs`, the host's operator inputs, holds,
/// a turn that gave a grant already (#9734), an unreadable `grants.tsv`, or a lock that can't be taken;
/// each writes nothing.
pub fn give_from(
    dir: &Path,
    projects: &str,
    words: &str,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    if !protocol_two(dir) {
        return Err(protocol_one("loop-grant"));
    }
    let refused = |why: String| format!("loop-grant refused: {why}; nothing granted");
    let _lock = hold_ledger(pace, dir).map_err(refused)?;
    let loop_id = under_way(dir).map_err(refused)?;
    let gitlab = is_gitlab(read(dir, "epic").trim());
    if let Some(why) = grant_refusal(projects, words, gitlab) {
        return Err(refused(why));
    }
    let turn = said_grant(inputs, words).map_err(refused)?;
    let before = read_ledger(&dir.join(GRANTS)).map_err(refused)?;
    let mut rows = parse_grants(&before).map_err(refused)?;
    let id = next_grant(&rows);
    // First, naming the grant: with no such grant it was cut short.
    let mut taken = read_inputs(dir).map_err(refused)?;
    let known = |grant: &str| rows.iter().any(|row| row.grant == grant);
    take_grant(&mut taken, &turn, &id, known).map_err(refused)?;
    write_inputs(dir, &taken).map_err(refused)?;
    let input = turn
        .iter()
        .map(|input| input.id.as_str())
        .collect::<Vec<_>>()
        .join("+");
    let list = split_projects(projects).join(",");
    rows.push(Grant {
        grant: id.clone(),
        loop_id,
        projects: list.clone(),
        given: utc_now(),
        ended: "-".to_owned(),
        words: cell_text(words),
        by: "-".to_owned(),
    });
    write_atomic(&dir.join(GRANTS), &render_grants(&rows))?;
    if !mid_session(dir)? {
        add_answer(dir, &grant_entry(&id, &list, words), &before)?;
    } else if let Err(why) = add_word(dir, &format!("grant {id}"), &input, words) {
        let _ = write_atomic(&dir.join(GRANTS), &before);
        return Err(refused(why));
    }
    Ok(vec![format!("granted {id} {list}")])
}

pub fn hold(args: &LoopHoldArgs) -> Verb {
    Ok(Outcome::ok(end_all_from(
        &args.dir,
        &args.words,
        &host_inputs()?,
        &Pace::real(),
    )?))
}

/// Whether the words of the hold of `input` are kept already: in `sent`, the
/// rows of `words.tsv`, or in an answers file, one a start moved included.
///
/// # Errors
/// Names an answers file that can't be read.
fn hold_kept(dir: &Path, sent: &[Word], input: &str) -> Result<bool, String> {
    if sent
        .iter()
        .any(|word| word.kind == "hold" && word.input == input)
    {
        return Ok(true);
    }
    let head = hold_head(input);
    let files = fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for file in files {
        let path = file.map_err(|error| error.to_string())?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with("answers")
            && name.ends_with(".md")
            && read_ledger(&path)?.contains(&head)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `loop-hold`: end every open grant of the loop with `<time> hold:
/// <words>`. The words are kept for the session: in `answers.md` between
/// sessions when a grant was open, else in `words.tsv`.
///
/// The input's row in `inputs.tsv` comes first, cut short, with the grants
/// open then. They end next, so no session reads a hold whose grants are
/// open; then the words are kept, and last the row is done. A retry of a
/// hold cut short goes on from that row: it ends only the row's grants
/// still open, none given since, and keeps the words once.
///
/// # Errors
/// Refuses protocol 1, words none of `inputs`, the host's operator inputs,
/// holds, a turn that gave a hold already (#9734), an unreadable
/// `grants.tsv`, `words.tsv` or `answers.md`, a first write that fails, or a
/// lock that can't be taken; each writes nothing. A later fault says `cut
/// short`, with which grants are ended, whether the words are kept, and to
/// run it again.
pub fn end_all_from(
    dir: &Path,
    words: &str,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    if !protocol_two(dir) {
        return Err(protocol_one("loop-hold"));
    }
    let refused = |why: String| format!("loop-hold refused: {why}; nothing ended");
    let _lock = hold_ledger(pace, dir).map_err(refused)?;
    let input = said(inputs, words).map_err(refused)?;
    let mut taken = read_inputs(dir).map_err(refused)?;
    let begun = cut_hold(&taken, input).map_err(refused)?;
    let retried = begun.is_some();
    let cut = |why: String, state: &str| {
        format!("loop-hold cut short: {why}; {state}: run it again with the same words")
    };
    let unread = |why: String| {
        if retried {
            cut(why, "this retry changed nothing")
        } else {
            refused(why)
        }
    };
    let mut rows = read_ledger(&dir.join(GRANTS))
        .and_then(|text| parse_grants(&text))
        .map_err(unread)?;
    let sent = read_ledger(&dir.join(WORDS))
        .and_then(|text| parse_words(&text))
        .map_err(unread)?;
    let kept = retried && hold_kept(dir, &sent, &input.id).map_err(unread)?;
    let listed = begun.unwrap_or_else(|| {
        let open = rows.iter().filter(|grant| grant.open());
        open.map(|grant| grant.grant.clone()).collect()
    });
    let path = dir.join("answers.md");
    let answers = if !kept && !listed.is_empty() && !mid_session(dir).map_err(unread)? {
        Some(read_ledger(&path).map_err(unread)?)
    } else {
        None
    };
    if !retried {
        put_hold(&mut taken, input, Some(&listed));
        write_inputs(dir, &taken).map_err(refused)?;
    }
    let by = cell_text(&format!("loop-hold {}", input.id));
    let ends = end_grants(
        &mut rows,
        |grant| listed.contains(&grant.grant),
        &hold_ended(&utc_now(), words),
        &by,
    );
    if !ends.is_empty() {
        write_atomic(&dir.join(GRANTS), &render_grants(&rows)).map_err(|why| {
            let open = ends.join(", ");
            cut(why, &format!("still open: {open}; the words are not kept"))
        })?;
    }
    let state = if listed.is_empty() {
        "no grant was open".to_owned()
    } else {
        format!("ended: {}", listed.join(", "))
    };
    if !kept {
        answers
            .map_or_else(
                || add_word(dir, "hold", &input.id, words).map(|_| ()),
                |answers| {
                    let entry = hold_entry(&input.id, words);
                    write_atomic(&path, &format!("{answers}{entry}"))
                },
            )
            .map_err(|why| cut(why, &format!("{state}; the words are not kept")))?;
    }
    put_hold(&mut taken, input, None);
    write_inputs(dir, &taken).map_err(|why| {
        let state = format!("{state}; the words are kept, but the hold is not marked done");
        cut(why, &state)
    })?;
    let ended: Vec<String> = rows
        .iter()
        .filter(|grant| grant.by == by)
        .map(|grant| format!("ended {}", grant.grant))
        .collect();
    if ended.is_empty() {
        return Ok(vec!["ended none".to_owned()]);
    }
    Ok(ended)
}

/// [`give_from`] with the operator's `words` typed in this host.
#[cfg(test)]
pub fn give(dir: &Path, projects: &str, words: &str, pace: &Pace) -> Result<Vec<String>, String> {
    give_from(dir, projects, words, &typed_here(words), pace)
}

/// [`end_all_from`] with the operator's `words` typed in this host.
#[cfg(test)]
pub fn end_all(dir: &Path, words: &str, pace: &Pace) -> Result<Vec<String>, String> {
    end_all_from(dir, words, &typed_here(words), pace)
}

/// A `hold` answer to a question bound to `pr` (#9203): under the ledger
/// lock the caller holds, end each open grant naming `pr`'s project with
/// `<time> hold: <words>` and `by`. Returns every grant whose `by` is
/// `by`, so a retry after a failed write reports the same grants.
///
/// # Errors
/// Refuses an unreadable `grants.tsv`, or a write that fails.
pub(super) fn end_for_hold(
    dir: &Path,
    pr: &str,
    words: &str,
    by: &str,
) -> Result<Vec<String>, String> {
    let mut rows = parse_grants(&read_ledger(&dir.join(GRANTS))?)?;
    let project = project_of(pr).unwrap_or(pr);
    let ended = end_grants(
        &mut rows,
        |grant| grant.lists(project),
        &hold_ended(&utc_now(), words),
        by,
    );
    if !ended.is_empty() {
        write_atomic(&dir.join(GRANTS), &render_grants(&rows))?;
    }
    let by = cell_text(by);
    Ok(rows
        .into_iter()
        .filter(|grant| grant.by == by)
        .map(|grant| grant.grant)
        .collect())
}

/// The loop's grants, read before `loop-end` writes anything (#9203):
/// `None` when `grants.tsv` is not there.
///
/// # Errors
/// Names `grants.tsv` when it is there but can't be read, or is malformed.
pub(super) fn read_grants(dir: &Path) -> Result<Option<Vec<Grant>>, String> {
    read_optional(&dir.join(GRANTS))?
        .map(|text| parse_grants(&text))
        .transpose()
}

/// The loop's end with no next session (#9203): under the ledger lock the
/// caller holds, end every open grant of `grants`, the rows `read_grants`
/// gave, with `<time> loop ended: <verdict>`. It reads nothing.
///
/// # Errors
/// Fails on a write that fails.
pub(super) fn end_at_loop_end(
    dir: &Path,
    grants: Option<Vec<Grant>>,
    verdict: &str,
) -> Result<(), String> {
    let Some(mut rows) = grants else {
        return Ok(());
    };
    let ended = end_grants(
        &mut rows,
        |_| true,
        &loop_ended_cell(&utc_now(), verdict),
        "loop-end",
    );
    if ended.is_empty() {
        return Ok(());
    }
    write_atomic(&dir.join(GRANTS), &render_grants(&rows))
}
