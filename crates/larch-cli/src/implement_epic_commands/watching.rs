//! The watcher (section 13), context measurement (section 15), and pricing
//! with the tripwire (section 16), all read from Claude Code transcripts.

use super::{ContextArgs, Outcome, PriceArgs, Run, Verb, WatchArgs, binding::Pace};
use larch_core::implement_epic::{
    cost::{
        AgentFile, AgentRow, Pricing, TripInputs, measure, price_agents, prices::PriceTable,
        session_rows, tripwire,
    },
    settings::Settings,
    table::{StepKind, parse_list},
    watch::{Event, Owner, look},
};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Exit codes of the watcher and pricing.
pub const EXIT_TRIPWIRE: u8 = 3;
pub const EXIT_UNPRICED: u8 = 4;
pub const EXIT_LATE: u8 = 5;

fn mtime(path: &Path) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    i64::try_from(modified.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
}

/// The Claude Code project key of a working directory.
#[must_use]
pub fn project_key(cwd: &Path) -> String {
    cwd.display()
        .to_string()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect()
}

fn description_of(meta: &Path) -> (String, Option<String>) {
    let value: Value = fs::read_to_string(meta)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    (text("description").unwrap_or_default(), text("toolUseId"))
}

/// Find the session directory whose `subagents/` holds an agent described
/// `description`: the given one, or the newest under the current project.
///
/// # Errors
/// Fails when no transcripts can be found.
pub fn find_transcripts(given: Option<&Path>, description: &str) -> Result<PathBuf, String> {
    if let Some(dir) = given {
        return Ok(dir.to_path_buf());
    }
    let home = env::var("HOME").map_err(|_| "HOME is unset".to_owned())?;
    let cwd = env::current_dir().map_err(|error| error.to_string())?;
    let project = Path::new(&home)
        .join(".claude/projects")
        .join(project_key(&cwd));
    let mut best: Option<(i64, PathBuf)> = None;
    for entry in fs::read_dir(&project)
        .map_err(|error| format!("{}: {error}", project.display()))?
        .flatten()
    {
        let subagents = entry.path().join("subagents");
        let Ok(agents) = fs::read_dir(&subagents) else {
            continue;
        };
        let matches = agents.flatten().any(|agent| {
            let path = agent.path();
            path.extension().is_some_and(|ext| ext == "json")
                && description_of(&path).0 == description
        });
        let time = mtime(&subagents).unwrap_or(0);
        if matches && best.as_ref().is_none_or(|(best, _)| time > *best) {
            best = Some((time, entry.path()));
        }
    }
    best.map(|(_, path)| path)
        .ok_or_else(|| format!("no transcripts hold an agent described `{description}`"))
}

