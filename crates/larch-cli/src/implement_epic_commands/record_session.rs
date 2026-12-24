//! `record-session` (#9152): record one session that ended without its last
//! checkpoint from its transcripts, keeping what its last checkpoint
//! already recorded. It writes the session's comments only, never the body.

use super::{
    Outcome, RecordSessionArgs, Run, Verb,
    binding::{normalize_epic, with_forge},
    bindings::read_binding,
    checkpoint::{update_from, write_comments},
    loop_driver::{LoopRow, recorded_late},
    watching::{
        agent_files, check_transcript, cli_costs, price_table, recorded_agents, session_dir_of,
        step_names,
    },
};
use larch_core::implement_epic::{
    bindings::transcript_id,
    blocks::{self, parts},
    cost::{
        AgentFile, AgentRow, Amount, CheckpointLine, Members, Pricing, Skills, StepFigures,
        agent_id, check_note, check_priced, cli::recorded_row, missing_lines, parse_context_line,
        parse_drain, parse_trip_line, prices_read_line, read_agents_in, recorded_late_line,
        render_agents, render_checkpoints, render_drains, render_session, session_members,
        show_cents, transcript_line,
    },
    forge::{Comment, RunForge},
    records::{Costs, gather, is_session_key, parse_costs},
    utc_now,
    version::parse_skill_line,
};
use std::path::{Path, PathBuf};

/// The six step and average columns of the session row, in order.
const FIGURES: [&str; 6] = [
    "steps_finished",
    "average_finished",
    "steps_started",
    "average_started",
    "targets_counted",
    "average_skills",
];

/// The loop driver's transcript by protocol 2's rules: the run's
/// `transcript` record, else the session's binding, else `given`.
fn find_transcript(
    run: Option<&Run>,
    key: &str,
    epic: &str,
    given: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(run) = run {
        let written = run.read("transcript");
        if !written.trim().is_empty() {
            return check_transcript(Path::new(written.trim()));
        }
    }
    if let Some(binding) = read_binding(key, epic)? {
        return check_transcript(Path::new(&binding.transcript));
    }
    given.map_or_else(
        || {
            Err(
                "the transcript is unknown: no run record or binding names one; pass --transcript"
                    .to_owned(),
            )
        },
        check_transcript,
    )
}

/// The session's earlier costs comment, read back, and its text.
type Earlier = Option<(Costs, String)>;

/// The session's earlier costs comment among the trusted ones; none when the
/// session was never recorded. With `again`, the run's directory is there to
/// price its calls again, so a replacement of the comment cut short is no
/// refusal: it gives none, and a line that says what is no longer known.
fn earlier_costs(
    comments: &[Comment],
    key: &str,
    again: bool,
) -> Result<(Earlier, Option<String>), String> {
    let gathered = gather(comments);
    if let Some(fault) = gathered
        .faults
        .iter()
        .find(|fault| fault.session == key && fault.block == "costs" && fault.unreadable)
    {
        if fault.unfinished && again {
            return Ok((None, Some(format!("earlier unread {key}: {}", fault.why))));
        }
        let way = if fault.unfinished {
            "; give the session's run directory with --run"
        } else {
            ""
        };
        return Err(format!(
            "the session's costs comment cannot be read: {}{way}",
            fault.why
        ));
    }
    let Some(joined) = gathered
        .sessions
        .get(key)
        .and_then(|blocks| blocks.get("costs"))
    else {
        return Ok((None, None));
    };
    let (costs, _) = parse_costs(&joined.text)
        .map_err(|why| format!("the session's costs comment cannot be read: {why}"))?;
    Ok((Some((costs, joined.text.clone())), None))
}

/// What the session's priced transcripts give.
struct Priced {
    rows: Vec<AgentRow>,
    driver: LoopRow,
    read_date: String,
    transcript_id: Option<String>,
    /// What may be missing that belongs to no one row.
    gaps: Vec<String>,
}

