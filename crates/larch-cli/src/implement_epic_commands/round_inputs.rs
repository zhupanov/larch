//! Binding a round to its inputs before a reviewer call (#9764): the record
//! `inputs-<n>.md`, the reviewer's part and each ended call, posted on the
//! step's first PR. The rules are [`larch_core::implement_epic::inputs`]'s.

use super::{Run, cleaning::clones_dir, file_names, locks, read_optional_file, round_files};
use larch_core::implement_epic::{
    checks::Files,
    forge::{ChangeRequest, RunForge},
    inputs::{self, Inputs},
    reviewed::readings,
    risk,
    rounds::after_of,
    table::project_of,
};
use std::{fs, path::Path};

/// Git's reflog words for a commit made in the clone itself, never a fetch,
/// a checkout or a clone.
const MADE_HERE: [&str; 6] = ["commit", "cherry-pick", "rebase", "merge", "revert", "am"];

/// The round whose findings the check in round `round` checks: the one its
/// `after-<m>.md` names, else the one of the findings file it was given.
pub(super) fn source_of(files: &Files, round: u32, findings: Option<&Path>) -> Option<u32> {
    files
        .get(&format!("after-{round}.md"))
        .and_then(|text| after_of(text))
        .or_else(|| {
            let name = findings?.file_name()?.to_str()?;
            name.strip_prefix("findings-")?
                .strip_suffix(".md")?
                .parse()
                .ok()
        })
}

/// The step's files that count, for a reviewer call.
///
/// # Errors
/// A list of carried copies that cannot be read.
pub(super) fn trusted(dir: &Path) -> Result<Files, String> {
    round_files::trusted_files(dir, || round_files::read_carried(dir))
}

/// A check's starting heads: those of the round its findings came from, else
/// `given` where no file tells.
///
/// # Errors
/// Refuses a `given` head other than the one read, and a check with neither.
pub(super) fn start(
    files: &Files,
    (round, source): (u32, Option<u32>),
    prs: &[String],
    given: Option<Vec<Option<String>>>,
) -> Result<Vec<Option<String>>, String> {
    let read = match source {
        Some(source) => inputs::starting(files, round, source, prs.len())?,
        None => None,
    };
    let Some(read) = read else {
        return given
            .ok_or_else(|| "a check needs --before: no file of its round tells its heads".into());
    };
    let given = given.unwrap_or_else(|| vec![None; prs.len()]);
    read.into_iter()
        .zip(given)
        .zip(prs)
        .map(|((read, given), pr)| match given {
            Some(given) if read != "-" && !given.eq_ignore_ascii_case(&read) => Err(format!(
                "--before gives {given} for {pr}, last read at {read}: what was pushed between would go unread"
            )),
            given => Ok((read != "-").then_some(read).or(given)),
        })
        .collect()
}

/// Whether a clone of the step made the PR's head: a local branch of the PR's
/// source branch, in a clone of its source project, whose reflog has the
/// forge's head as a commit made there. A clone only given the PR fetched it.
async fn made_here(
    forge: &dyn RunForge,
    dir: &Path,
    change: &ChangeRequest,
) -> Result<bool, String> {
    let Some(source) = &change.source_project else {
        return Ok(false);
    };
    let url = forge
        .settings(source)
        .await
        .map_err(|error| format!("cannot read {source}'s settings: {error}"))?
        .clone_url;
    let clones = clones_dir(dir)?;
    Ok(file_names(&clones).into_iter().any(|name| {
        let git = clones.join(name).join(".git");
        let origin = fs::read_to_string(git.join("config")).unwrap_or_default();
        let log = git.join("logs/refs/heads").join(&change.branch);
        let log = fs::read_to_string(log).unwrap_or_default();
        origin
            .lines()
            .any(|line| line.trim() == format!("url = {url}"))
            && log.lines().any(|line| {
                let Some((ids, what)) = line.split_once('\t') else {
                    return false;
                };
                ids.split(' ').nth(1) == Some(change.head.as_str())
                    && MADE_HERE.iter().any(|word| what.starts_with(word))
            })
    }))
}

/// Refuse a PR nothing but the call says is the step's: neither the table,
/// an earlier round's record, the PR's own description on the forge nor a
/// clone of the step has it.
async fn associated(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
    files: &Files,
    changes: &[ChangeRequest],
) -> Result<(), String> {
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    let issue = row.issue.as_deref();
    let read = inputs::newest(files, latest(files))?;
    for change in changes {
        let known = row.mr.contains(&change.reference)
            || issue.is_some_and(|issue| {
                change.source_project.as_deref() == project_of(&change.reference)
                    && inputs::of_issue(&change.reference, &change.description, issue)
            })
            || read
                .iter()
                .flat_map(|inputs| &inputs.prs)
                .any(|pr| pr.reference == change.reference);
        if !known && !made_here(forge, dir, change).await? {
            return Err(format!(
                "{} is not shown to be step {step}'s: neither the state table, an earlier round, its description nor a commit made in a clone of the step has it; say `part of <the step's issue>` in its description",
                change.reference
            ));
        }
    }
    Ok(())
}

