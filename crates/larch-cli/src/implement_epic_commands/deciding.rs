//! `decide` (#9189): under protocol 2, a finding the panel kept whose last
//! fix is still short, or a blocking finding of the check after agreement
//! (#9190) whose unchecked last fix is short, is decided by the step's
//! owner alone, on record. The
//! decision goes into `decided-<q>.md`, posted as a round file, a comment
//! on the step's first PR, and the step's log.

use super::{
    DecideArgs, Outcome, Verb,
    binding::{is_gitlab, with_forge},
    bindings, read_file,
    round_files::{RoundLock, comments_of, counting, run_account},
    steps::{settle_files, step_of},
    write_atomic,
};
use larch_core::implement_epic::{
    caps, rounds, settings::round_lock_seconds_setting, table::reference_parts, timeline, utc_now,
    waiting,
};
use std::fs;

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
    let mut lines = Vec::new();
    let after;
    {
        let _lock = RoundLock::take(&dir, &format!("decide of {step}"), seconds)?;
        let mut files = settle_files(&dir)?;
        match fs::read_to_string(dir.join(&name)) {
            Ok(text) => {
                files.insert(name.clone(), text);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", dir.join(&name).display())),
        }
        let decision = caps::decide(&files, args.round, args.finding, why)?;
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
        let mut posted = Vec::new();
        if counting(forge, &step, &pr, &name).await?.as_deref() == Some(content.as_str()) {
            posted.push(format!("there {pr} {name}"));
        } else {
            let body = rounds::compose_protocol_two_comment(
                &step,
                &name,
                &rounds::describe(&name),
                &content,
            )?;
            forge
                .post_comment(&pr, &body)
                .await
                .map_err(|error| error.to_string())?;
            posted.push(format!("posted {pr} {name}"));
        }
        let account = run_account(forge).await?;
        let there = comments_of(forge, std::slice::from_ref(&pr))
            .await?
            .iter()
            .any(|seen| seen.author == account && seen.body == comment);
        if there {
            posted.push(format!("commented {pr} there already"));
        } else {
            forge
                .post_comment(&pr, &comment)
                .await
                .map_err(|error| error.to_string())?;
            posted.push(format!("commented {pr}"));
        }
        Ok(posted)
    })?;
    lines.extend(posted);
    lines.push(format!("decided {} {}", args.round, args.finding));
    Ok(Outcome::ok(lines))
}
