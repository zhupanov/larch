//! What a scripted reformat's recheck proved, as review calls and briefs use
//! it (#9789): a review limited to some paths needs a recheck that found the
//! rest to be the formatters', and the same rest at the head it reads.

use larch_adapters::GixRepository;
use larch_core::{
    RepositoryRead as _, Revision,
    implement_epic::{
        agreement::RECHECK_FILE,
        forge::{ChangeRequest, ChangeState},
        inputs::Inputs,
        read_evidence,
        reformat::{self, Changed, Recheck},
        rounds::finding_heading,
    },
};
use std::{fs, io::Write as _, path::Path};

/// The way on from a path limit that nothing proves.
const WAY_ON: &str = "read the whole change with no --paths, or run `reformat-check` on the step again if its PR is a scripted reformat's";

/// The mode of a directory's entry, whose files have entries of their own.
const DIRECTORY: u32 = 0o040_000;

/// What the tree of `to` changed of `from`'s, in the repository at `dir`.
///
/// # Errors
/// A commit or tree that can't be read.
pub(super) fn changed(dir: &Path, from: &str, to: &str) -> Result<Changed, String> {
    let failed = |error: larch_core::RepositoryError| {
        format!("cannot compare the trees of {from} and {to}: {error}")
    };
    let repository = GixRepository::open(dir).map_err(failed)?;
    let tree = |commit: &str| {
        repository
            .resolve_revision(&Revision::new(format!("{commit}^{{tree}}")))
            .map_err(failed)
    };
    let changes = repository
        .tree_changes(&tree(from)?, &tree(to)?)
        .map_err(failed)?;
    let mut result = Changed::new();
    // Paths removed first: a rename's old path can be another's new one.
    for change in changes.entries() {
        let removed = match change.kind {
            larch_core::ChangeKind::Deleted => Some(&change.path),
            larch_core::ChangeKind::Renamed => change.source_path.as_ref(),
            _ => None,
        };
        let old = change.old_mode.map_or(0, larch_core::GitMode::raw);
        if let Some(path) = removed.filter(|_| old != DIRECTORY) {
            result.insert(path.as_bytes().to_vec(), (0, "-".to_owned()));
        }
    }
    for change in changes.entries() {
        if let (Some(mode), Some(id)) = (change.new_mode, &change.new_id)
            && mode.raw() != DIRECTORY
        {
            result.insert(change.path.as_bytes().to_vec(), (mode.raw(), id.to_hex()));
        }
    }
    Ok(result)
}

/// Add `recheck` to the step's [`RECHECK_FILE`] as its newest line. One write
/// adds a whole line, so calls of a round that prove the same head at once
/// lose nothing.
///
/// # Errors
/// A file that can't be read or written.
pub(super) fn keep(dir: &Path, recheck: &Recheck) -> Result<(), String> {
    let path = dir.join(RECHECK_FILE);
    let had = read_evidence(&path)?.unwrap_or_default();
    let line = recheck.line();
    if had.lines().last() == Some(line.as_str()) {
        return Ok(());
    }
    // A line cut short by a crash stays one of its own.
    let start = if had.is_empty() || had.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| {
            file.write_all(format!("{start}{line}\n").as_bytes())?;
            file.sync_all()
        })
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// The paths a brief of `step` limits its reader to, none where nothing shows
/// the limit: a recheck of its one open PR found them, by the issue's block,
/// for the target and from the merge base that are the PR's now.
///
/// A fixer's brief, of round `fixes`, also needs that recheck at the PR's
/// head, and the round one whose reviews had the limit, or a conflict's. A
/// reviewer's does not: its text holds only where `review-cli --paths`, which
/// proves the head it stages, left a `diff-<i>.stat`.
///
/// # Errors
/// A record that can't be read.
pub(super) fn limit(
    dir: &Path,
    step: &str,
    (issue_body, changes): (&str, &[ChangeRequest]),
    fixes: Option<u32>,
) -> Result<Vec<String>, String> {
    let ([change], Ok(commands)) = (changes, reformat::parse_block(issue_body)) else {
        return Ok(Vec::new());
    };
    if let Some(round) = fixes
        && !limited_round(dir, round)?
    {
        return Ok(Vec::new());
    }
    let own = change.merge_base_head.as_ref() == Some(&change.head);
    let commands = reformat::instructions(&commands);
    let holds = |recheck: &Recheck| {
        !recheck.paths.is_empty()
            && recheck.commands == commands
            && recheck.target == change.base
            && own
            && change.merge_base.as_ref() == Some(&recheck.base)
            && (fixes.is_none() || recheck.head == change.head)
    };
    let record = read_evidence(&dir.join(RECHECK_FILE))?.unwrap_or_default();
    let open = change.state != ChangeState::Merged;
    Ok(reformat::rechecks(&record, step, &change.reference)
        .find(|recheck| open && holds(recheck))
        .map_or_default(|recheck| recheck.paths))
}