/// Whether a round that read the step's change has a record: one of an earlier
/// larch has none, and its targets are unknown.
pub(super) fn recorded(files: &Files) -> bool {
    matches!(inputs::newest(files, latest(files)), Ok(Some(_)))
}

/// The largest round with a record.
fn latest(files: &Files) -> u32 {
    files
        .keys()
        .filter_map(|name| {
            name.strip_prefix("inputs-")?
                .strip_suffix(".md")?
                .parse()
                .ok()
        })
        .max()
        .unwrap_or(0)
}

/// Settle `file` as `text` or as what is there first: on `post`, the step's
/// first PR, when given, else in the step directory. Returns what counts.
async fn settle(
    forge: &dyn RunForge,
    (step, dir): (&str, &Path),
    post: Option<&str>,
    (file, text): (&str, &str),
) -> Result<String, String> {
    let path = dir.join(file);
    let local = read_optional_file(&path)?;
    let text = if local.is_empty() { text } else { &local };
    let counts = match post {
        None => text.to_owned(),
        Some(pr) => {
            let (posted, counts) = round_files::post_text(forge, step, pr, file, text).await;
            counts?.ok_or_else(|| format!("{posted}: {file} is not on {pr}, so no call starts"))?
        }
    };
    if local == counts {
        return Ok(counts);
    }
    if post.is_some() && !local.is_empty() {
        round_files::write_durable(dir, file, counts.as_bytes(), None)?;
        return Ok(counts);
    }
    match locks::link_whole(&path, &counts)? {
        Ok(()) => Ok(counts),
        Err(_) => read_optional_file(&path),
    }
}

/// A call as its round is bound to it.
pub(super) struct Call<'a> {
    pub inputs: Inputs,
    /// The reviewer whose part it fills, and a check's finding numbers;
    /// `None` for a vote.
    pub part: Option<(&'a str, Vec<u32>)>,
    pub post: Option<&'a str>,
}

/// Bind the round to `call`'s inputs, or to those it has already, and
/// record the reviewer's part: the record's text, `None` for a round an
/// earlier larch began, whose answers must agree with the call.
///
/// # Errors
/// Refuses, before a CLI starts, a PR not shown to be the step's, one
/// retargeted since the change was read, inputs that differ from the round's,
/// and a record that cannot be posted and read back.
pub(super) async fn bind(
    forge: &dyn RunForge,
    run: &Run,
    call: &Call<'_>,
    changes: &[ChangeRequest],
) -> Result<Option<String>, String> {
    let own = &call.inputs;
    let dir = run.step_dir(&own.step)?;
    let files = trusted(&dir)?;
    let name = Inputs::file(own.round);
    if !files.contains_key(&name) {
        let old = readings(&files, own.round, own.prs.len());
        for (file, heads) in &old {
            if *heads != own.heads() {
                return Err(format!(
                    "{file} read {}, not {}: a moved head takes a round of its own",
                    heads.join(","),
                    own.heads().join(",")
                ));
            }
        }
        if !old.is_empty() {
            return Ok(None);
        }
    }
    associated(forge, run, &own.step, &dir, &files, changes).await?;
    if own.role != "review"
        && let Some(read) = inputs::newest(&files, own.round.saturating_sub(1))?
    {
        let now = changes
            .iter()
            .map(|change| (change.reference.clone(), change.clone()))
            .collect();
        if let Some(pr) = inputs::retargeted(forge, &read, &now)
            .await
            .map_err(|error| error.to_string())?
        {
            return Err(format!(
                "{pr} retargeted since round {}: its change needs a new review",
                read.round
            ));
        }
    }
    let at = (own.step.as_str(), dir.as_path());
    let text = settle(forge, at, call.post, (&name, &own.text())).await?;
    let bound = Inputs::parse(&text)
        .filter(|bound| (&bound.step, bound.round) == (&own.step, own.round))
        .ok_or_else(|| format!("{name} is no record of round {}", own.round))?;
    if let Some(why) = bound.differs(own) {
        return Err(format!("round {} was asked of {why}", own.round));
    }
    if let Some((reviewer, findings)) = &call.part {
        let (file, part) = inputs::assignment(&text, own.round, reviewer, findings);
        let counts = settle(forge, at, call.post, (&file, &part)).await?;
        if counts != part {
            return Err(format!(
                "{file} gives {reviewer} another part of round {}",
                own.round
            ));
        }
    }
    Ok(Some(text))
}

/// The reviewers the step's risk asks for; none with no risk logged.
pub(super) fn panel(dir: &Path) -> Vec<String> {
    let log = read_optional_file(&dir.join("log.md")).unwrap_or_default();
    risk::last_risk(&log)
        .map_or_else(Vec::new, |risk| risk::panel(risk.level, &[]))
        .iter()
        .map(|cli| cli.as_str().to_owned())
        .collect()
}
