//! `decide` (#9189): under protocol 2, a finding the panel kept whose last
//! fix is still short, or a blocking finding of the check after agreement
//! (#9190) whose unchecked last fix is short, is decided by the step's
//! owner alone, on record, once the forge shows that last fix in the
//! step's PR (#9766). The decision goes into `decided-<q>.md`, posted as a round file, a comment
//! on the step's first PR, and the step's log.

use super::{
    DecideArgs, Outcome, Verb,
    binding::{is_gitlab, with_forge},
    bindings,
    checkpoint::migrated,
    posting::{UNCONFIRMED_EXIT, Unposted},
    publishing::{Destination, establish},
    read_file,
    round_files::{RoundLock, comments_of, evidence_files, post_once, run_account},
    steps::step_of,
    write_atomic,
};
use larch_core::implement_epic::{
    caps,
    checks::Files,
    forge::RunForge,
    inputs::{drop_strays, records},
    reviewed,
    settings::round_lock_seconds_setting,
    table::{Step, reference_parts},
    timeline, utc_now, waiting,
};
use larch_core::is_public_comment_of;
use std::{fs, path::Path};

/// The step's first PR: the state's, or `--pr` while the state lists none.
fn first_pr(state: Option<&String>, given: Option<&str>, epic: &str) -> Result<String, String> {
    if let Some(pr) = given {
        let separator = if is_gitlab(epic) { '!' } else { '#' };
        if reference_parts(pr, separator).is_none() {
            return Err(format!("`{pr}` is no PR reference"));
        }
    }
    match (state, given) {
        (Some(first), Some(pr)) if first != pr => {
            Err(format!("--pr {pr} is not the step's first PR, {first}"))
        }
        (Some(first), _) => Ok(first.clone()),
        (None, Some(pr)) => Ok(pr.to_owned()),
        (None, None) => Err("the step has no PR yet: give its first with --pr".to_owned()),
    }
}

/// Whether the step's log has a `decided` line of `text`.
fn logged(log: &str, text: &str) -> bool {
    let (entries, _) = timeline::parse_timeline(&format!("### step\n{log}"));
    entries
        .iter()
        .any(|entry| entry.phase == "decided" && entry.text == text)
}

/// The step's files `decide` reads, as the gate reads them. A carried copy no
/// fetch verified is no evidence, and a round's decisions are never added to one.
fn files_of(dir: &Path, step: &str, round: u32) -> Result<Files, String> {
    let mut files = evidence_files(dir)?;
    let name = format!("decided-{round}.md");
    if !files.contains_key(&name) && dir.join(&name).exists() {
        return Err(format!(
            "{name} is a carried copy nothing verified: run `round-fetch` first"
        ));
    }
    drop_strays(step, &mut files);
    Ok(files)
}

/// The full id and the PR of a last fix the forge shows, for a new decision.
/// The step's PRs are the state's, else those its newest record names, else
/// `pr` alone, each at the head the forge gives now.
fn verified(
    epic: &str,
    row: &Step,
    files: &Files,
    pr: &str,
    migrated: bool,
    fix: &caps::LastFix,
) -> Result<(String, String), String> {
    let prs = if row.mr.is_empty() {
        records(&row.name, files)
            .max_by_key(|record| record.round)
            .map_or_else(|| vec![pr.to_owned()], |record| record.references())
    } else {
        row.mr.clone()
    };
    let heads = vec!["-".to_owned(); prs.len()];
    with_forge(epic, async |forge, _| {
        let step = reviewed::Step {
            name: &row.name,
            kind: row.kind,
            files,
            usage: None,
            prs: &prs,
            heads: &heads,
            migrated,
            recheck: None,
            issue: row.issue.as_deref(),
        };
        reviewed::verify_fix(forge, &step, fix)
            .await
            .map_err(|failure| failure.to_string())?
    })
}

/// A last fix, and the full id and PR the forge gives its commit.
type Proof = (caps::LastFix, (String, String));

/// The decision's last fix and where the forge shows it, read before anything
/// is written; `None` for a decision there already, which is only posted again.
fn proof(
    epic: &str,
    row: &Step,
    dir: &Path,
    args: &DecideArgs,
    pr: &str,
    migrated: bool,
) -> Result<Option<Proof>, String> {
    let files = files_of(dir, &row.name, args.round)?;
    if caps::decided(&files, args.round, args.finding, &args.why) {
        return Ok(None);
    }
    caps::decidable(&files, args.round, args.finding, &args.why)?;
    let fix = caps::last_fix(&files, args.round, args.finding, migrated)?;
    let found = verified(epic, row, &files, pr, migrated, &fix)?;
    Ok(Some((fix, found)))
}

