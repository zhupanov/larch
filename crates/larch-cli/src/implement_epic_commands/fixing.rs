//! Protocol 2's fixer past the fixer limit (#9175): the checks
//! `brief --role fixer` makes, the owner's `await-file` wait for the fixer's
//! hand-back file, and `fixer-check`, which names the fixer's answers the
//! round's answers.

use super::{
    AwaitFileArgs, FixerCheckArgs, Outcome, Run, Verb,
    binding::Pace,
    cleaning::{self, CLONES},
    file_names, named_step, read_file,
    replying::modified,
    steps::settle_files,
    watching::{find_transcripts, first_context_line, fixers_ended},
};
use larch_core::implement_epic::{
    answers, brief, caps,
    handback::fixer,
    settings::Settings,
    table::one_line,
    timeline::{self, Tier},
    utc_now,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The most `<step> fix <n>` briefs a round may have: a first fixer and one
/// that replaces it.
const FIXERS_A_ROUND: u32 = 2;

/// Protocol 2's checks before a fixer's brief for round `number`, and the
/// file to write it to: `brief-fix-<n>.md`, then `brief-fix-<n>-2.md` for the
/// one fixer that may replace a failed one. A `template` naming
/// `{{attempt}}` gets the brief's attempt, 1 or 2, in `values`: the fixer
/// names it in its `clone failed` report (#9444).
///
/// # Errors
/// Refuses no `--number`, an owner whose newest context reading since its
/// `own` line is not past the fixer limit, a missing or faulty decisions
/// file, and a third fixer of the round.
pub(super) fn fixer_brief(
    (dir, names): (&Path, &[String]),
    number: Option<u32>,
    template: &str,
    values: &mut BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let number = number.ok_or("a protocol-2 fixer's brief needs --number <round>")?;
    let log = fs::read_to_string(dir.join("log.md")).unwrap_or_default();
    match brief::reading_since_owner(&log) {
        Some(Tier::Fixer | Tier::HandBack) => {}
        Some(Tier::GoOn) => {
            return Err(
                "a fixer starts only past the fixer limit: the owner's newest context reading says go-on; make the round's fixes yourself"
                    .to_owned(),
            );
        }
        None => {
            return Err(
                "a fixer starts only past the fixer limit: the owner has logged no context reading since its own line; read it with context --step"
                    .to_owned(),
            );
        }
    }
    let decisions_path = dir.join(format!("decisions-{number}.md"));
    if !decisions_path.exists() {
        return Err(format!(
            "{} is missing: write the round's decisions first, empty for none",
            decisions_path.display()
        ));
    }
    let decisions = read_file(&decisions_path)?;
    let findings = read_file(&dir.join(format!("findings-{number}.md")))?;
    let later = answers::later_numbers(&decisions, true);
    let panel = caps::panel_later_faults(&settle_files(dir)?, number, &later, "decision");
    let mut faults = answers::check_decisions(&decisions, &findings)
        .err()
        .unwrap_or_default();
    faults.extend(panel);
    if !faults.is_empty() {
        return Err(format!(
            "{}: {}",
            decisions_path.display(),
            faults.join("; ")
        ));
    }
    let first = format!("brief-fix-{number}.md");
    let taken = (1..=FIXERS_A_ROUND)
        .filter(|k| names.contains(&brief_name(number, *k, &first)))
        .count();
    let taken = u32::try_from(taken).unwrap_or(u32::MAX);
    if taken >= FIXERS_A_ROUND {
        return Err(format!(
            "round {number} has had {FIXERS_A_ROUND} fixers: no third fixer starts; correct a refused answers file yourself, from the fixer's hand-back and the branches' git log"
        ));
    }
    if template.contains("{{attempt}}") {
        values.insert("attempt".to_owned(), (taken + 1).to_string());
    }
    Ok(dir.join(brief_name(number, taken + 1, &first)))
}

/// The `k`th fixer brief of round `number`.
fn brief_name(number: u32, k: u32, first: &str) -> String {
    if k == 1 {
        first.to_owned()
    } else {
        format!("brief-fix-{number}-{k}.md")
    }
}

/// Whether a clone directory is one `brief` made for a fixer, `fix-<k>`.
pub(super) fn is_fixer_clone(clone: &Path) -> bool {
    clone
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("fix-"))
}

/// The clones of the step directory's fixers whose hand-back was taken in:
/// the `clones/fix-<k>` each fixer brief of a round names, for a round that
/// has its answers and whose `fixer-<n>.md` was written after that brief. A
/// brief carried from an earlier session names that session's clone.
pub(super) fn ended_clones(dir: &Path) -> Vec<PathBuf> {
    let place = format!("{}/{CLONES}/fix-", dir.display());
    let mut clones = Vec::new();
    for name in file_names(dir) {
        let Some(round) = fixer::file_round(&name) else {
            continue;
        };
        if !dir.join(format!("answers-{round}.md")).exists() {
            continue;
        }
        let written = modified(&dir.join(&name));
        let first = format!("brief-fix-{round}.md");
        for k in 1..=FIXERS_A_ROUND {
            let path = dir.join(brief_name(round, k, &first));
            if modified(&path).is_none_or(|brief| written.is_none_or(|written| brief >= written)) {
                continue;
            }
            let brief = fs::read_to_string(&path).unwrap_or_default();
            for after in brief.split(&place).skip(1) {
                let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
                clones.push(dir.join(CLONES).join(format!("fix-{digits}")));
            }
        }
    }
    clones
}