/// Whether the reviews of round `round`, whose findings a fixer fixes, read
/// only a limit's paths, or its list is a conflict's, which no review made.
fn limited_round(dir: &Path, round: u32) -> Result<bool, String> {
    if let Some(text) = read_evidence(&dir.join(Inputs::file(round)))? {
        return Ok(Inputs::parse(&text).is_some_and(|inputs| !inputs.paths.is_empty()));
    }
    let list = read_evidence(&dir.join(format!("findings-{round}.md")))?.unwrap_or_default();
    let mut headings = list
        .lines()
        .filter(|line| finding_heading(line).is_some())
        .peekable();
    Ok(headings.peek().is_some()
        && headings.all(|line| line.contains(". blocking: a conflict with ")))
}

/// The newest recheck of `pr` that found paths beyond the formatters.
fn limiting(record: &str, step: &str, pr: &str) -> Option<Recheck> {
    reformat::rechecks(record, step, pr).find(|recheck| !recheck.paths.is_empty())
}

/// One call's path limit, and what it reads.
pub(super) struct Limited<'a> {
    pub step: &'a str,
    /// The step's note.
    pub note: &'a str,
    pub issue_body: &'a str,
    pub paths: &'a [String],
    pub changes: &'a [ChangeRequest],
    /// Each PR's staged head and diff base.
    pub heads: &'a [Option<String>],
    pub bases: &'a [Option<String>],
    pub clone: &'a Path,
}

/// Prove that `call`'s paths leave out nothing but the formatters' output at
/// the head it reads, and keep that for the `reviewed` gate.
///
/// # Errors
/// Why it is not proved, and the way on.
pub(super) fn prove(dir: &Path, call: &Limited<'_>) -> Result<(), String> {
    let refused = |why: String| format!("--paths: {why}: {WAY_ON}");
    let ([change], [Some(head)], [Some(base)]) = (call.changes, call.heads, call.bases) else {
        return Err(refused("the step has not one open PR".to_owned()));
    };
    if !reformat::may_limit(call.note) {
        return Err(refused(
            "the step's note is no `reformat paths:`, so it is no reformat that fell back on some paths"
                .to_owned(),
        ));
    }
    let record = read_evidence(&dir.join(RECHECK_FILE))?.unwrap_or_default();
    let Some(recheck) = limiting(&record, call.step, &change.reference) else {
        return Err(refused(format!(
            "no recheck of {} shows that the rest is the formatters' output",
            change.reference
        )));
    };
    if let Some(path) = recheck.paths.iter().find(|path| !call.paths.contains(path)) {
        return Err(refused(format!(
            "it leaves out {path}, which the recheck found beyond the formatters (all: {})",
            recheck.paths.join(",")
        )));
    }
    if let Some(path) = call.paths.iter().find(|path| !recheck.paths.contains(path)) {
        return Err(refused(format!(
            "it adds {path}, which the recheck did not find beyond the formatters (all: {})",
            recheck.paths.join(",")
        )));
    }
    let commands = reformat::parse_block(call.issue_body);
    if commands.map(|commands| reformat::instructions(&commands)) != Ok(recheck.commands.clone()) {
        return Err(refused(
            "the issue's `reformat` block is not the one the recheck ran".to_owned(),
        ));
    }
    if recheck.target != change.base || recheck.base != *base {
        return Err(refused(format!(
            "the recheck started from {} for {}, and the PR's merge base with {} is {base}",
            recheck.base, recheck.target, change.base
        )));
    }
    if reformat::rest(&changed(call.clone, base, head)?, &recheck.paths) != recheck.rest {
        return Err(refused(format!(
            "at {head} a path outside {} is not as the formatters leave it",
            recheck.paths.join(",")
        )));
    }
    if recheck.head == *head {
        return Ok(());
    }
    let head = head.clone();
    keep(dir, &Recheck { head, ..recheck })
}