/// Read every agent's files under a session directory, plus the main
/// transcript as the loop driver (`id` `loop`).
#[must_use]
pub fn agent_files(dir: &Path) -> Vec<AgentFile> {
    let mut files = Vec::new();
    let main = dir.with_extension("jsonl");
    if let Ok(transcript) = fs::read_to_string(&main) {
        files.push(AgentFile {
            id: "loop".to_owned(),
            description: "loop driver".to_owned(),
            tool_use: None,
            transcript,
        });
    }
    let Ok(entries) = fs::read_dir(dir.join("subagents")) else {
        return files;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
    {
        let id = path
            .file_stem()
            .map_or_default(|stem| stem.to_string_lossy().into_owned());
        let (description, tool_use) = description_of(&path.with_extension("meta.json"));
        let transcript = fs::read_to_string(path).unwrap_or_default();
        files.push(AgentFile {
            id,
            description,
            tool_use,
            transcript,
        });
    }
    files
}

/// The prices file: `PRICES` when set, else the shipped one.
///
/// # Errors
/// Names a file that cannot be read, or every fault of one that does not parse.
pub fn price_table(settings: &Settings) -> Result<PriceTable, String> {
    match &settings.prices {
        None => PriceTable::shipped().map_err(|why| format!("the shipped prices.tsv: {why}")),
        Some(path) => {
            let text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
            PriceTable::parse(&text).map_err(|why| format!("{path}: {why}"))
        }
    }
}

/// The prices the run's protocol uses, read once per command: protocol 1
/// the compiled-in table, protocol 2 the prices file.
///
/// # Errors
/// Fails when the run's protocol or its prices file cannot be read.
pub fn pricing(run: &Run, settings: &Settings) -> Result<Pricing, String> {
    if run.protocol()? == 2 {
        price_table(settings).map(Pricing::Table)
    } else {
        Ok(Pricing::Compiled)
    }
}

/// Price the session's agents and the loop driver.
///
/// # Errors
/// Fails on an unpriced model or a non-standard tier.
pub fn session_costs(
    run: &Run,
    transcripts: Option<&Path>,
    pricing: &Pricing,
) -> Result<(Vec<AgentRow>, Option<AgentRow>), String> {
    let (session, _) = run.session();
    let dir = find_transcripts(transcripts, &format!("session {session}"))?;
    let rows = price_agents(&agent_files(&dir), pricing)?;
    let driver = rows.iter().find(|row| row.id == "loop").cloned();
    Ok((session_rows(&rows, session), driver))
}

/// The tripwire inputs of this session.
#[must_use]
pub fn trip_inputs(run: &Run) -> TripInputs {
    let table = run.table().unwrap_or_default();
    let excluded = table
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Reformat)
        .map(|step| step.name.clone())
        .collect();
    let targets: u64 = table
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Skill)
        .filter_map(|step| {
            fs::read_to_string(run.dir.join("steps").join(&step.name).join("targets")).ok()
        })
        .filter_map(|text| text.trim().parse::<u64>().ok())
        .sum();
    TripInputs {
        started: parse_list(&run.read("started")),
        finished: parse_list(&run.read("finished")),
        skill_targets: targets,
        excluded,
    }
}

/// Price the session and check the tripwire: the lines and whether it tripped.
///
/// # Errors
/// Fails when the session cannot be priced.
pub fn price_session(
    run: &Run,
    transcripts: Option<&Path>,
    settings: &Settings,
    pricing: &Pricing,
) -> Result<(Vec<String>, bool), String> {
    let (rows, _) = session_costs(run, transcripts, pricing)?;
    let trip = tripwire(
        &rows,
        &trip_inputs(run),
        settings.tripwire_cents,
        settings.tripwire_steps,
    );
    Ok((trip.lines, trip.tripped))
}

pub fn price(args: &PriceArgs) -> Verb {
    let settings = Run::settings()?;
    if args.date {
        let table = price_table(&settings)?;
        return Ok(Outcome::ok(vec![table.read_date().to_owned()]));
    }
    let run = Run::open(args.run.as_deref().ok_or("--run is required")?)?;
    let priced = pricing(&run, &settings)
        .and_then(|pricing| price_session(&run, args.transcripts.as_deref(), &settings, &pricing));
    match priced {
        Ok((lines, tripped)) => Ok(Outcome::with_code(
            lines,
            if tripped { EXIT_TRIPWIRE } else { 0 },
        )),
        Err(why) => Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
    }
}

pub fn context(args: &ContextArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let settings = Run::settings()?;
    let limit = if args.driver {
        settings.driver_context
    } else {
        settings.context
    };
    let dir = find_transcripts(args.transcripts.as_deref(), &args.description)?;
    let rows = price_agents(&agent_files(&dir), &pricing(&run, &settings)?)?;
    let line = measure(&rows, &args.description, limit)
        .ok_or_else(|| format!("no agent described `{}`", args.description))?;
    if args.driver && line.starts_with("hand-back") {
        run.write("draining", "\n")?;
    }
    Ok(Outcome::ok(vec![line]))
}

/// The newest time of any file in a step directory or one level below it
/// (a `bgjob` directory's status files count as progress), except the
/// deadline and the hand-back.
fn newest_progress(dir: &Path) -> Option<i64> {
    let mut newest = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if matches!(entry.file_name().to_str(), Some("deadline" | "handback.md")) {
            continue;
        }
        let path = entry.path();
        let inner = if path.is_dir() {
            fs::read_dir(&path)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|child| mtime(&child.path()))
                .max()
        } else {
            None
        };
        newest = newest.max(mtime(&path)).max(inner);
    }
    newest
}