/// Post the decision's file `name` and the `comment` on it, each once, and say
/// what was done.
async fn post(
    forge: &dyn RunForge,
    to: &Destination,
    name: &str,
    content: String,
    comment: &str,
) -> Result<Vec<String>, Unposted> {
    let pr = &to.pr;
    let prs = std::slice::from_ref(pr);
    let there = post_once(forge, to, prs, name, Ok(content), None).await?;
    let word = if there { "there" } else { "posted" };
    let mut posted = vec![format!("{word} {pr} {name}")];
    let account = run_account(forge).await?;
    let there = comments_of(forge, prs)
        .await?
        .iter()
        .any(|seen| seen.author == account && is_public_comment_of(&seen.body, comment));
    if there {
        posted.push(format!("commented {pr} there already"));
    } else {
        forge
            .post_comment(pr, comment)
            .await
            .map_err(|error| error.to_string())?;
        posted.push(format!("commented {pr}"));
    }
    Ok(posted)
}

/// `decide --dir <step dir> --round <q> --finding <n> --why <text> [--pr
/// <first PR>]`: write the decision, log it, post the file and comment on
/// the step's first PR; each part done once, so a run again after a
/// failure finishes it and changes nothing else.
pub fn decide(args: &DecideArgs) -> Verb {
    let seconds = round_lock_seconds_setting(bindings::env)?;
    let (run, step) = step_of(&args.dir)?;
    if run.protocol()? != 2 {
        return Err("decide is protocol 2's: this run is protocol 1".to_owned());
    }
    let table = run.table()?;
    let row = table
        .get(&step)
        .ok_or_else(|| format!("`{step}` is none of the run's steps"))?;
    let pr = first_pr(row.mr.first(), args.pr.as_deref(), &run.epic())?;
    let dir = run.step_dir(&step)?;
    let name = format!("decided-{}.md", args.round);
    let why = args.why.trim();
    let migrated = migrated(&run, &step);
    let last_fix = |files: &Files| caps::last_fix(files, args.round, args.finding, migrated);
    // Before the decision is written and logged.
    with_forge(&run.epic(), async |forge, _| {
        establish(forge, &run, &step, &pr, Some(args.round)).await
    })?;
    let fix = proof(&run.epic(), row, &dir, args, &pr, migrated)?;
    let mut lines = Vec::new();
    let after;
    {
        let _lock = RoundLock::take(&dir, &format!("decide of {step}"), seconds)?;
        let files = files_of(&dir, &step, args.round)?;
        if let Some((fix, _)) = &fix
            && !caps::decided(&files, args.round, args.finding, why)
            && last_fix(&files)? != *fix
        {
            return Err(
                "the step's files changed while its last fix was read: run it again".to_owned(),
            );
        }
        let found = fix.as_ref().map(|(_, (id, pr))| (id.as_str(), pr.as_str()));
        let decision = caps::decide(&files, args.round, args.finding, why, found)?;
        after = caps::is_after(&files, args.round);
        if decision.kept {
            lines.push(format!("kept {name}"));
        } else {
            write_atomic(&dir.join(&name), &decision.text)?;
            lines.push(format!("wrote {name}"));
        }
    }
    let text = timeline::Decided {
        round: args.round,
        finding: args.finding,
        why: why.to_owned(),
    }
    .to_string();
    timeline::check(2, "decided", &text)?;
    let log = fs::read_to_string(dir.join("log.md")).unwrap_or_default();
    if logged(&log, &text) {
        lines.push("logged already".to_owned());
    } else {
        run.log(&step, &waiting::log_line(&utc_now(), "decided", &text))?;
        lines.push(format!("logged decided {text}"));
    }
    let content = read_file(&dir.join(&name))?;
    let last_fix = if after {
        "the last fix after the check after agreement"
    } else {
        "the panel's last fix"
    };
    let comment = format!(
        "Step {step}: finding {} of round {} was decided by the step's owner alone, after {last_fix}: {why}",
        args.finding, args.round
    );
    let posted = with_forge(&run.epic(), async |forge, _| {
        let to = establish(forge, &run, &step, &pr, Some(args.round)).await?;
        Ok(match post(forge, &to, &name, content, &comment).await {
            Ok(posted) => Ok(posted),
            Err(Unposted::Pending(question)) => Err(format!("pending {pr} {name} {question}")),
            Err(Unposted::Failed(why)) => return Err(why),
        })
    })?;
    match posted {
        Ok(posted) => lines.extend(posted),
        Err(pending) => {
            lines.push(pending);
            return Ok(Outcome::with_code(lines, UNCONFIRMED_EXIT));
        }
    }
    lines.push(format!("decided {} {}", args.round, args.finding));
    Ok(Outcome::ok(lines))
}