/// The costs comment's text: the session's tables from its transcripts,
/// with the earlier rows' skills and step figures, the earlier checkpoint
/// lines, the drain, and the earlier context, tripwire and skill lines kept.
fn compose(
    key: &str,
    session: u32,
    priced: &Priced,
    earlier: Option<&(Costs, String)>,
    draining: &str,
    note: &str,
) -> String {
    let named = format!("{key}.{session}");
    let row = earlier.and_then(|(costs, _)| costs.session_row(key));
    let cell = |name: &str| {
        row.and_then(|row| row.get(name))
            .map_or_else(|| "-".to_owned(), Clone::clone)
    };
    let figures = StepFigures(FIGURES.map(cell));
    let driver_skill = earlier
        .and_then(|(costs, _)| {
            costs
                .session
                .iter()
                .find(|row| row.get("session").map(String::as_str) == Some(key))
        })
        .and_then(|row| row.get("skill"))
        .map_or_else(|| "-".to_owned(), Clone::clone);
    let points: Vec<CheckpointLine> = earlier
        .into_iter()
        .flat_map(|(costs, _)| &costs.checkpoints)
        .filter(|line| line.get("session") == Some(&named))
        .filter_map(|line| {
            let cells: Vec<&str> = ["time", "requests", "context", "dollars", "finished"]
                .iter()
                .map(|name| line.get(*name).map_or("", String::as_str))
                .collect();
            CheckpointLine::parse(&cells.join("\t"))
        })
        .collect();
    let drain = if parse_drain(draining).is_some() {
        draining.to_owned()
    } else {
        earlier
            .into_iter()
            .flat_map(|(costs, _)| &costs.drains)
            .find(|line| line.get("session") == Some(&named))
            .map_or_default(|line| {
                let at = |name: &str| line.get(name).map_or("", String::as_str);
                format!("{}\t{}\n", at("time"), at("context"))
            })
    };
    let mut parts = vec![
        render_agents(key, session, &priced.rows, priced.driver.row()),
        render_session(
            key,
            session,
            &priced.rows,
            priced.driver.driver(),
            &format!("session {session}"),
            Skills {
                session: &cell("skill"),
                loop_driver: &driver_skill,
            },
            &figures,
            note,
            priced.gaps.is_empty(),
        ),
        render_checkpoints(&named, &points),
    ];
    parts.extend(render_drains(&named, &drain));
    let kept = earlier
        .map_or("", |(_, text)| text.as_str())
        .lines()
        .filter(|line| {
            parse_context_line(line).is_some()
                || parse_trip_line(line).is_some()
                || parse_skill_line(line).is_some()
        })
        .map(str::to_owned);
    let tagged = priced
        .driver
        .line()
        .map(str::to_owned)
        .into_iter()
        .chain(kept)
        .chain(missing_lines(&priced.rows, &priced.gaps))
        .chain([prices_read_line(&priced.read_date)])
        .chain(priced.transcript_id.as_deref().map(transcript_line))
        .chain([recorded_late_line(&utc_now())]);
    parts.extend(tagged.map(|line| line + "\n"));
    parts.join("\n")
}

/// The step names of the state table the run kept in the epic's body,
/// none when it has no state block: with no run directory, they keep a
/// step's agent from being charged to a work (#9184).
///
/// # Errors
/// Fails on a forge error, and on a state block that cannot be read.
async fn epic_step_names(forge: &dyn RunForge, epic: &str) -> Result<Vec<String>, String> {
    let view = forge
        .read_epic(epic)
        .await
        .map_err(|error| error.to_string())?;
    let body = parts::unfold(forge, epic, &view.body).await?;
    Ok(blocks::read_state(&body, 2)?.map_or_else(Vec::new, |read| {
        read.state
            .table
            .steps
            .into_iter()
            .map(|step| step.name)
            .collect()
    }))
}

/// The agents of `session` priced, and under protocol 2 the run's panel
/// CLI calls as a checkpoint prices them (#9183); `Ok(Err(why))` names an
/// unpriced model. A work agent's description a step's could also have
/// stays the step's: the run's state table names the steps, else the
/// state table the run kept in the epic (#9184).
///
/// # Errors
/// Fails on a state table that cannot be read, and when no agent is
/// described `session <session>` in `transcript`'s session.
async fn price_session(
    forge: &dyn RunForge,
    run: Option<&Run>,
    epic: &str,
    files: &[AgentFile],
    pricing: &Pricing,
    (session, recorded): (u32, &[String]),
    transcript: &Path,
) -> Result<Result<Members, String>, String> {
    let steps = match run {
        Some(run) => step_names(run)?,
        None => epic_step_names(forge, epic).await?,
    };
    let all = read_agents_in(files, pricing, &steps);
    let mut members = session_members(&all, session, recorded);
    if let Err(why) = check_priced(&members.rows) {
        return Ok(Err(why));
    }
    if members == Members::default() {
        return Err(format!(
            "no agent described `session {session}` in {}",
            transcript.display()
        ));
    }
    if let Some(run) = run.filter(|run| run.protocol() == Ok(2)) {
        match cli_costs(run, pricing) {
            Ok((cli, unread)) => {
                members.rows.extend(cli);
                members.gaps.extend(unread);
            }
            Err(why) => return Ok(Err(why)),
        }
    }
    Ok(Ok(members))
}

