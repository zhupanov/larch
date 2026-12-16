//! Work the operator orders outside steps, under protocol 2 (#9184): its
//! agents' briefs, the checkpoint each further call or agent waits for, and
//! the tally of its panel's rounds. `review-cli --work` makes the calls.

use super::{BriefArgs, Outcome, Run, Verb, WorkRoundArgs, locks, read_file, write_atomic};
use larch_core::implement_epic::{
    brief,
    cost::{
        AgentRow,
        cli::{USAGE_FILE, UsageRow, parse_usage},
    },
    landing::lock_pid,
    panel_pins::Cli,
    table::{WaitingKind, WaitingRow},
    work::{self, Position, Rule},
};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The question row `qref` names in the run's waiting list.
///
/// # Errors
/// Refuses a `qref` that is no question's ref or no question of the list.
pub(super) fn question(run: &Run, qref: &str) -> Result<WaitingRow, String> {
    if !work::is_qref(qref) {
        return Err(format!("--work `{qref}` is no question's ref (q<n>)"));
    }
    run.waiting()?
        .into_iter()
        .find(|row| row.kind == WaitingKind::Question && row.reference == qref)
        .ok_or_else(|| format!("--work {qref}: the run's waiting list has no question {qref}"))
}

/// The rows of a work's `cli-usage.tsv`; none without the file.
///
/// # Errors
/// Names a file that cannot be read or parsed.
pub(super) fn usage_rows(dir: &Path) -> Result<Vec<UsageRow>, String> {
    let path = dir.join(USAGE_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => parse_usage(&path.display().to_string(), &text),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// A call's hold on its work, its `calling` file: taken before the call
/// stages, given back once its usage row or its `unrecorded-calls` line is
/// written. Left behind by a call that ended otherwise, it keeps the work
/// from any further call or agent, and the checkpoint reads it as a call
/// unpriced.
pub(super) struct Calling {
    path: PathBuf,
    line: String,
}

impl Calling {
    /// Take the work's hold for one call, never past another's.
    ///
    /// # Errors
    /// Another call holds it, or the file could not be written.
    pub(super) fn take(dir: &Path, line: &str) -> Result<Self, String> {
        let path = dir.join(work::CALLING_FILE);
        let line = format!("{} {line}\n", std::process::id());
        if !locks::create(&path, &line)? {
            return Err(under_way(&fs::read_to_string(&path).unwrap_or_default()));
        }
        Ok(Self { path, line })
    }

    /// Give the hold back.
    pub(super) fn release(&self) {
        locks::unlock(&self.path, &self.line);
    }
}

fn under_way(line: &str) -> String {
    format!(
        "a call of the work is under way or ended with no usage row (calling: {}); no further call or agent starts until its row is written and a checkpoint prices it",
        line.trim()
    )
}

/// A call's `calling` line whose process is gone: the call ended with
/// neither its usage row nor its `unrecorded-calls` line.
#[must_use]
pub(super) fn left_calling(dir: &Path) -> Option<String> {
    let held = fs::read_to_string(dir.join(work::CALLING_FILE)).ok()?;
    let gone = !lock_pid(&held).is_some_and(locks::alive);
    gone.then(|| held.trim().to_owned())
}

/// Refuse a further call or agent of the work until every paid call is
/// priced: while a call holds the work, while a call has no usage row, or
/// while the last checkpoint has not priced every row of its
/// `cli-usage.tsv`.
///
/// # Errors
/// Says what is unpriced and that `checkpoint` runs first.
pub(super) fn priced_first(run: &Run, dir: &Path) -> Result<(), String> {
    if let Ok(line) = fs::read_to_string(dir.join(work::CALLING_FILE)) {
        return Err(under_way(&line));
    }
    priced(run, dir)
}

/// [`priced_first`] past the hold, for the call that holds it.
///
/// # Errors
/// As [`priced_first`].
pub(super) fn priced(run: &Run, dir: &Path) -> Result<(), String> {
    if let Ok(text) = fs::read_to_string(dir.join(work::UNRECORDED_FILE))
        && let Some(line) = text.lines().find(|line| !line.trim().is_empty())
    {
        return Err(format!(
            "unpriced: a call of the work has no usage row ({line}); no further call or agent starts"
        ));
    }
    let rows = usage_rows(dir)?.len();
    let priced = fs::read_to_string(dir.join(work::PRICED_FILE))
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if rows > priced {
        return Err(format!(
            "{} of the work's {rows} usage rows not priced yet: run `checkpoint --run {}` before any further call or agent",
            rows - priced,
            run.dir.display()
        ));
    }
    Ok(())
}

/// Keep, in each work's directory, how many of its usage rows a
/// checkpoint priced: its `cli:` rows among `rows`. A count not written
/// leaves the work refusing its next call, never the reverse.
pub(super) fn mark_priced(run: &Run, rows: &[AgentRow]) {
    for key in run.work_keys() {
        let count = rows
            .iter()
            .filter(|row| row.cli_key.is_some() && row.item == key)
            .count();
        let _ = write_atomic(
            &run.dir.join("steps").join(&key).join(work::PRICED_FILE),
            &format!("{count}\n"),
        );
    }
}

/// Refuse the options only a step's brief takes.
fn refuse_step_options(args: &BriefArgs) -> Result<(), String> {
    for (given, name) in [
        (args.why.is_some(), "--why"),
        (args.findings_file.is_some(), "--findings-file"),
        (args.size.is_some(), "--size"),
        (args.reviewer.is_some(), "--reviewer"),
    ] {
        if given {
            return Err(format!("{name} is a step's, not the work's"));
        }
    }
    Ok(())
}

/// `brief --work <qref>`: a work agent's brief, written to
/// `steps/@<qref>/<role>-brief[-<n>].md`, and its Agent line.
///
/// # Errors
/// Refuses protocol 1, `--step` beside it, a `qref` that is no question of
/// the waiting list, a role a step takes, a role a step of the question's
/// name gives its own agent, the step-only options, a work with
/// a call unpriced, a successor whose predecessor left no file, and a
/// template that leaves a value or a successor's line unused.
pub fn brief(run: &Run, args: &BriefArgs, qref: &str, root: Option<&str>) -> Verb {
    if run.protocol()? != 2 {
        return Err(
            "brief --work is protocol 2's: under protocol 1 a brief names its step".to_owned(),
        );
    }
    if !args.step.is_empty() {
        return Err("brief --work is refused with --step: give one of them".to_owned());
    }
    refuse_step_options(args)?;
    let row = question(run, qref)?;
    work::check_role(&args.role)?;
    // A step named like the question describes its own agents so too.
    if work::is_step_agent(qref, &args.role, &super::watching::step_names(run)?) {
        return Err(format!(
            "--role `{}`: step {qref}'s own agent is described `{}` too; give the work another role",
            args.role,
            work::description(qref, &args.role, 1)
        ));
    }
    let root = root.ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    let number = args.number.unwrap_or(1);
    if number == 0 {
        return Err("--number 0 is no agent's number".to_owned());
    }
    let dir = run.work_dir(qref)?;
    priced_first(run, &dir)?;
    let template = brief::fill_root(&read_file(&args.template)?, root)?;
    if number > 1 {
        let left = dir.join(work::left_name(&args.role, number - 1));
        if !left.is_file() {
            return Err(format!(
                "a successor goes on from its predecessor's file of what is left, and {} is not there",
                left.display()
            ));
        }
        if !template.contains("{{predecessor_line}}") {
            return Err(
                "a successor's template has no `{{predecessor_line}}` to name its predecessor's files"
                    .to_owned(),
            );
        }
    }
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for text in &args.values {
        let (key, value) = super::steps::pair(text)?;
        values.insert(key, value);
    }
    if let Some(path) = &args.context_file {
        if !template.contains("{{context}}") {
            return Err(
                "brief --context-file: the template has no `{{context}}` to hold it".to_owned(),
            );
        }
        values.insert("context".to_owned(), read_file(path)?);
    }
    let description = work::description(qref, &args.role, number);
    let shown = dir.display().to_string();
    let builtins = [
        ("work", qref.to_owned()),
        ("work_key", work::key(qref)),
        ("question", row.why),
        ("role", args.role.clone()),
        ("description", description.clone()),
        ("epic", run.epic()),
        ("run", run.dir.display().to_string()),
        ("work_dir", shown.clone()),
        (
            "handback_file",
            dir.join(work::handback_name(&args.role, number))
                .display()
                .to_string(),
        ),
        (
            "left_file",
            dir.join(work::left_name(&args.role, number))
                .display()
                .to_string(),
        ),
        (
            "predecessor_line",
            work::predecessor_line(qref, &args.role, number, &shown),
        ),
    ];
    for (key, value) in builtins {
        if template.contains(&format!("{{{{{key}}}}}")) {
            values.entry(key.to_owned()).or_insert(value);
        }
    }
    let filled = brief::fill(&template, &values, &["context"])?;
    let path = dir.join(work::brief_name(&args.role, number));
    write_atomic(&path, &filled)?;
    let lines = super::steps::brief_lines(&path, &description, true);
    Ok(Outcome::ok(lines))
}

/// A reviewer's position in a round: its answer file's, else out when its
/// retry failed. A stopped retry is the session's stop, not the reviewer's
/// failure: it is run again.
///
/// # Errors
/// Names an answer file out of form, and a reviewer that has not answered
/// and whose retry has not failed.
fn position(dir: &Path, round: u32, cli: Cli, rows: &[UsageRow]) -> Result<Position, String> {
    let name = work::answer_name(round, cli.as_str());
    match fs::read_to_string(dir.join(&name)) {
        Ok(text) => return work::parse_file(&text).map_err(|why| format!("{name}: {why}")),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{name}: {error}")),
    }
    let retry = |status: &str| {
        rows.iter().any(|row| {
            row.reviewer == cli
                && row.round == round.to_string()
                && row.attempt == "2"
                && row.status == status
        })
    };
    if retry("failed") {
        Ok(Position::Out)
    } else if retry("stopped") {
        Err(format!(
            "{} has not answered round {round}: its retry stopped; run attempt 2 again",
            cli.as_str()
        ))
    } else {
        Err(format!(
            "{} has not answered round {round}: {name} is not there and its retry has not failed",
            cli.as_str()
        ))
    }
}

/// `work-round`: tally one round of a work's panel.
///
/// # Errors
/// Refuses protocol 1, a `qref` that is no question of the waiting list, a
/// round past the cap, an unknown rule or reviewer, and a reviewer that has
/// not answered.
pub fn work_round(args: &WorkRoundArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("work-round is protocol 2's".to_owned());
    }
    question(&run, &args.work)?;
    let dir = run.work_dir(&args.work)?;
    if let Ok(result) = fs::read_to_string(dir.join(work::RESULT_FILE)) {
        return Ok(Outcome::ok(vec![format!("ended {}", result.trim())]));
    }
    if args.round == 0 || args.round > work::ROUND_CAP {
        return Err(format!(
            "--round {}: the work runs rounds 1 to {}",
            args.round,
            work::ROUND_CAP
        ));
    }
    let rule = Rule::parse(&args.rule).ok_or_else(|| {
        format!(
            "--rule `{}` is none of all, all-but-one, majority",
            args.rule
        )
    })?;
    let mut clis = Vec::new();
    for name in args.reviewers.split(',').map(str::trim) {
        let cli = Cli::parse(name).ok_or_else(|| {
            format!("--reviewers `{name}` names no CLI (codex, cursor, opus, fable)")
        })?;
        if clis.contains(&cli) {
            return Err(format!("--reviewers names {name} twice"));
        }
        clis.push(cli);
    }
    let rows = usage_rows(&dir)?;
    let mut positions = Vec::new();
    let mut lines = Vec::new();
    for cli in clis {
        let position = position(&dir, args.round, cli, &rows)?;
        lines.push(match &position {
            Position::Agreed => format!("answer {} agreed", cli.as_str()),
            Position::Open(points) => format!("answer {} open {}", cli.as_str(), points.len()),
            Position::Out => format!("answer {} out", cli.as_str()),
        });
        positions.push((cli.as_str().to_owned(), position));
    }
    let only: Vec<Position> = positions
        .iter()
        .map(|(_, position)| position.clone())
        .collect();
    let result = if work::agreed(rule, &only) {
        format!("agreed {}", args.round)
    } else if args.round < work::ROUND_CAP {
        lines.push(format!("open {} next {}", args.round, args.round + 1));
        return Ok(Outcome::ok(lines));
    } else if args.cap_rule {
        format!("capped {} operator", args.round)
    } else {
        let key = work::key(&args.work);
        let why = work::cap_question(&key, args.round, &positions);
        // A question this cap added already, its result unwritten, is kept.
        let there = run
            .waiting()?
            .into_iter()
            .find(|row| row.kind == WaitingKind::Question && row.why == why)
            .map(|row| row.reference);
        let reference = match there {
            Some(reference) => reference,
            None => super::waitlist::add_row(&run, WaitingKind::Question, "", &[], &why)?.reference,
        };
        format!("capped {} question {reference}", args.round)
    };
    write_atomic(&dir.join(work::RESULT_FILE), &format!("{result}\n"))?;
    lines.push(result);
    Ok(Outcome::ok(lines))
}