/// The owners the watcher looks at: steps on the running list with a deadline.
fn owners(run: &Run) -> Vec<Owner> {
    parse_list(&run.read("running"))
        .into_iter()
        .filter_map(|step| {
            let dir = run.dir.join("steps").join(&step);
            let deadline = dir.join("deadline");
            let text = fs::read_to_string(&deadline).ok()?;
            let mut words = text.split_whitespace();
            let due = words.next()?.parse().ok()?;
            let minutes = words
                .next()
                .and_then(|word| word.parse().ok())
                .unwrap_or(10);
            let newest = newest_progress(&dir);
            let last_log = fs::read_to_string(dir.join("log.md"))
                .unwrap_or_default()
                .lines()
                .last()
                .unwrap_or("-")
                .to_owned();
            Some(Owner {
                step,
                set_at: mtime(&deadline)?,
                due,
                minutes,
                handback: mtime(&dir.join("handback.md")),
                newest,
                last_log,
            })
        })
        .collect()
}

fn renew(run: &Run, renewals: &[(String, i64)]) -> Result<(), String> {
    for (step, due) in renewals {
        let path = run.dir.join("steps").join(step).join("deadline");
        let minutes = fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.split_whitespace().nth(1).map(str::to_owned))
            .unwrap_or_else(|| "10".to_owned());
        super::write_atomic(&path, &format!("{due} {minutes}\n"))?;
    }
    Ok(())
}

/// One watcher wait of at most `AWAIT_SECONDS`.
///
/// # Errors
/// Fails on a file error.
pub async fn watch_once(
    run: &Run,
    pace: &Pace,
    settings: &Settings,
    transcripts: Option<&Path>,
) -> Result<Outcome, String> {
    let start = pace.now();
    let mut priced_at = start;
    let pricing = pricing(run, settings);
    loop {
        let now = pace.now();
        let last_wake = run.read("last-wake").trim().parse().ok();
        let (event, renewals) = look(
            &owners(run),
            now,
            last_wake,
            i64::try_from(settings.wake_seconds).unwrap_or(600),
        );
        renew(run, &renewals)?;
        match event {
            Event::Handback(step) => return Ok(Outcome::ok(vec![format!("handback {step}")])),
            Event::Late(late) => {
                run.write("last-wake", &format!("{now}\n"))?;
                let lines = late
                    .into_iter()
                    .map(|(step, log)| format!("late {step} {log}"))
                    .collect();
                return Ok(Outcome::with_code(lines, EXIT_LATE));
            }
            Event::Waiting => {}
        }
        if now - priced_at >= i64::try_from(settings.watch_seconds).unwrap_or(60) {
            priced_at = now;
            if !run.exists("tripped") {
                let priced = pricing
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|pricing| price_session(run, transcripts, settings, pricing));
                match priced {
                    Ok((lines, true)) => {
                        run.write("tripped", "\n")?;
                        return Ok(Outcome::with_code(lines, EXIT_TRIPWIRE));
                    }
                    Ok(_) => {}
                    Err(why) => {
                        return Ok(Outcome::with_code(
                            vec![format!("unpriced {why}")],
                            EXIT_UNPRICED,
                        ));
                    }
                }
            }
        }
        if now - start >= i64::try_from(settings.await_seconds).unwrap_or(150) {
            return Ok(Outcome::ok(vec!["watch: waiting".to_owned()]));
        }
        pace.sleep(settings.await_poll).await;
    }
}

pub fn watch(args: &WatchArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let settings = Run::settings()?;
    let runtime =
        larch_adapters::runtime::LarchRuntime::new().map_err(|error| error.to_string())?;
    runtime.block_on(watch_once(
        &run,
        &Pace::real(),
        &settings,
        args.transcripts.as_deref(),
    ))
}