/// What `rows` cost to the cent; not `whole`, at least that.
fn spent_shown(rows: &[AgentRow], whole: bool) -> String {
    let spent: Amount = rows.iter().map(|row| row.cost).sum();
    show_cents(if whole { spent } else { spent.lacking() })
}

/// Keep what the session's last costs comment knows of an agent whose files
/// no longer give it: at least that was spent (#9526).
fn keep_recorded(rows: &mut Vec<AgentRow>, earlier: &Costs) {
    for mut old in earlier.rows.iter().filter_map(recorded_row) {
        if old.cli_key.is_some() {
            continue;
        }
        let same =
            |row: &&mut AgentRow| row.cli_key.is_none() && agent_id(&row.id) == agent_id(&old.id);
        if let Some(row) = rows.iter_mut().find(same) {
            row.cost = row.cost.or_more(old.cost.lacking());
        } else {
            old.cost = old.cost.lacking();
            old.gaps
                .push("its files are gone, its cost as last recorded".to_owned());
            rows.push(old);
        }
    }
}

pub fn record_session(args: &RecordSessionArgs) -> Verb {
    check_note(&args.note)?;
    let epic = normalize_epic(&args.epic)?;
    let run = args.run.as_deref().map(Run::open).transpose()?;
    let key = match (&run, &args.key) {
        (Some(run), _) => {
            let (number, key) = run.session();
            if number != args.session {
                return Err(format!(
                    "the run is session {number}'s, not session {}'s",
                    args.session
                ));
            }
            if run.epic() != epic {
                return Err(format!("the run is {}'s, not {epic}'s", run.epic()));
            }
            key
        }
        (None, Some(key)) => key.clone(),
        (None, None) => return Err("--run or --key is required".to_owned()),
    };
    if !is_session_key(&key) {
        return Err(format!(
            "`{key}` is no session key (the session's start, YYYYMMDDTHHMMSSZ, or its id, YYYYMMDDTHHMMSSZ-<4 hex>)"
        ));
    }
    let anomalies = run
        .as_ref()
        .map(|run| update_from(run, "anomalies.md"))
        .transpose()?
        .flatten();
    let draining = run.as_ref().map_or_default(|run| run.read("draining"));
    let transcript = find_transcript(run.as_ref(), &key, &epic, args.transcript.as_deref())?;
    let table = price_table(&Run::settings()?)?;
    let read_date = table.read_date().to_owned();
    let pricing = Pricing::Table(table);
    let (files, mut gaps) = agent_files(&session_dir_of(&transcript));
    let recorded = recorded_agents(&key, &epic, &mut gaps);
    let transcript_id = transcript
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(transcript_id)
        .map(str::to_owned);
    with_forge(&epic, async |forge, pace| {
        let Members {
            mut rows,
            gaps: unsure,
        } = match price_session(
            forge,
            run.as_ref(),
            &epic,
            &files,
            &pricing,
            (args.session, &recorded),
            &transcript,
        )
        .await?
        {
            Ok(members) => members,
            Err(why) => return Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
        };
        let comments = forge
            .comments(&epic)
            .await
            .map_err(|error| error.to_string())?;
        let (earlier, unread) = earlier_costs(&comments, &key, run.is_some())?;
        // With no run directory the panel's CLI calls can't be read again:
        // keep the `cli:` rows the session's last checkpoint recorded.
        if let Some((costs, _)) = &earlier {
            if run.is_none() {
                let calls = costs.rows.iter().filter_map(recorded_row);
                rows.extend(calls.filter(|row| row.cli_key.is_some()));
            }
            keep_recorded(&mut rows, costs);
        }
        let gaps: Vec<String> = gaps.iter().cloned().chain(unsure).collect();
        let spent = spent_shown(&rows, gaps.is_empty());
        let driver = match recorded_late(
            run.as_ref(),
            &epic,
            args.session,
            &key,
            &transcript,
            &pricing,
            pace.now_millis(),
        ) {
            Ok(driver) => driver,
            Err(why) => return Ok(Outcome::with_code(vec![format!("unpriced {why}")], 1)),
        };
        let priced = Priced {
            rows,
            driver,
            read_date,
            transcript_id,
            gaps,
        };
        let text = compose(
            &key,
            args.session,
            &priced,
            earlier.as_ref(),
            &draining,
            &args.note,
        );
        write_comments(forge, &epic, "costs", &key, &text).await?;
        // The loop driver's cut is recorded once its comment is written.
        priced.driver.record()?;
        if let Some(anomalies) = &anomalies {
            write_comments(forge, &epic, "anomalies", &key, anomalies).await?;
        }
        let recorded = format!("recorded {key} {spent} {epic}");
        Ok(Outcome::ok(unread.into_iter().chain([recorded]).collect()))
    })
}