/// The round of a fixer's hand-back file `--file` names in the step
/// directory `dir`.
///
/// # Errors
/// Refuses a file outside `dir` or not named `fixer-<n>.md`.
fn fixer_file(dir: &Path, file: &Path) -> Result<u32, String> {
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let round = fixer::file_round(name)
        .ok_or_else(|| format!("{} is not named fixer-<n>.md", file.display()))?;
    let parent = file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .and_then(|parent| fs::canonicalize(parent).ok());
    if parent.as_deref() != Some(dir) {
        return Err(format!(
            "{} is not in the step directory {}",
            file.display(),
            dir.display()
        ));
    }
    Ok(round)
}

pub fn await_file(args: &AwaitFileArgs) -> Verb {
    let settings = Run::settings()?;
    let runtime =
        larch_adapters::runtime::LarchRuntime::new().map_err(|error| error.to_string())?;
    runtime.block_on(await_file_paced(args, &Pace::real(), &settings, || {}))
}

/// `await-file` on `pace`, calling `tick` after each sleep (a test moves the
/// file onto its name there). Absent, the file fails the fixer once
/// `--ended` says its call ended, or once the run's transcript shows as many
/// ended fixers of the run's own lineage described as the round's fixer as
/// the round has fixer briefs, and none of them running (#9444). A `--ended`
/// for an attempt already handled, an earlier one than the round's newest
/// brief or one whose end is logged, is ignored, and the wait goes on. With
/// the transcript unread, the wait ends `await: end unread: <why>`, logged
/// once as a note, in place of `await: running`.
///
/// # Errors
/// Refuses a protocol-1 run, a file `fixer_file` refuses and an attempt the
/// round has no brief for; names a file that could not be read or a log
/// that could not be written.
pub(super) async fn await_file_paced(
    args: &AwaitFileArgs,
    pace: &Pace,
    settings: &Settings,
    mut tick: impl FnMut(),
) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("await-file is protocol 2's".to_owned());
    }
    let dir = run.step_dir(&args.step)?;
    let round = fixer_file(&dir, &args.file)?;
    let path = dir.join(format!("fixer-{round}.md"));
    let mut lines: Vec<String> = first_context_line(
        &run,
        &args.step,
        args.transcripts.as_deref(),
        &dir.join(format!("fixer-{round}.md.context")),
    )?
    .into_iter()
    .collect();
    // Each fixer brief of the round is a fixer to see ended, so a successor
    // not listed yet beside its ended predecessor is not read as ended.
    let first = format!("brief-fix-{round}.md");
    let briefs = (1..=FIXERS_A_ROUND)
        .filter(|k| dir.join(brief_name(round, *k, &first)).exists())
        .count()
        .max(1);
    let newest = u32::try_from(briefs).unwrap_or(FIXERS_A_ROUND);
    let logged = |phase: &str, text: &str| {
        fs::read_to_string(dir.join("log.md"))
            .unwrap_or_default()
            .contains(&format!(" {phase}: {text}\n"))
    };
    let ended_text = format!("fix {round} attempt {newest}: ended with no file");
    // A relayed end names its attempt: a report for one already handled
    // ends no successor (#9444).
    let mut told = args.ended;
    if args.ended {
        let attempt = args.attempt.unwrap_or(newest);
        if attempt > newest {
            return Err(format!(
                "round {round} has no fixer attempt {attempt}: it has {newest} fixer brief(s)"
            ));
        }
        if attempt < newest
            || logged(
                "handback",
                &format!("fix {round} attempt {attempt}: ended with no file"),
            )
        {
            lines.push(format!(
                "await: fix {round} attempt {attempt}: handled already"
            ));
            told = false;
        }
    }
    let session = find_transcripts(&run, args.transcripts.as_deref(), "");
    let number = run.session().0;
    let fixer = brief::description(&args.step, brief::Role::Fixer, round);
    let start = pace.now();
    loop {
        // Read before the file: a fixer moves its file onto its name before
        // it ends, so a fixer read as ended has left its file, if any.
        let seen = if told {
            Ok(true)
        } else {
            session
                .as_ref()
                .map_err(String::clone)
                .and_then(|session| fixers_ended(session, number, &args.step, &fixer, briefs))
        };
        match fs::read_to_string(&path) {
            Ok(text) => {
                lines.extend(text.lines().map(str::to_owned));
                lines.push("await: exit 0".to_owned());
                return Ok(Outcome::ok(lines));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
        if seen == Ok(true) {
            if !logged("handback", &ended_text) {
                run.log(
                    &args.step,
                    &timeline::line(&utc_now(), "handback", &ended_text),
                )?;
            }
            lines.push(format!("await: {ended_text}"));
            return Ok(Outcome::with_code(lines, 1));
        }
        if pace.now() - start >= i64::try_from(settings.await_seconds).unwrap_or(150) {
            let Err(why) = seen else {
                lines.push("await: running".to_owned());
                return Ok(Outcome::ok(lines));
            };
            // The end unread is surfaced, never read as a fixer running.
            let text = format!("fix {round}: end unread: {}", one_line(&why));
            if !logged("note", &text) {
                run.log(&args.step, &timeline::line(&utc_now(), "note", &text))?;
            }
            lines.push(format!("await: end unread: {}", one_line(&why)));
            return Ok(Outcome::ok(lines));
        }
        pace.sleep(settings.await_poll).await;
        tick();
    }
}

/// `fixer-check`: check `fixer-<n>.md` and the fixer's answers, then name
/// them the round's answers and free the build output of the step's ended
/// fixers.
///
/// # Errors
/// Refuses a protocol-1 run and an unknown step; names a file that could not
/// be read, renamed, or logged to. A fault of the fixer's files is no error:
/// it prints every fault and exits 1.
pub fn fixer_check(args: &FixerCheckArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("fixer-check is protocol 2's".to_owned());
    }
    let table = run.table()?;
    let step = named_step(&table, &args.step)?;
    let dir = run.step_dir(&args.step)?;
    let round = args.round;
    let refuse = |faults: Vec<String>| Ok(Outcome::with_code(faults, 1));
    let name = format!("fixer-{round}.md");
    let path = dir.join(&name);
    if !path.exists() {
        return refuse(vec![format!("{} does not exist", path.display())]);
    }
    let handback = match fixer::parse(&read_file(&path)?) {
        Ok(handback) => handback,
        Err(why) => return refuse(vec![format!("{name}: {why}")]),
    };
    if handback.round != round {
        return refuse(vec![format!(
            "{name}: its round is {}, not {round}",
            handback.round
        )]);
    }
    // A new step's PRs are its owner's until the state records them.
    let prs = if step.mr.is_empty() {
        &args.prs
    } else {
        &step.mr
    };
    if handback.heads.len() != prs.len() {
        return refuse(vec![format!(
            "{name}: it gives {} heads for the step's {} PRs",
            handback.heads.len(),
            prs.len()
        )]);
    }
    let candidate_name = format!("candidate-answers-{round}.md");
    let candidate = dir.join(&candidate_name);
    let given = Path::new(&handback.answers);
    let given_dir = given
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok());
    if given.file_name().and_then(|name| name.to_str()) != Some(candidate_name.as_str())
        || given_dir.as_deref() != Some(dir.as_path())
    {
        return refuse(vec![format!(
            "{name}: its answers are {}, not {}",
            handback.answers,
            candidate.display()
        )]);
    }
    let answers_path = dir.join(format!("answers-{round}.md"));
    let (text, renamed) = if candidate.exists() {
        (read_file(&candidate)?, false)
    } else if answers_path.exists() {
        (read_file(&answers_path)?, true)
    } else {
        return refuse(vec![format!("{} does not exist", candidate.display())]);
    };
    let mut missing = Vec::new();
    let mut read = |file: String| {
        let path = dir.join(&file);
        if path.exists() {
            read_file(&path).map(Some)
        } else {
            missing.push(format!("{} does not exist", path.display()));
            Ok(None)
        }
    };
    let findings = read(format!("findings-{round}.md"))?;
    let decisions = read(format!("decisions-{round}.md"))?;
    if !missing.is_empty() {
        return refuse(missing);
    }
    if let Err(faults) = answers::check(
        &text,
        handback.counts,
        findings.as_deref(),
        decisions.as_deref(),
    ) {
        return refuse(faults);
    }
    if !renamed {
        if answers_path.exists() && read_file(&answers_path)? != text {
            return refuse(vec![format!(
                "{} is there with other content",
                answers_path.display()
            )]);
        }
        fs::rename(&candidate, &answers_path)
            .map_err(|error| format!("{}: {error}", candidate.display()))?;
    }
    log_once(&run, &args.step, &dir, &handback.log_text())?;
    let mut lines = vec![
        format!("answers {}", answers_path.display()),
        format!("heads {}", handback.heads_text()),
    ];
    lines.extend(cleaning::free_fixers(&run, &args.step)?);
    Ok(Outcome::ok(lines))
}

/// Append the `handback` line `text` to the step's log unless it is there.
fn log_once(run: &Run, step: &str, dir: &Path, text: &str) -> Result<(), String> {
    let log = fs::read_to_string(dir.join("log.md")).unwrap_or_default();
    let tail = format!(" handback: {text}");
    if log.lines().any(|line| line.ends_with(&tail)) {
        return Ok(());
    }
    run.log(step, &timeline::line(&utc_now(), "handback", text))
}
