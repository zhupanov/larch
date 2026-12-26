//! Starting a session's run, checkpoints, child sync, the waiting check, and
//! finishing the epic (section 3, Checkpoints, Child issue sync and The waiting list; section 1, The session agent).

use super::{
    CheckpointArgs, FileArgs, Outcome, ReopenArgs, Run, RunArgs, StartRunArgs, Verb, allowance,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    bindings::record_agents,
    carrying,
    issuing::UNCOUNTED,
    ledger::{RUN_TSV, render_pairs},
    lifting::loop_dir,
    locks::{EpicLocks, held, hold, lock_dir, unlock, write_line},
    loop_driver::{LoopRow, at_checkpoint},
    looping::loop_skill,
    operator_answers::{consume, hold_run_ledger, published, publishing, settling},
    read_file,
    steps::{
        add_question, epic_and_children, park, parked, post_comment_once, question_reads, step_op,
    },
    version::Identity,
    watching::{
        EXIT_TRIPWIRE, EXIT_UNPRICED, SessionCosts, driver_transcript, pricing, run_transcript,
        session_costs,
    },
};
use larch_core::implement_epic::{
    authority::{check_writers, session_comments},
    bindings::transcript_id,
    blocks::{
        self, DurableState,
        parts::{self, FoldPlan, Listing},
    },
    cost::{
        Amount, CARRIED_FILE, CARRIED_PARTIAL_FILE, CarriedRow, CheckpointLine, Pricing,
        SHARED_AGENT, Skills, StepFigures, agent_id, check_note, context_line, driver::DRIVER_TSV,
        loop_missing_line, may_count, measure, missing_lines, prices_read_line, render_agents,
        render_carried, render_checkpoints, render_drains, render_rows, render_session,
        session_spent, show_cents, show4, thin, transcript_line,
    },
    draft,
    forge::{ChangeState, Closer, Comment, FailureKind, ForgeKind, Mergeability, RunForge},
    is_token, ledger,
    limit::{RunLimit, StateLimit, state_line},
    ops::{Op, shared_status},
    reports::{
        HANDBACK_COLUMNS, HANDBACK_LEDGER, REPORT_COLUMNS, REPORT_LEDGER, SkillSteps, parse_ledger,
    },
    scheduler::waiting_line,
    settings::{Settings, limits},
    sync::{self, Child, NotChild},
    table::{StateTable, Step, StepKind, StepState, WaitingKind, project_of},
    timeline::Holder,
    utc_now, waiting,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;

fn compact(now: &str) -> String {
    now.replace(['-', ':'], "")
}

pub fn start_run(args: &StartRunArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let limit = run_limit(args)?;
    if let Some(dir) = &args.loop_dir {
        allowance::check_issued(dir, args.session, limit.as_ref())?;
    }
    // Protocol 2 (#9200): put back what a killed or failed lift left, before
    // the session does anything.
    let restored = if args.protocol == 2 {
        super::approvals::restore_lines()
    } else {
        Vec::new()
    };
    let started = start_run_with(args, &epic, limit.as_ref()).and_then(|outcome| {
        let mut lines = outcome.lines.iter();
        if args.protocol == 2
            && let Some(dir) = lines.find_map(|line| line.strip_prefix("run "))
        {
            keep_restoration(&Run::open(std::path::Path::new(dir))?, &restored)?;
        }
        Ok(outcome)
    });
    with_restored(started, restored)
}

/// Keep in the run what the last restore could not put back, each line as
/// printed, for `loop-end` to report; empty when nothing is outstanding.
fn keep_restoration(run: &Run, restored: &[String]) -> Result<(), String> {
    let left: String = restored
        .iter()
        .filter(|line| {
            line.starts_with("approvals\tleft ") || line.starts_with("approvals\tfailed ")
        })
        .flat_map(|line| [line.as_str(), "\n"])
        .collect();
    run.write(super::ledger::APPROVALS_LEFT, &left)
}

/// A verb's outcome with the start's or checkpoint's restore lines after
/// its own. The restore has already acted, so a verb that fails carries
/// them in its error: a `restored` file is restored once, and its lines
/// would be lost.
fn with_restored(verb: Verb, restored: Vec<String>) -> Verb {
    match verb {
        Ok(mut outcome) => {
            outcome.lines.extend(restored);
            Ok(outcome)
        }
        Err(why) if restored.is_empty() => Err(why),
        Err(why) => Err(format!("{why}\n{}", restored.join("\n"))),
    }
}

fn start_run_with(args: &StartRunArgs, epic: &str, limit: Option<&RunLimit>) -> Verb {
    let epic = epic.to_owned();
    with_forge(&epic, async |forge, _| {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        if !view.open {
            return Err(format!("{epic} is closed"));
        }
        let body = if args.protocol == 2 {
            parts::unfold(forge, &epic, &view.body).await?
        } else {
            view.body.clone()
        };
        let loaded = blocks::read_state(&body, args.protocol)?;
        match (args.protocol, loaded.as_ref().map(|read| read.protocol)) {
            (1, Some(2)) => {
                return Err(
                    "this epic's records are protocol 2; a protocol-1 session cannot write them"
                        .to_owned(),
                );
            }
            (2, Some(1)) => {
                return Err(
                    "protocol-1 records: the first loop-start of a protocol-2 loop, or `implement-epic migrate`, moves them to protocol 2 first"
                        .to_owned(),
                );
            }
            _ => {}
        }
        let transcript = if args.protocol == 2 {
            Some(driver_transcript(args.transcript.as_deref())?)
        } else {
            None
        };
        let slug = epic.replace(['/', '#', '&', '!'], "-");
        // The run's paths are real, so larch's symlinked-ancestor guards
        // pass every path the run prints or fills into a brief.
        let parent = args.scratch.join("implement-epic");
        std::fs::create_dir_all(&parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
        let parent = super::real_dir(&parent)?;
        let (key, dir) = if let Some(id) = &args.session_id {
            if args.protocol != 2 || !ledger::is_session_id(id) {
                return Err(format!(
                    "--session-id `{id}` needs protocol 2 and the form YYYYMMDDTHHMMSSZ-<4 hex>"
                ));
            }
            let made = args.loop_dir.as_deref().map_or_else(
                || Ok(Vec::new()),
                |dir| allowance::issued_runs(dir, args.session),
            )?;
            let name = format!("{slug}-{id}");
            (id.clone(), claim_run_dir(&parent, &name, &made)?)
        } else {
            let key = compact(&utc_now());
            let dir = parent.join(format!("{slug}-{key}"));
            std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            (key, dir)
        };
        std::fs::create_dir_all(dir.join("steps"))
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let run = Run { dir: dir.clone() };
        run.write("epic", &format!("{epic}\n"))?;
        run.write("session", &format!("{} {key}\n", args.session))?;
        write_protocol(&run, args.protocol, transcript.as_deref(), &body)?;
        if args.loop_dir.is_some() {
            run.write("epic.md", &body)?;
        }
        let mut lines = vec![
            format!("run {}", dir.display()),
            format!("epic {epic} {}", forge.kind().as_str()),
        ];
        match loaded {
            Some(read) => {
                let state = read.state;
                save_state(&run, &state)?;
                lines.push(blocks::steps_line(&state.table));
                lines.push("state loaded".to_owned());
            }
            None => lines.push("state none".to_owned()),
        }
        relist(&run, args, &view.body)?;
        let limit_at = lines.len();
        if let Some(limit) = limit {
            allowance::open(&run, limit)?;
        }
        if args.protocol == 2 {
            lines.extend(carry_costs(forge, &epic, &run, &key, args.loop_dir.as_deref()).await);
        }
        lines.push(keep_continuation(&run, &view.body)?);
        // Written once the run is whole but for a limited run's count: a
        // directory with no `run.tsv` is no run.
        if let Some(loop_dir) = &args.loop_dir {
            write_run_tsv(&run, args, &epic, &key, loop_dir, limit)?;
        }
        // Counted only now that no older run of the session may start a step.
        if let Some(limit) = limit {
            lines.insert(limit_at, allowance::keep(&run, limit, args, &body)?);
        }
        if args.loop_dir.is_some() {
            lines.extend(super::recovering::start_lines(&run));
        }
        Ok(Outcome::ok(lines))
    })
}

/// Protocol 2: list again in `run` each answered question of an earlier
/// session of the loop that ended before it published it, so that a settle
/// finds it.
fn relist(run: &Run, args: &StartRunArgs, body: &str) -> Result<(), String> {
    let Some(dir) = args.loop_dir.as_deref().filter(|dir| dir.is_dir()) else {
        return Ok(());
    };
    if args.protocol != 2 {
        return Ok(());
    }
    let (table, mut rows) = (run.table()?, run.waiting()?);
    let unfinished = |step: &str| table.unfinished(step);
    let more = super::issuing::unpublished(dir, Some(&run.dir), (&rows, body), &unfinished)?;
    if more.is_empty() {
        return Ok(());
    }
    rows.extend(more);
    run.save_waiting(&rows)
}

/// Keep the description's continuation in the run, and the line that says so.
fn keep_continuation(run: &Run, body: &str) -> Result<String, String> {
    let Some(text) = blocks::read_block(body, "continuation") else {
        return Ok("continuation none".to_owned());
    };
    run.write("continuation-epic.md", &text)?;
    let path = run.dir.join("continuation-epic.md");
    Ok(format!("continuation {}", path.display()))
}

/// Protocol 2 (#9354): keep in the run every row of the epic's trusted
/// costs comments of other sessions that may count toward a step, for the
/// tripwire to total each step's own cost across the run's sessions. A
/// comment that can't be read is named and left out, a row that can't be
/// read is counted, a session with a timeline and no costs comment is
/// named, and a failed read keeps nothing. Its lines: `carried
/// <rows> rows of <sessions> sessions`, then one `carried unread <why>`
/// line for each fault. The run's `carried-partial` mark holds the faults,
/// and is empty only when every row was carried. The questions the comments
/// show raise the run's counter; while a failed read keeps them unknown, the
/// run's `questions-uncounted` mark says why. `loop_dir` is the run's loop.
pub(super) async fn carry_costs(
    forge: &dyn RunForge,
    epic: &str,
    run: &Run,
    key: &str,
    loop_dir: Option<&std::path::Path>,
) -> Vec<String> {
    // Marked partial before reading, so a carry cut short stays marked.
    if let Err(why) = run.write(CARRIED_PARTIAL_FILE, "carrying\n") {
        return vec![format!("carried unread {}", one_line_of(&why))];
    }
    let comments = match session_comments(forge, epic).await {
        Ok(comments) => comments,
        Err(why) => {
            let mut lines = vec![format!("carried unread {}", one_line_of(&why))];
            lines.extend(mark_uncounted(run, Err(why)));
            return mark_partial(run, lines);
        }
    };
    let gathered = larch_core::implement_epic::records::gather(&comments);
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    // The session of each of `rows`.
    let mut origins = Vec::new();
    let mut sessions = 0;
    for fault in gathered
        .faults
        .iter()
        .filter(|fault| fault.block == "costs" && fault.unreadable && fault.session != key)
    {
        lines.push(format!(
            "carried unread session {}: {}",
            fault.session,
            one_line_of(&fault.why)
        ));
    }
    for (session, blocks) in gathered
        .sessions
        .iter()
        .filter(|(session, _)| *session != key)
    {
        let Some(joined) = blocks.get("costs") else {
            // A session with a timeline and no costs comment (one that
            // stopped before a priced checkpoint) spent what no row shows;
            // an unreadable costs comment is named above.
            let unreadable = gathered.faults.iter().any(|fault| {
                fault.block == "costs" && fault.unreadable && fault.session == *session
            });
            if blocks.contains_key("timeline") && !unreadable {
                lines.push(format!(
                    "carried unread session {session}: no costs comment"
                ));
            }
            continue;
        };
        let costs = match larch_core::implement_epic::records::parse_costs(&joined.text) {
            Ok((costs, bad)) => {
                if !bad.is_empty() {
                    lines.push(format!(
                        "carried unread session {session}: {} lines rejected",
                        bad.len()
                    ));
                }
                costs
            }
            Err(why) => {
                lines.push(format!(
                    "carried unread session {session}: {}",
                    one_line_of(&why)
                ));
                continue;
            }
        };
        sessions += 1;
        // A gap of one row is in its amount; one of no item may be any step's.
        for (_, what) in costs.missing.iter().filter(|(item, _)| item == "-") {
            lines.push(format!("carried unread session {session}: {what}"));
        }
        rows.extend(
            costs
                .rows
                .into_iter()
                .filter(|row| may_count(&row.item, &row.role))
                .map(|row| CarriedRow {
                    agent: row.column("agent").to_owned(),
                    first_id: row.column("first_id").to_owned(),
                    last_id: row.column("last_id").to_owned(),
                    key: row.key,
                    item: row.item,
                    role: row.role,
                    first: row.first,
                    last: row.last,
                    // Ten-thousandths of a dollar as picodollars.
                    cost: row.cost.map(|cost| cost * 100_000_000),
                }),
        );
        origins.resize(rows.len(), session.as_str());
    }
    let parted = part_questions(run, &mut rows, &origins, &gathered, loop_dir);
    if let Err(why) = &parted {
        lines.push(format!("carried unread {}", one_line_of(why)));
    }
    lines.extend(mark_uncounted(run, parted));
    let text = render_carried(&rows);
    let count = text.lines().count().saturating_sub(1);
    if let Err(why) = run.write(CARRIED_FILE, &text) {
        lines.push(format!("carried unread {}", one_line_of(&why)));
        return mark_partial(run, lines);
    }
    let mut lines = mark_partial(run, lines);
    lines.insert(0, format!("carried {count} rows of {sessions} sessions"));
    lines
}

/// Keep in the run whether the epic's comments were `counted`, or why not: a
/// mark that can't be written gives a line.
fn mark_uncounted(run: &Run, counted: Result<(), String>) -> Option<String> {
    let text = counted
        .err()
        .map_or_else(String::new, |why| format!("{}\n", one_line_of(&why)));
    let kept = run.write(UNCOUNTED, &text).err()?;
    Some(format!("carried unread {}", one_line_of(&kept)))
}

/// Read the epic's comments again when the start could not: a new question
/// waits for the numbers they show. The carry's lines.
///
/// # Errors
/// Names the run's mark when it can't be read.
async fn count_again(
    forge: &dyn RunForge,
    epic: &str,
    run: &Run,
    key: &str,
) -> Result<Vec<String>, String> {
    if run.read_kept(UNCOUNTED)?.trim().is_empty() {
        return Ok(Vec::new());
    }
    Ok(carry_costs(forge, epic, run, key, loop_dir(run).as_deref()).await)
}

/// Raise the run's question counter past every question the epic's
/// timelines and carried `rows`, those of the sessions `origins`, show, and
/// give the work on an earlier question whose ref was used again an item of
/// its own (#9782).
///
/// # Errors
/// Names a run file that can't be read or written.
fn part_questions(
    run: &Run,
    rows: &mut [CarriedRow],
    origins: &[&str],
    gathered: &larch_core::implement_epic::records::Gathered,
    loop_dir: Option<&std::path::Path>,
) -> Result<(), String> {
    let asks: Vec<super::issuing::Ask> = gathered
        .sessions
        .iter()
        .filter_map(|(session, blocks)| Some((session, blocks.get("timeline")?)))
        .flat_map(|(session, joined)| super::issuing::asks(session, &joined.text))
        .collect();
    let mut open = Vec::new();
    for row in run.waiting()? {
        let sessions = match loop_dir.filter(|dir| dir.is_dir()) {
            Some(dir) => super::issuing::sessions_of(dir, &row)?,
            None => super::issuing::Sessions::default(),
        };
        open.push((row, sessions));
    }
    for (row, session) in rows.iter_mut().zip(origins) {
        let qref = larch_core::implement_epic::work::qref_of(&row.item);
        if let Some(qref) = qref {
            super::steps::keep_count(run, qref)?;
        }
        let since = open
            .iter()
            .find(|(one, _)| qref == Some(one.reference.as_str()))
            .map(|(one, sessions)| (one.since.as_str(), sessions));
        let origin = (*session, row.first.as_str());
        row.item = super::issuing::carried_item(&row.item, origin, &asks, since);
    }
    asks.iter()
        .map(|ask| ask.number)
        .max()
        .map_or(Ok(()), |number| {
            super::steps::keep_count(run, &format!("q{number}"))
        })
}

/// Keep the carry's fault `lines` as the run's `carried-partial` mark,
/// emptied when there are none; a mark that can't be written adds a line.
fn mark_partial(run: &Run, mut lines: Vec<String>) -> Vec<String> {
    let mut text = String::new();
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    if let Err(why) = run.write(CARRIED_PARTIAL_FILE, &text) {
        lines.push(format!("carried unread {}", one_line_of(&why)));
    }
    lines
}

fn one_line_of(text: &str) -> String {
    larch_core::implement_epic::table::one_line(text)
}

/// `start-run --limit <n>/<since>` (#9161), refused under protocol 1.
pub(super) fn run_limit(args: &StartRunArgs) -> Result<Option<RunLimit>, String> {
    args.limit
        .as_deref()
        .map(|value| {
            if args.protocol == 2 {
                RunLimit::parse(value)
            } else {
                Err("--limit needs protocol 2".to_owned())
            }
        })
        .transpose()
}

/// The run's `run.tsv`, key-tab-value, with a limited run's `limit`.
fn write_run_tsv(
    run: &Run,
    args: &StartRunArgs,
    epic: &str,
    key: &str,
    loop_dir: &std::path::Path,
    limit: Option<&RunLimit>,
) -> Result<(), String> {
    let loop_id = std::fs::read_to_string(loop_dir.join("loop")).unwrap_or_default();
    let mut pairs = vec![
        ("epic", epic.to_owned()),
        ("session", args.session.to_string()),
        ("id", key.to_owned()),
        ("loop", loop_dir.display().to_string()),
        ("loop_id", or_dash(loop_id.trim())),
        ("protocol", args.protocol.to_string()),
        ("agent", format!("session {}", args.session)),
        ("started", utc_now()),
    ];
    pairs.extend(limit.map(|limit| ("limit", limit.render())));
    super::installation::keep_in_run(loop_dir, &run.dir)?;
    run.write(RUN_TSV, &render_pairs(&pairs))?;
    allowance::note_run(loop_dir, args.session, &run.dir)
}

fn or_dash(text: &str) -> String {
    if text.is_empty() {
        "-".to_owned()
    } else {
        text.to_owned()
    }
}

/// Claim `<parent>/<name>` with an exclusive create, else the first free of
/// `<name>-2`, `<name>-3`, and so on. The name of a run in `made` is never
/// free, so a run that is gone is not taken for the one that replaces it.
///
/// # Errors
/// Fails on a file error other than the name being taken.
pub fn claim_run_dir(
    parent: &std::path::Path,
    name: &str,
    made: &[std::path::PathBuf],
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    for n in 1_u32.. {
        let dir = if n == 1 {
            parent.join(name)
        } else {
            parent.join(format!("{name}-{n}"))
        };
        if made.iter().any(|run| run.file_name() == dir.file_name()) {
            continue;
        }
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", dir.display())),
        }
    }
    Err(format!("no free run directory for {name}"))
}

/// The run's protocol and, under protocol 2, the epic body's `Parallel:`
/// lines, the start of the session that wrote its state block (rule 7's
/// threshold, `--loop` or not), and the loop driver's transcript.
fn write_protocol(
    run: &Run,
    protocol: u8,
    transcript: Option<&std::path::Path>,
    body: &str,
) -> Result<(), String> {
    run.write("protocol", &format!("{protocol}\n"))?;
    if protocol == 2 {
        run.write(super::unfinished::KEPT_HERE, "1\n")?;
        run.write(draft::PARALLEL_TSV, &draft::render_parallel(body))?;
        if let Some((_, started)) =
            blocks::read_block(body, "state").and_then(|content| blocks::read_writer(&content))
        {
            run.write(carrying::LAST_CHECKPOINT, &format!("{started}\n"))?;
        }
    }
    if let Some(path) = transcript {
        run.write("transcript", &format!("{}\n", path.display()))?;
    }
    Ok(())
}

pub(super) fn save_state(run: &Run, state: &DurableState) -> Result<(), String> {
    run.save_table(&state.table)?;
    run.save_waiting(&state.waiting)?;
    run.save_found(&state.found)?;
    run.save_moved(&state.moved)?;
    if state.no_skill_steps {
        run.write("no-skill-steps", "\n")?;
    }
    if let Some(line) = &state.migrated {
        run.write(MIGRATED_FILE, &format!("{line}\n"))?;
    }
    Ok(())
}

/// A protocol-2 run's copy of the state block's migration line (#9141).
pub(super) const MIGRATED_FILE: &str = "migrated";

/// Whether the run's migration line names `step` (#9141, rule 10): its
/// version-58 round files count toward its cap of review rounds.
pub(super) fn migrated(run: &Run, step: &str) -> bool {
    let line = run.read(MIGRATED_FILE);
    larch_core::implement_epic::migrate::migrated_steps(Some(line.trim()))
        .iter()
        .any(|name| name == step)
}

pub(super) fn durable(run: &Run) -> Result<DurableState, String> {
    // A count that can't be established leaves the limit line as last saved,
    // a malformed one too: counted work still checkpoints, and no evidence is
    // overwritten.
    let (limit, broken_limit) = run.allowance().map_or_else(
        |_| {
            let state = blocks::read_block(&run.read("epic.md"), "state").unwrap_or_default();
            state_line(&state).map_or_else(|line| (None, Some(line)), |kept| (kept, None))
        },
        |kept| {
            let kept = kept.map(|kept| StateLimit {
                limit: kept.limit,
                started: kept.counted,
            });
            (kept, None)
        },
    );
    Ok(DurableState {
        table: run.table()?,
        waiting: run.waiting()?,
        found: run.found()?,
        moved: run.moved()?,
        no_skill_steps: run.exists("no-skill-steps"),
        limit,
        broken_limit,
        migrated: Some(run.read(MIGRATED_FILE).trim().to_owned()).filter(|line| !line.is_empty()),
    })
}

/// The run's session key and when the session started, as its key begins.
///
/// # Errors
/// Refuses a key that does not begin with its start time.
pub(super) fn session_start(run: &Run) -> Result<(String, String), String> {
    let (_, key) = run.session();
    let started = blocks::key_started(&key)
        .ok_or_else(|| format!("the session key `{key}` does not begin with its start time"))?;
    Ok((key, started))
}

/// The new body: the three blocks rewritten, everything else kept.
async fn compose_body(
    forge: &dyn RunForge,
    run: &Run,
    body: &str,
    epic_closed: bool,
    writer: Option<&str>,
) -> Result<(String, Vec<String>, String), String> {
    let protocol = run.protocol()?;
    if protocol == 2 {
        super::unfinished::persist(run)?;
    }
    let mut state = durable(run)?;
    if protocol == 2 {
        // The one state-block reader: marks that pair, records it can read.
        let written = blocks::read_state(body, protocol)?.map(|read| read.state);
        // With the count unknown, or contradicted by the description's own
        // limit line, that line stays.
        if let Some(written) =
            written.filter(|state| state.limit.is_some() || state.broken_limit.is_some())
            && run
                .allowance()
                .and_then(|kept| kept.map_or(Ok(()), |kept| run.check_saved(&kept, body)))
                .is_err()
        {
            state.limit = written.limit;
            state.broken_limit = written.broken_limit;
        }
    }
    let first =
        blocks::read_block(body, "plan").is_none() && blocks::read_block(body, "state").is_none();
    let what = blocks::known_what(body);
    let (base, previous) = if first {
        (blocks::take_plan_table(body), Vec::new())
    } else {
        let previous =
            blocks::read_block(body, "plan").map_or_default(|text| blocks::parse_plan(&text));
        (body.to_owned(), previous)
    };
    let mut titles = BTreeMap::new();
    for step in state
        .table
        .steps
        .iter()
        .filter(|step| !what.contains_key(&step.name))
    {
        if let Some(issue) = &step.issue
            && let Ok(item) = forge.read_issue(issue).await
        {
            titles.insert(issue.clone(), item.title);
        }
    }
    let rendered = blocks::render_blocks(
        &state,
        protocol,
        &Identity::running().version,
        writer,
        &what,
        &titles,
    );
    let rows = rendered.rows;
    let mut changes = blocks::plan_changes(&previous, &rows);
    if first {
        changes.insert(0, "first checkpoint".to_owned());
    }
    let mut updated = blocks::write_block(&base, "plan", Some(&rendered.plan))?;
    updated = blocks::write_block(&updated, "state", Some(&rendered.state))?;
    let continuation = run.read("continue.md");
    let continuation_line = if epic_closed {
        updated = blocks::write_block(&updated, "continuation", None)?;
        "continuation dropped".to_owned()
    } else if continuation.is_empty() {
        "continuation none".to_owned()
    } else if let Err(why) = super::steps::check_continuation_for(run, &continuation, true) {
        format!("continuation refused {why}")
    } else {
        updated = blocks::write_block(&updated, "continuation", Some(&continuation))?;
        "continuation written".to_owned()
    };
    Ok((
        updated,
        changes,
        format!("{continuation_line}\nplan-rows {}", rows.len()),
    ))
}

/// Write one session comment as one publication, editing its parts in place.
/// Empty `content` retires what the comment held; a caller with nothing to
/// publish does not call this.
///
/// Part 1 decides which publication readers take, so a replacement writes it
/// last: until then they read the publication before it, or find neither
/// whole. Parts the new publication does not have stay, and readers pass them
/// over. The same content written again changes nothing.
pub(super) async fn write_comments(
    forge: &dyn RunForge,
    epic: &str,
    name: &str,
    key: &str,
    content: &str,
) -> Result<(), String> {
    let existing = session_comments(forge, epic).await?;
    let found = |part: usize| {
        let marker = blocks::comment_marker(name, key, part);
        existing.iter().find(|comment| {
            comment.trusted && comment.body.lines().next().map(str::trim_end) == Some(&marker)
        })
    };
    let any = existing.iter().any(|comment| {
        let first = comment.body.lines().next().unwrap_or("");
        comment.trusted && blocks::parse_marker(name, first).is_some_and(|(found, _)| found == key)
    });
    if content.is_empty() && !any {
        return Ok(());
    }
    // Made public whole: a cut could part a token no part then shows as one.
    let content = &larch_core::redact_issue_text_outbound(content)
        .map_err(|error| format!("its text can't be made public: {error}"))?;
    if let Some(Ok(Some(current))) = found(1).map(|it| blocks::read_publication(name, &it.body)) {
        let parts = blocks::compose_publication(name, key, &current.id, content);
        if parts.iter().enumerate().all(|(index, part)| {
            found(index + 1).is_some_and(|comment| comment.body.trim_end() == part.trim_end())
        }) {
            return Ok(());
        }
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let parts = blocks::compose_publication(name, key, &id, content);
    let mut order: Vec<usize> = (0..parts.len()).collect();
    if found(1).is_some() {
        order.reverse();
    }
    for index in order {
        match found(index + 1) {
            Some(comment) => forge.edit_comment(epic, &comment.id, &parts[index]).await,
            None => forge.post_comment(epic, &parts[index]).await.map(|_| ()),
        }
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// What a caller has for a session comment: text to publish, empty to retire
/// it, `None` for no update, or why the text could not be read.
type Update = Result<Option<String>, String>;

/// A run file as an update of the comment it fills: `None` when the run has
/// no such file, so there is nothing to publish, and empty when the file is
/// blank, which retires what the comment held.
pub(super) fn update_from(run: &Run, name: &str) -> Update {
    let path = run.dir.join(name);
    if std::fs::symlink_metadata(&path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{name}: {error}"))?;
    Ok(Some(if text.trim().is_empty() {
        String::new()
    } else {
        text
    }))
}

/// The timeline comment: the run's log and each step's, then under
/// protocol 2 the `### skill steps` tables of what this session's skill
/// steps handed back and gathered, each path in the run directory relative to
/// it. As an update it is `None` with no log
/// there and no table, and an error when a log can't be read.
///
/// # Errors
/// A malformed ledger, which stops the checkpoint.
fn timeline(run: &Run) -> Result<Update, String> {
    let tables = if run.protocol()? == 2 {
        skill_steps(run)?
    } else {
        SkillSteps::default()
    };
    let logs = read_logs(run);
    if let Some(fault) = logs.fault {
        return Ok(Err(fault));
    }
    let mut text = logs.text;
    if !tables.is_empty() {
        text.push_str(&tables.render());
    }
    Ok(Ok(
        (logs.any || !text.is_empty()).then(|| in_run(&run.dir, &text))
    ))
}

/// `text` with each path of the run directory `dir` relative to it, `dir`
/// itself as `.` and a sibling as `../<name>`: in the directory's own
/// spelling, its resolved one, and either without macOS's `/private`.
fn in_run(dir: &std::path::Path, text: &str) -> String {
    let mut spellings = Vec::new();
    for path in [Some(dir.to_path_buf()), std::fs::canonicalize(dir).ok()] {
        let Some(path) = path.filter(|path| path.is_absolute() && path.parent().is_some()) else {
            continue;
        };
        let path = path.to_string_lossy().trim_end_matches('/').to_owned();
        let bare = path.strip_prefix("/private").map(str::to_owned);
        spellings.push(format!("/private{}", bare.as_deref().unwrap_or(&path)));
        spellings.extend(bare);
        spellings.push(path);
    }
    // The longest first, so none leaves another's beginning behind.
    spellings.sort_by_key(|path| std::cmp::Reverse(path.len()));
    let mut text = text.to_owned();
    for path in spellings {
        text = text.replace(&format!("{path}/"), "");
        text = dir_as_dot(&text, &path);
    }
    text
}

/// `text` with the directory `path` as `.`, and a longer name that only begins
/// with it, as a sibling run's `<name>-2`, as `../<name>-2`. A period is part
/// of a name only when a name character follows it, so one that ends a
/// sentence is none.
fn dir_as_dot(text: &str, path: &str) -> String {
    let in_name = |next: char| next.is_alphanumeric() || matches!(next, '_' | '-');
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut pieces = text.split(path);
    let mut out = pieces.next().unwrap_or("").to_owned();
    for piece in pieces {
        if piece
            .strip_prefix('.')
            .unwrap_or(piece)
            .starts_with(in_name)
        {
            out.push_str("../");
            out.push_str(name);
        } else {
            out.push('.');
        }
        out.push_str(piece);
    }
    out
}

/// Each skill step's ledgers in this session's run directory, each row led
/// by its step.
fn skill_steps(run: &Run) -> Result<SkillSteps, String> {
    let mut tables = SkillSteps::default();
    let mut names = super::file_names(&run.dir.join("steps"));
    names.sort();
    for name in names {
        let dir = run.dir.join("steps").join(&name);
        for (ledger, columns, rows) in [
            (
                HANDBACK_LEDGER,
                &HANDBACK_COLUMNS[..],
                &mut tables.handbacks,
            ),
            (REPORT_LEDGER, &REPORT_COLUMNS[..], &mut tables.reports),
        ] {
            let Ok(text) = std::fs::read_to_string(dir.join(ledger)) else {
                continue;
            };
            let read = parse_ledger(&text, columns)
                .map_err(|why| format!("steps/{name}/{ledger}: {why}"))?;
            rows.extend(read.into_iter().map(|row| {
                let mut cells = vec![name.clone()];
                cells.extend(row);
                cells
            }));
        }
    }
    Ok(tables)
}

/// The run's log and each step's.
#[derive(Default)]
struct Logs {
    /// The logs with text, each under its heading.
    text: String,
    /// Whether any log was read, a blank one too.
    any: bool,
    /// The first log, or the steps directory, that is there but can't be read.
    fault: Option<String>,
}

impl Logs {
    /// Keep the first fault, of `file` in the run directory; one that isn't
    /// there is none.
    fn failed(&mut self, file: &str, error: &std::io::Error) {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        if !matches!(error.kind(), NotFound | NotADirectory) && self.fault.is_none() {
            self.fault = Some(format!("{file}: {error}"));
        }
    }

    /// The log `file` of the run directory `dir`, under `label`.
    fn add(&mut self, label: &str, dir: &std::path::Path, file: &str) {
        let log = match std::fs::read_to_string(dir.join(file)) {
            Ok(log) => log,
            Err(error) => return self.failed(file, &error),
        };
        self.any = true;
        if !log.trim().is_empty() {
            let _ = write!(self.text, "### {label}\n{log}");
            if !log.ends_with('\n') {
                self.text.push('\n');
            }
        }
    }
}

fn read_logs(run: &Run) -> Logs {
    let mut logs = Logs::default();
    logs.add("run", &run.dir, "log.md");
    match super::all_file_names(&run.dir.join("steps")) {
        Ok(mut names) => {
            names.sort();
            for name in names {
                logs.add(&name, &run.dir, &format!("steps/{name}/log.md"));
            }
        }
        Err(error) => logs.failed("steps", &error),
    }
    logs
}

/// The text of the logs that can be read.
pub(super) fn step_logs(run: &Run) -> String {
    read_logs(run).text
}

/// What the costs comment's text gives: the text (`None` when the session
/// could not be priced, so the comment stays as it is), the price lines, the
/// exit code, and protocol 2's loop driver row (#9158).
type CostsText = (Option<String>, Vec<String>, u8, Option<LoopRow>);

/// The costs comment: the session's rows, then the driver lines. Protocol
/// 2 prices the loop driver over the session's interval, up to `now` (Unix
/// milliseconds).
fn costs(
    run: &Run,
    settings: &Settings,
    transcripts: Option<&std::path::Path>,
    late: bool,
    note: Option<&str>,
    now: i64,
) -> CostsText {
    let (session, key) = run.session();
    let two = run.protocol() == Ok(2);
    let mut exit = 0;
    let (found, pricing, loop_row) = match price_all(run, settings, transcripts, now) {
        Ok((found, pricing, loop_row)) => {
            if two {
                // Each work's next call or agent waits for this (#9184).
                super::work::mark_priced(run, &found.rows);
            }
            (found, pricing, loop_row)
        }
        Err(why) => {
            if two {
                let _ = super::watching::keep_priced(run, &Err(why.clone()));
            }
            return (
                None,
                vec![
                    format!("tripwire - unpriced {why}"),
                    "driver - -".to_owned(),
                ],
                EXIT_UNPRICED,
                None,
            );
        }
    };
    let rows = &found.rows;
    let priced_loop = loop_row.as_ref().and_then(LoopRow::row);
    let mut lines = if late {
        let of_loop = priced_loop.and_then(|row| loop_missing_line(&row.gaps));
        let of_agents = missing_lines(rows, &found.gaps);
        of_agents.into_iter().chain(of_loop).collect()
    } else {
        let trip = super::watching::judge(run, settings, &found, priced_loop);
        if trip.tripped {
            exit = EXIT_TRIPWIRE;
            if two {
                let _ = super::watching::keep_verdict(run, &trip.lines);
            }
        }
        trip.lines
    };
    let description = format!("session {session}");
    let context = measure(rows, &description, settings.driver_context)
        .unwrap_or_else(|| "go-on 0 0".to_owned());
    let mut words = context.split(' ');
    let over = words.next() == Some("hand-back");
    let tokens = words.next().unwrap_or("0");
    let requests = words.next().unwrap_or("0");
    record_drain(run, two, tokens, over);
    lines.insert(
        0,
        format!("driver {tokens} {}", if over { "over" } else { "ok" }),
    );
    let spent = session_spent(
        rows,
        |row| row.description == description,
        found.gaps.is_empty(),
    );
    let last = rows
        .iter()
        .filter(|row| row.description == description)
        .map(|row| row.last.clone())
        .max()
        .unwrap_or_default();
    let finished = larch_core::implement_epic::table::parse_list(&run.read("finished")).len();
    if let Some(loop_row) = loop_row {
        let point = checkpoint_point(&last, requests, tokens, spent, finished);
        let (text, binding) =
            protocol_two_text(run, &found, &loop_row, &pricing, point, over, &lines, note);
        lines.extend(binding);
        return (Some(text), lines, exit, Some(loop_row));
    }
    let driver_line = format!(
        "driver {last} {requests} {tokens} {} {finished}",
        show_cents(spent)
    );
    let mut history: Vec<String> = run
        .read("driver-lines")
        .lines()
        .map(str::to_owned)
        .collect();
    let now = jiff::Timestamp::now().as_second();
    let last_written = run
        .read("driver-written")
        .trim()
        .parse::<i64>()
        .unwrap_or(0);
    if now - last_written >= limits::DRIVER_LINE_SECONDS {
        history.push(driver_line.clone());
        let _ = run.write("driver-lines", &(history.join("\n") + "\n"));
        let _ = run.write("driver-written", &format!("{now}\n"));
    }
    if history.last() != Some(&driver_line) {
        history.push(driver_line);
    }
    // The session agent's context and the price lines stay on the epic, so
    // `/audit-epic-run` can tell a drain or a tripped tripwire later.
    let mut tagged = history;
    tagged.push(context_line(tokens, over));
    tagged.extend(lines.iter().skip(1).cloned());
    let costs_text = render_rows_text(&key, session, rows, found.driver.as_ref(), tagged);
    (Some(costs_text), lines, exit, None)
}

/// Price the session's agents and, under protocol 2, the loop driver's
/// interval up to `now`.
fn price_all(
    run: &Run,
    settings: &Settings,
    transcripts: Option<&std::path::Path>,
    now: i64,
) -> Result<(SessionCosts, Pricing, Option<LoopRow>), String> {
    let pricing = pricing(run, settings)?;
    let found = session_costs(run, transcripts, &pricing)?;
    let loop_row = if run.protocol()? == 2 {
        Some(at_checkpoint(run, &pricing, now)?)
    } else {
        None
    };
    super::watching::keep_rows(run, &found.rows)?;
    Ok((found, pricing, loop_row))
}

/// The checkpoint's line: at the session agent's last request (now with
/// none), its requests, context and cost so far, and the steps finished.
fn checkpoint_point(
    last: &str,
    requests: &str,
    tokens: &str,
    spent: Amount,
    finished: usize,
) -> CheckpointLine {
    CheckpointLine {
        time: larch_core::implement_epic::parse_utc(last)
            .map_or_else(utc_now, larch_core::implement_epic::utc_seconds),
        requests: requests.parse().unwrap_or(0),
        context: tokens.parse().unwrap_or(0),
        dollars: show4(spent),
        finished,
    }
}

/// Write the run's `draining` record: protocol 2 keeps the first drain's
/// time and context, once; protocol 1 writes an empty record.
fn record_drain(run: &Run, two: bool, tokens: &str, over: bool) {
    if !over {
        return;
    }
    if !two {
        let _ = run.write("draining", "\n");
    } else if !run.exists("draining") {
        let _ = run.write("draining", &format!("{}\t{tokens}\n", utc_now()));
    }
}

/// Protocol 2's costs comment: the agents, session, checkpoints and drains
/// tables, then each tagged line a part of its own (the loop driver's
/// `driver-interval` line first), parts separated by one blank line. The
/// checkpoint's line is added to the run's thinned lines. Also gives the
/// binding's refusal line, if any.
#[allow(clippy::too_many_arguments)] // the comment's sources
fn protocol_two_text(
    run: &Run,
    found: &SessionCosts,
    loop_row: &LoopRow,
    pricing: &Pricing,
    point: CheckpointLine,
    over: bool,
    lines: &[String],
    note: Option<&str>,
) -> (String, Option<String>) {
    let (session, key) = run.session();
    let rows = &found.rows;
    let identity = Identity::running();
    let mut tagged: Vec<String> = loop_row.line().map(str::to_owned).into_iter().collect();
    tagged.extend([
        context_line(&point.context.to_string(), over),
        identity.line(),
    ]);
    let binding = protocol_two_costs(run, &key, rows, pricing, &found.dir, &mut tagged);
    tagged.extend(lines.iter().skip(1).cloned());
    let mut points: Vec<CheckpointLine> = run
        .read("checkpoint-lines")
        .lines()
        .filter_map(CheckpointLine::parse)
        .collect();
    points.push(point);
    let points = thin(&points);
    let stored: String = points.iter().map(|point| point.render() + "\n").collect();
    let _ = run.write("checkpoint-lines", &stored);
    let named = format!("{key}.{session}");
    let mut parts = vec![
        render_agents(&key, session, rows, loop_row.row()),
        render_session(
            &key,
            session,
            rows,
            loop_row.driver(),
            &format!("session {session}"),
            Skills {
                session: &identity.version,
                loop_driver: &loop_skill(&run.dir, &run.epic()),
            },
            &StepFigures::from_trip(lines),
            note.unwrap_or("-"),
            found.gaps.is_empty(),
        ),
        render_checkpoints(&named, &points),
    ];
    parts.extend(render_drains(&named, &run.read("draining")));
    parts.extend(tagged.into_iter().map(|line| line + "\n"));
    (parts.join("\n"), binding)
}

/// Protocol 1's costs comment: version 58's rows, then a line each.
fn render_rows_text(
    key: &str,
    session: u32,
    rows: &[larch_core::implement_epic::cost::AgentRow],
    driver: Option<&larch_core::implement_epic::cost::AgentRow>,
    tagged: Vec<String>,
) -> String {
    let mut text = render_rows(key, session, rows, driver);
    for line in tagged {
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// Protocol 2's part of the costs: the prices' read date and the
/// transcript's id in the comment, and the session's agents added to its
/// binding. A binding that can't be updated is a line of the checkpoint's
/// output, never a failed checkpoint.
fn protocol_two_costs(
    run: &Run,
    key: &str,
    rows: &[larch_core::implement_epic::cost::AgentRow],
    pricing: &Pricing,
    dir: &std::path::Path,
    tagged: &mut Vec<String>,
) -> Option<String> {
    if let Pricing::Table(table) = pricing {
        tagged.push(prices_read_line(table.read_date()));
    }
    // The id is the loop driver's transcript's: the run's checked transcript
    // when there is one, else a `--transcripts` directory's name if a token.
    let checked = run_transcript(run).ok().and_then(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(transcript_id)
            .map(str::to_owned)
    });
    let id = checked.or_else(|| {
        dir.file_name()
            .and_then(|name| name.to_str())
            .filter(|name| is_token(name))
            .map(str::to_owned)
    });
    if let Some(id) = id {
        tagged.push(transcript_line(&id));
    }
    // A panel CLI call's `cli:` row is no agent of the session.
    let agents = rows
        .iter()
        .filter(|row| row.cli_key.is_none())
        .map(|row| agent_id(&row.id))
        .filter(|id| *id != SHARED_AGENT);
    record_agents(key, &run.epic(), agents)
        .err()
        .map(|why| format!("binding refused {why}"))
}

fn check_cap(body: &str) -> Result<(), String> {
    if body.chars().count() > limits::BODY_CAP {
        return Err(format!(
            "the body would pass {} characters",
            limits::BODY_CAP
        ));
    }
    Ok(())
}

/// Refuse a checkpoint behind a later session (protocol 2, rule 6): the
/// state block's writer line, or a trusted per-session comment, names a
/// session other than this one that started later.
async fn guard(
    forge: &dyn RunForge,
    epic: &str,
    body: &str,
    key: &str,
    started: &str,
) -> Result<(), String> {
    let writer =
        blocks::read_block(body, "state").and_then(|content| blocks::read_writer(&content));
    let keys: Vec<String> = session_comments(forge, epic)
        .await?
        .iter()
        .filter(|comment| comment.trusted)
        .filter_map(|comment| {
            let first = comment.body.lines().next()?;
            blocks::COMMENT_NAMES
                .iter()
                .find_map(|name| blocks::parse_marker(name, first))
                .map(|(key, _)| key)
        })
        .collect();
    match blocks::later_session(key, started, writer, &keys) {
        Some((later, time)) => Err(format!(
            "later session {later} started {time}: this session's state is behind it, so the epic is left as it is; end this session"
        )),
        None => Ok(()),
    }
}

/// The refusal after 5 tries of which at least one found the body changed.
pub const CHANGED_FIVE_TIMES: &str = "the epic's description changed between the read and the write, 5 times: the epic is left as it is; run it again";

/// The refusal after 5 tries whose writes each failed on a server error or
/// timeout and whose reads each found the body unchanged: the forge failing,
/// not another writer (#9322). `last` is the last try's failure.
#[must_use]
pub fn write_failed(last: &str) -> String {
    format!(
        "the epic's description could not be written: {} tries failed ({last}); the epic is left as it is; run it again",
        limits::EPIC_WRITE_TRIES
    )
}

/// Write the epic body under protocol 2 (rules 3 to 6): under the epic's
/// write lock, each try reads the epic, runs the later-session guard,
/// composes the body from that read, and writes it with the
/// compare-before-write. A body changed since the read is made again on a
/// new read, at most 5 reads; a write whose answer was lost is read back.
async fn write_locked(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    settings: &larch_core::implement_epic::settings::Settings,
    epic_closed: bool,
) -> Result<(Vec<String>, String, Vec<String>), String> {
    let epic = run.epic();
    let (key, started) = session_start(run)?;
    let locks = EpicLocks::new(
        &lock_dir(settings, &run.dir),
        forge.kind(),
        &epic_host(&epic)?,
        &epic,
    );
    let line = write_line("checkpoint", &epic, &key);
    hold(pace, &locks.write, &line).await?;
    let result = write_tries(forge, run, &epic, epic_closed, &key, &started).await;
    let result = match result.and_then(|written| published(run).map(|()| written)) {
        Ok((changes, notes, written)) => {
            let mut lines = vec![written.line(forge.kind())];
            lines.extend(clean_parts(forge, &epic, &written.body).await);
            Ok((changes, notes, lines))
        }
        Err(why) => Err(why),
    };
    unlock(&locks.write, &line);
    result
}

/// The body a protocol-2 checkpoint confirmed, and how far it is folded.
struct Written {
    body: String,
    fold: parts::Fold,
}

impl Written {
    /// `body <size>/<limit> <characters|bytes> fold <none|state|state+plan>`.
    fn line(&self, kind: larch_core::implement_epic::forge::ForgeKind) -> String {
        let (limit, unit) = parts::limit(kind);
        format!(
            "body {}/{limit} {unit} fold {}",
            parts::size(&self.body, kind),
            self.fold.as_str()
        )
    }
}

/// Give each part of `plan` its comment (rule 7, step 2): a listing of the
/// confirmed body `previous` (or one this checkpoint already posted) with
/// the same name, numbers and hash is kept; any other part is posted, then
/// read back by id and its hash checked. A failure leaves the body as it is
/// and what was posted unlisted, for the cleanup.
pub(super) async fn post_parts(
    forge: &dyn RunForge,
    epic: &str,
    plan: &FoldPlan,
    previous: &[Listing],
    posted: &mut Vec<Listing>,
) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    for part in plan.parts() {
        let same = |listing: &&Listing| {
            listing.name == part.name
                && listing.k == part.k
                && listing.n == part.n
                && listing.hash == part.hash
        };
        if let Some(kept) = previous.iter().chain(posted.iter()).find(same) {
            ids.push(kept.id.clone());
            continue;
        }
        let what = format!("part {} {}/{}", part.name, part.k, part.n);
        let id = forge.post_comment(epic, &part.text).await.map_err(|why| {
            format!("{what} could not be posted: {why}: the epic is left as it is")
        })?;
        let id = parts::comment_number(&id).ok_or_else(|| {
            format!("{what} was posted as `{id}`, no comment id: the epic is left as it is")
        })?;
        let back = forge
            .read_comment(epic, &id)
            .await
            .map_err(|why| format!("{what} in comment {id} could not be read back: {why}: the epic is left as it is"))?
            .and_then(|comment| parts::read_part(&comment.body));
        if back.is_none_or(|(name, k, n, payload)| {
            name != part.name
                || k != part.k
                || n != part.n
                || parts::payload_hash(&payload) != part.hash
        }) {
            return Err(format!(
                "{what} in comment {id} did not read back as posted: the epic is left as it is"
            ));
        }
        posted.push(part.listing(&id));
        ids.push(id);
    }
    Ok(ids)
}

/// Delete the part comments the confirmed `body` does not list (rule 8):
/// those that begin with a part first line and pass the per-session
/// comments' trust rule. A deletion that fails is a `part <id> left: <why>`
/// line, and the next checkpoint tries again.
pub(super) async fn clean_parts(forge: &dyn RunForge, epic: &str, body: &str) -> Vec<String> {
    let listed: Vec<String> = match parts::listings(body) {
        Ok(listed) => listed.into_iter().map(|listing| listing.id).collect(),
        Err(why) => return vec![format!("parts left: {why}")],
    };
    let mut comments = match forge.comments(epic).await {
        Ok(comments) => comments,
        Err(why) => return vec![format!("parts left: {why}")],
    };
    let number = |comment: &Comment| {
        parts::comment_number(&comment.id).unwrap_or_else(|| comment.id.clone())
    };
    let unlisted =
        |comment: &Comment| parts::is_part(&comment.body) && !listed.contains(&number(comment));
    if let Err(why) = check_writers(forge, epic, &mut comments, unlisted).await {
        return vec![format!("parts left: {why}")];
    }
    let mut lines = Vec::new();
    for comment in comments
        .iter()
        .filter(|comment| comment.trusted && unlisted(comment))
    {
        if let Err(why) = forge.delete_comment(epic, &comment.id).await {
            lines.push(format!("part {} left: {why}", number(comment)));
        }
    }
    lines
}

async fn write_tries(
    forge: &dyn RunForge,
    run: &Run,
    epic: &str,
    epic_closed: bool,
    key: &str,
    started: &str,
) -> Result<(Vec<String>, String, Written), String> {
    let writer = blocks::writer_line(key, started);
    // The settles whose rows left the list before the body is composed.
    let settles = settling(run)?.map_or_default(|(_, text)| text);
    let read = async || {
        forge
            .read_epic(epic)
            .await
            .map(|view| (view.body, view.open))
            .map_err(|error| error.to_string())
    };
    let (mut before, mut open) = read().await?;
    let mut posted = Vec::new();
    // Whether any try found the body changed, and the last write failure.
    let mut moved = false;
    let mut failed = String::new();
    for _ in 0..limits::EPIC_WRITE_TRIES {
        guard(forge, epic, &before, key, started).await?;
        // Every checkpoint composes from the unfolded body, then folds.
        let unfolded = parts::unfold(forge, epic, &before).await?;
        // Under protocol 2 a closed epic's run has ended, flag or not.
        let (composed, changes, notes) =
            compose_body(forge, run, &unfolded, epic_closed || !open, Some(&writer)).await?;
        // Made public first: the parts' hashes and the body's size are those
        // of the text the forge keeps.
        let composed = blocks::public_body(&composed)?;
        let plan = parts::plan_fold(&composed, forge.kind())?;
        let ids = post_parts(forge, epic, &plan, &parts::listings(&before)?, &mut posted).await?;
        let body = plan.render(&ids)?;
        let written = |body: String| Written {
            body,
            fold: plan.fold,
        };
        publishing(run, &settles, [&body, &composed])?;
        if body == before {
            keep_body(run, &composed)?;
            return Ok((changes, notes, written(body)));
        }
        match forge.write_epic_body(epic, &before, &body).await {
            Ok(()) => {
                keep_body(run, &composed)?;
                return Ok((changes, notes, written(body)));
            }
            Err(failure) if failure.kind == FailureKind::Conflict => {
                moved = true;
                (before, open) = read().await?;
            }
            Err(failure) if matches!(failure.kind, FailureKind::Timeout | FailureKind::Other) => {
                // The answer was lost: the body tells whether the write went
                // through; otherwise the try is made again on what is there.
                let (now, now_open) = read().await?;
                if now == body {
                    keep_body(run, &composed)?;
                    return Ok((changes, notes, written(body)));
                }
                moved |= now != before;
                failed = failure.to_string();
                (before, open) = (now, now_open);
            }
            Err(failure) => return Err(failure.to_string()),
        }
    }
    if moved {
        Err(CHANGED_FIVE_TIMES.to_owned())
    } else {
        Err(write_failed(&failed))
    }
}

/// A protocol-2 run's `epic.md`: the description its last confirmed body
/// write left (#9157), unfolded, so `show` reads the What of rows folded
/// into a part. A run with no `run.tsv` keeps none. The run's
/// `checkpointed` time is written only here, after the write is confirmed
/// (#9168).
fn keep_body(run: &Run, body: &str) -> Result<(), String> {
    if run.exists(RUN_TSV) {
        run.write("epic.md", body)?;
    }
    run.note_saved(body)?;
    run.write(
        "checkpointed",
        &format!("{}\n", larch_core::implement_epic::utc_now()),
    )?;
    Ok(())
}

/// Run one checkpoint (section 3, Checkpoints) on the wall clock, as version 58's tests
/// call it.
///
/// # Errors
/// As [`checkpoint_with`].
#[cfg(test)]
pub async fn checkpoint(
    forge: &dyn RunForge,
    run: &Run,
    transcripts: Option<&std::path::Path>,
    late: bool,
    epic_closed: bool,
) -> Result<Outcome, String> {
    checkpoint_with(
        forge,
        &Pace::real(),
        run,
        transcripts,
        late,
        epic_closed,
        None,
    )
    .await
}

/// Run one checkpoint (section 3, Checkpoints), waiting for the epic's write lock on
/// `pace` under protocol 2.
///
/// # Errors
/// Fails with nothing written when the epic cannot be read or the body
/// cannot be written.
pub async fn checkpoint_with(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    transcripts: Option<&std::path::Path>,
    late: bool,
    epic_closed: bool,
    note: Option<&str>,
) -> Result<Outcome, String> {
    if let Some(note) = note {
        check_note(note)?;
    }
    if late && run.protocol()? == 2 {
        return Err(
            "checkpoint --late is protocol 1's: record a session that ended without its last checkpoint with `larch implement-epic record-session`"
                .to_owned(),
        );
    }
    // The sync asks its questions after the body and the comments are written.
    question_reads(run)?;
    let settings = Run::settings()?;
    let epic = run.epic();
    let (_, key) = run.session();
    let counted = count_again(forge, &epic, run, &key).await?;
    let (costs_text, price_lines, mut exit, loop_row) =
        costs(run, &settings, transcripts, late, note, pace.now_millis());
    // Read before the body is written, so a malformed ledger writes nothing.
    let timeline_text = timeline(run)?;
    let (changes, notes, written) = if run.protocol()? == 2 {
        write_locked(forge, pace, run, &settings, epic_closed).await?
    } else {
        let view = forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        let (body, changes, notes) =
            compose_body(forge, run, &view.body, epic_closed, None).await?;
        let body = blocks::public_body(&body)?;
        check_cap(&body)?;
        if body != view.body {
            forge
                .write_epic_body(&epic, &view.body, &body)
                .await
                .map_err(|error| error.to_string())?;
        }
        (changes, notes, Vec::new())
    };
    let mut lines = vec![format!("checkpoint {} {epic}", utc_now())];
    lines.extend(written);
    lines.extend(counted);
    lines.push(blocks::steps_line(&run.table()?));
    let rows = notes
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("plan-rows "))
        .unwrap_or("0")
        .to_owned();
    lines.push(plan_note(forge, run, &epic, &rows, &changes).await?);
    lines.extend(
        price_lines
            .iter()
            .filter(|line| line.starts_with("driver "))
            .cloned(),
    );
    lines.push(
        notes
            .lines()
            .next()
            .unwrap_or("continuation none")
            .to_owned(),
    );
    let comments = [
        ("timeline", timeline_text),
        ("anomalies", update_from(run, "anomalies.md")),
        ("costs", Ok(costs_text)),
    ];
    lines.extend(post_comments(forge, &epic, &key, comments, loop_row.as_ref()).await);
    lines.extend(sync_children(forge, run).await?);
    for step in &run.table()?.steps {
        let cleaned = if step.state.is_landed() {
            // A clone a process still worked in at the step's `clean` is retried here.
            super::cleaning::clean_step(forge, run, &step.name, &[]).await?
        } else if step.kind == StepKind::Issue {
            super::cleaning::free_ended(run, &step.name).await?
        } else {
            continue;
        };
        if cleaned.len() > 1 {
            lines.extend(cleaned);
        }
    }
    lines.extend(
        price_lines
            .into_iter()
            .filter(|line| !line.starts_with("driver ")),
    );
    if run.protocol()? == 2 {
        lines.push(waiting::waitlist_line(&run.waiting()?));
        lines.extend(super::recording::unrecorded_lines(run, &run.table()?));
    } else {
        lines.extend(run.waiting()?.iter().map(waiting_line));
    }
    if exit == 0 && run.exists("tripped") {
        exit = EXIT_TRIPWIRE;
    }
    Ok(Outcome::with_code(lines, exit))
}

/// Write the checkpoint's comments, leaving each one with no update as it is
/// and retiring one whose update is empty. The loop driver's
/// cut is recorded once the costs comment is written. Gives a line for each
/// refusal.
async fn post_comments(
    forge: &dyn RunForge,
    epic: &str,
    key: &str,
    comments: [(&str, Update); 3],
    loop_row: Option<&LoopRow>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (name, update) in comments {
        let written = match update {
            Ok(None) => continue,
            Ok(Some(content)) => write_comments(forge, epic, name, key, &content).await,
            Err(why) => Err(why),
        };
        match written {
            Err(why) => lines.push(format!("comment {name} refused {why}")),
            Ok(()) if name == "costs" => {
                if let Some(Err(why)) = loop_row.map(LoopRow::record) {
                    lines.push(format!("{DRIVER_TSV} refused {why}"));
                }
            }
            Ok(()) => {}
        }
    }
    lines
}

async fn plan_note(
    forge: &dyn RunForge,
    run: &Run,
    epic: &str,
    rows: &str,
    changes: &[String],
) -> Result<String, String> {
    let queued = run.read("plan-note.md");
    if changes.is_empty() && queued.is_empty() {
        return Ok(format!("plan {rows} unchanged"));
    }
    let mut note = queued;
    if !changes.is_empty() {
        let _ = writeln!(note, "- {}: {}", utc_now(), changes.join("; "));
    }
    let body = format!("The /implement-epic plan changed:\n\n{note}");
    match forge.post_comment(epic, &body).await {
        Ok(_) => {
            let _ = std::fs::remove_file(run.dir.join("plan-note.md"));
            Ok(format!("plan {rows} noted"))
        }
        Err(why) => {
            run.write("plan-note.md", &note)?;
            Ok(format!("plan {rows} unnoted {why}"))
        }
    }
}

pub fn checkpoint_verb(args: &CheckpointArgs) -> Verb {
    let run = Run::open(&args.run)?;
    // Protocol 2 (#9200): every checkpoint puts back what a killed or failed
    // lift left.
    let (restored, kept) = if run.protocol()? == 2 {
        let restored = super::approvals::restore_lines();
        let kept = keep_restoration(&run, &restored);
        (restored, kept)
    } else {
        (Vec::new(), Ok(()))
    };
    if let Err(why) = kept {
        return with_restored(Err(why), restored);
    }
    let outcome = with_forge(&run.epic(), async |forge, pace| {
        checkpoint_with(
            forge,
            pace,
            &run,
            args.transcripts.as_deref(),
            args.late,
            args.epic_closed,
            args.note.as_deref(),
        )
        .await
    });
    with_restored(outcome, restored)
}

/// Sync the epic's child issues (section 3, Child issue sync).
///
/// # Errors
/// Fails on a forge error reading the children.
pub async fn sync_children(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    let epic = run.epic();
    let table = run.table()?;
    // A question is asked after the forge writes repairs.
    question_reads(run)?;
    let children: Vec<Child> = forge
        .epic_children(&epic)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .map(Child::from)
        .collect();
    let plan = sync::plan(&table, &children, &run.found()?, &run.moved()?);
    let mut lines = Vec::new();
    for (step, issue, status) in &plan.repairs {
        match forge.set_status(issue, *status).await {
            Ok(()) => lines.push(format!("repaired {step} {issue} {}", status.as_str())),
            Err(why) => lines.push(format!("differs {step} {issue} not repaired: {why}")),
        }
    }
    let protocol = run.protocol()?;
    for (step, issue, state) in &plan.closed_early {
        let closer = forge
            .closed_by(issue)
            .await
            .map_err(|error| error.to_string())?;
        if protocol == 2
            && let Some(row) = table.get(step)
        {
            let change = match &closer {
                Some(Closer::Change(pr)) => Some(pr.as_str()),
                _ => None,
            };
            let own = match change {
                Some(pr) => own_change(forge, row, pr).await,
                None => false,
            };
            if sync::left_closed(*state, closer.as_ref(), own, under_way(run, step)?) {
                lines.push(sync::left_closed_line(
                    step,
                    issue,
                    change.unwrap_or("-"),
                    *state,
                ));
                continue;
            }
        }
        lines.push(format!("differs {step} {issue} closed, step is {state}"));
        match closer {
            Some(Closer::Change(pr)) => {
                let text = format!(
                    "Reopened: {pr} closed this issue through a closing keyword, but step `{step}` of the epic is {state}."
                );
                forge
                    .post_comment(issue, &text)
                    .await
                    .map_err(|error| error.to_string())?;
                let wanted = larch_core::implement_epic::ops::shared_status(&table, issue);
                forge
                    .set_status(issue, wanted)
                    .await
                    .map_err(|error| error.to_string())?;
                lines.push(format!("repaired {step} {issue} {}", wanted.as_str()));
            }
            _ => question(run, step, &sync::closed_early_question(issue, step, *state))?,
        }
    }
    adopt_all(forge, run, &table, &plan.adopt, &mut lines).await?;
    lines.extend(
        plan.unadopted
            .iter()
            .map(|issue| format!("unadopted {issue} child limit")),
    );
    lines.extend(
        plan.nostep
            .iter()
            .map(|(issue, status)| format!("nostep {issue} {status}")),
    );
    lines.push(plan.children.line());
    Ok(lines)
}

/// Make each of `adopt` a child of the epic, adding the sync's lines. An
/// issue the epic's marker comment records as no child is not tried again
/// (#9356); the comments are read only when there is an add to try, and a
/// failed read tries every add. A child-limit or another-parent refusal is
/// marked once and asks nothing, and one the forge fails to mark is tried
/// again at the next sync; any other refusal asks.
///
/// # Errors
/// Fails when the found rows or a question can't be written.
async fn adopt_all(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    adopt: &[String],
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let epic = run.epic();
    let marked = if adopt.is_empty() {
        BTreeMap::new()
    } else {
        unadopted_marks(forge, &epic).await.unwrap_or_default()
    };
    for issue in adopt {
        if let Some(why) = marked.get(issue) {
            lines.push(format!("unadopted {issue} {}", why.as_str()));
            continue;
        }
        match forge.add_child(&epic, issue).await {
            Ok(()) => lines.push(format!("adopted {issue}")),
            Err(why) => {
                let step = table
                    .sharing(issue)
                    .first()
                    .map_or_else(|| "-".to_owned(), |step| step.name.clone());
                if let Some(not_child) = NotChild::of(why.kind) {
                    let unmarked = unadopt(forge, run, &epic, issue, not_child).await?;
                    lines.push(not_adopted_line(&step, issue, not_child, unmarked));
                    continue;
                }
                lines.push(format!("differs {step} {issue} not adopted: {why}"));
                question(run, &step, &format!("{issue} could not be adopted: {why}"))?;
            }
        }
    }
    Ok(())
}

/// The line of `issue`, which the forge will not make a child (`why`), and
/// why the epic was not marked, if it was not.
pub(super) fn not_adopted_line(
    step: &str,
    issue: &str,
    why: NotChild,
    unmarked: Option<String>,
) -> String {
    let line = format!("differs {step} {issue} not adopted: {}", why.as_str());
    match unmarked {
        Some(error) => format!("{line}; not marked: {error}"),
        None => line,
    }
}

/// Whether `closer`, the change that closed an issue, is one of `step`'s PRs
/// and merged: the closer is the PR's reference, its page, or its global id.
/// A PR the forge can't read is not the closer.
async fn own_change(forge: &dyn RunForge, step: &Step, closer: &str) -> bool {
    for pr in &step.mr {
        if let Ok(change) = forge.read_change(pr).await
            && change.state == ChangeState::Merged
            && (change.reference == closer
                || change.url == closer
                || change.global_id.as_deref() == Some(closer))
        {
            return true;
        }
    }
    false
}

/// Whether `step`'s owner or a landing of it is under way: the step is on
/// the run's `running` list, or a live process holds the step's
/// `landing.lock` or a project's landing lock naming the step of this epic.
pub(super) fn under_way(run: &Run, step: &str) -> Result<bool, String> {
    if run.lists().running.iter().any(|name| name == step) {
        return Ok(true);
    }
    let epic = run.epic();
    let ours = |path: &std::path::Path| {
        let line = std::fs::read_to_string(path).unwrap_or_default();
        Holder::of_lock_line(&line).is_some_and(|holder| holder.step == step && holder.epic == epic)
            && held(&line)
    };
    if ours(&run.dir.join("steps").join(step).join("landing.lock")) {
        return Ok(true);
    }
    let dir = lock_dir(&Run::settings()?, &run.dir);
    Ok(std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_name().to_string_lossy().ends_with(".lock") && ours(&entry.path())
        })
    }))
}

/// Whether a comment of the run's account on `target` carries `marker` as
/// one of its lines.
///
/// # Errors
/// Fails on a forge error reading the account or the comments.
pub(super) async fn marked_by_run(
    forge: &dyn RunForge,
    target: &str,
    marker: &str,
) -> Result<bool, larch_core::implement_epic::forge::Failure> {
    let account = forge.current_user().await?;
    Ok(forge.comments(target).await?.iter().any(|comment| {
        comment.author == account.login && comment.body.lines().any(|line| line == marker)
    }))
}

/// The issues the run's account marked on `epic` as no child, each with
/// why ([`sync::unadopted_mark`]).
///
/// # Errors
/// Fails on a forge error reading the account or the comments.
pub(super) async fn unadopted_marks(
    forge: &dyn RunForge,
    epic: &str,
) -> Result<BTreeMap<String, NotChild>, larch_core::implement_epic::forge::Failure> {
    let account = forge.current_user().await?;
    Ok(forge
        .comments(epic)
        .await?
        .iter()
        .filter(|comment| comment.author == account.login)
        .filter_map(|comment| sync::unadopted_mark(&comment.body))
        .collect())
}

/// Record that the forge will not make `issue` a child (`why`), and say so
/// once on the epic, so no later sync tries the add again (#9356). A found
/// row refused for the child limit also gets `adopt` `no: child limit`.
/// The comment goes first. A forge error reading the epic's comments or
/// posting the mark is returned, not raised: nothing is recorded, and the
/// next sync tries the add, and the mark, again.
///
/// # Errors
/// Fails when the found rows can't be read or saved.
pub(super) async fn unadopt(
    forge: &dyn RunForge,
    run: &Run,
    epic: &str,
    issue: &str,
    why: NotChild,
) -> Result<Option<String>, String> {
    let mut found = run.found()?;
    let is_found = found.iter().any(|row| row.issue == issue);
    let posted = match marked_by_run(forge, epic, &sync::unadopted_marker(issue)).await {
        Ok(posted) => posted,
        Err(error) => return Ok(Some(error.to_string())),
    };
    if !posted
        && let Err(error) = forge
            .post_comment(epic, &sync::unadopted_comment(issue, why, is_found))
            .await
    {
        return Ok(Some(error.to_string()));
    }
    if why != NotChild::ChildLimit || !is_found {
        return Ok(None);
    }
    for row in found.iter_mut().filter(|row| row.issue == issue) {
        row.child_limit = true;
    }
    run.save_found(&found).map(|()| None)
}

/// Reopen the issue of `step`, which a person or a push closed while the
/// step was unfinished, on the operator's word.
///
/// # Errors
/// Refuses a step with no issue or one whose closed issue is what it wants,
/// and fails on a forge error.
pub async fn reopen_issue(forge: &dyn RunForge, run: &Run, step: &str) -> Verb {
    let table = run.table()?;
    let row = table
        .get(step)
        .ok_or_else(|| format!("`{step}` is not a step"))?;
    let issue = row
        .issue
        .clone()
        .ok_or_else(|| format!("`{step}` has no issue"))?;
    if row.state.is_landed() || row.state.is_finished() {
        return Err(format!(
            "`{step}` is {}: its issue closed is what it wants",
            row.state
        ));
    }
    if forge
        .read_issue(&issue)
        .await
        .map_err(|error| error.to_string())?
        .open
    {
        return Ok(Outcome::ok(vec![format!("open {issue}")]));
    }
    let login = match forge
        .closed_by(&issue)
        .await
        .map_err(|error| error.to_string())?
    {
        Some(Closer::Other(Some(login))) => login,
        _ => "-".to_owned(),
    };
    let text = format!(
        "Reopened on the operator's word: step {step} of the epic is {}; it was closed by {login}.",
        row.state
    );
    // Read before the comment, so a list that can't be read writes nothing.
    question_reads(run)?;
    parked(run)?;
    post_comment_once(forge, &issue, &text).await?;
    let wanted = shared_status(&table, &issue);
    forge
        .set_status(&issue, wanted)
        .await
        .map_err(|error| error.to_string())?;
    let _ledger = hold_run_ledger(run).await?;
    let _lock = super::recording::StateLock::take(run, step)?;
    let mut rows = run.waiting()?;
    let mut parked = parked(run)?;
    let asked = rows
        .iter()
        .find(|row| {
            row.kind == WaitingKind::Question
                && sync::is_closed_early_question(&row.why, &issue, step)
        })
        .cloned();
    if let Some(row) = asked {
        // Its answer, if any, goes to no later session.
        consume(run, &row)?;
        let reference = row.reference;
        let has = |step: &str| table.get(step).is_some();
        let (row, logs) = if run.protocol()? == 2 {
            waiting::settle_recorded(&mut rows, &reference, Some("reopened"), &utc_now(), &has)?
        } else {
            waiting::settle(&mut rows, &reference, "reopened", &utc_now())?
        };
        run.save_waiting(&rows)?;
        for log in &logs {
            run.log(&log.step, &log.line)?;
        }
        park(run, &mut parked, &row.holds)?;
    }
    Ok(Outcome::ok(vec![
        format!("reopened {issue} {login}"),
        format!("status {issue} {}", wanted.as_str()),
    ]))
}

pub fn reopen(args: &ReopenArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let step = args.person.as_deref().ok_or_else(|| {
        "reopen needs --person <step>: under protocol 2 the checkpoint's sync leaves a step's own close by its PR closed and reopens any other PR's close, and a person's close needs the operator's word".to_owned()
    })?;
    with_forge(&run.epic(), async |forge, _| {
        reopen_issue(forge, &run, step).await
    })
}

fn question(run: &Run, step: &str, why: &str) -> Result<(), String> {
    let holds = if step == "-" {
        Vec::new()
    } else {
        vec![step.to_owned()]
    };
    if run.protocol()? == 2 {
        return super::waitlist::ask_once(run, &holds, why).map(drop);
    }
    if run.waiting()?.iter().any(|row| row.why == why) {
        return Ok(());
    }
    add_question(run, &holds, why).map(drop)
}

pub fn sync_verb(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(Outcome::ok(sync_children(forge, &run).await?))
    })
}

/// Ask the forge which waiting rows are settled (section 3, The waiting list).
///
/// # Errors
/// Fails on a forge error.
pub async fn check_waiting(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    if run.protocol()? == 2 {
        return super::waitlist::check(forge, run).await;
    }
    let mut rows = run.waiting()?;
    let mut parked = parked(run)?;
    let table = run.table()?;
    let mut lines = Vec::new();
    let mut index = 0;
    while index < rows.len() {
        let row = rows[index].clone();
        let settled = match row.kind {
            // Nothing settles an author row yet: it holds its steps.
            WaitingKind::Question | WaitingKind::Author => None,
            WaitingKind::Approval => {
                let change = forge
                    .read_change(&row.reference)
                    .await
                    .map_err(|error| error.to_string())?;
                let held_agreed = row.holds.iter().any(|step| {
                    table.get(step).is_some_and(|step| {
                        step.state == StepState::Agreed && step.mr.contains(&row.reference)
                    })
                });
                match change.state {
                    ChangeState::Merged => Some("merged"),
                    ChangeState::Closed => Some("closed"),
                    ChangeState::Open if held_agreed && change.mergeable == Mergeability::Clean => {
                        Some("approved")
                    }
                    ChangeState::Open => None,
                }
            }
            WaitingKind::Decision => (!forge
                .read_issue(&row.reference)
                .await
                .map_err(|error| error.to_string())?
                .open)
                .then_some("closed"),
            WaitingKind::Person => {
                let issue = table
                    .get(&row.reference)
                    .and_then(|step| step.issue.clone());
                match issue {
                    Some(issue)
                        if !forge
                            .read_issue(&issue)
                            .await
                            .map_err(|error| error.to_string())?
                            .open =>
                    {
                        Some("closed")
                    }
                    _ => None,
                }
            }
        };
        if let Some(why) = settled {
            let (row, logs) = waiting::settle(&mut rows, &row.reference, why, &utc_now())?;
            for log in &logs {
                run.log(&log.step, &log.line)?;
            }
            lines.push(format!("settled {} {why}", row.reference));
            park(run, &mut parked, &row.holds)?;
            if why == "approved" {
                lines.extend(row.holds.iter().map(|step| format!("land {step}")));
            }
            if row.kind == WaitingKind::Person
                && table
                    .get(&row.reference)
                    .is_some_and(|step| !step.state.is_finished())
            {
                run.save_waiting(&rows)?;
                lines.extend(step_op(forge, run, &row.reference, &Op::Close).await?.lines);
            }
        } else {
            index += 1;
        }
    }
    run.save_waiting(&rows)?;
    lines.extend(rows.iter().map(waiting_line));
    Ok(lines)
}

pub fn waiting_check(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(Outcome::ok(check_waiting(forge, &run).await?))
    })
}

/// Finish the epic (section 1, The session agent, `done`): close it only when every step is
/// done or dropped, every child is closed, and the waiting list is empty;
/// then write the summary with its header.
///
/// # Errors
/// Fails on a forge or file error.
pub async fn finish_epic(
    forge: &dyn RunForge,
    run: &Run,
    summary: &str,
) -> Result<Outcome, String> {
    let epic = run.epic();
    let table = run.table()?;
    let (view, children) = epic_and_children(forge, &epic).await?;
    let mut lines = Vec::new();
    if run.protocol()? == 2 {
        let summary = blocks::summary_text(summary)?;
        let open = open_work(run, &table, &children)?;
        if !open.is_empty() {
            return Ok(Outcome::with_code(open, 1));
        }
        if view.open {
            forge
                .close_epic(&epic)
                .await
                .map_err(|error| error.to_string())?;
            lines.push(format!("closed {epic}"));
        } else {
            lines.push(format!("already-closed {epic}"));
        }
        return summarize_two(forge, run, &view, &children, &summary, lines).await;
    }
    let mut open: Vec<String> = table
        .steps
        .iter()
        .filter(|step| !step.state.is_finished())
        .map(|step| format!("open step {} {}", step.name, step.state))
        .collect();
    open.extend(
        children
            .iter()
            .filter(|child| child.open)
            .map(|child| format!("open child {}", child.reference)),
    );
    open.extend(
        run.waiting()?
            .iter()
            .map(|row| format!("open {}", waiting_line(row))),
    );
    if !view.open {
        lines.push("already-closed".to_owned());
    } else if open.is_empty() {
        forge
            .close_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        lines.push(format!("closed {epic}"));
    } else {
        lines.extend(open);
        return Ok(Outcome::with_code(lines, 1));
    }
    summarize(forge, run, &view, &children, summary, lines)
}

/// Protocol 2's open work, one line each: unfinished steps, open children,
/// and waiting rows.
fn open_work(
    run: &Run,
    table: &StateTable,
    children: &[larch_core::implement_epic::forge::Issue],
) -> Result<Vec<String>, String> {
    let mut open: Vec<String> = table
        .steps
        .iter()
        .filter(|step| !step.state.is_finished())
        .map(|step| format!("open step {} {}", step.name, step.state))
        .collect();
    open.extend(children.iter().filter(|child| child.open).map(|child| {
        format!(
            "open child {} {}",
            child.reference,
            Child::from(child).open_word()
        )
    }));
    open.extend(run.waiting()?.iter().map(|row| {
        let holds = if row.holds.is_empty() {
            "-".to_owned()
        } else {
            row.holds.join(",")
        };
        format!("open waiting {} {} {holds}", row.kind, row.reference)
    }));
    Ok(open)
}

/// Write the done summary after `lines` and print its path.
fn summarize(
    forge: &dyn RunForge,
    run: &Run,
    view: &larch_core::implement_epic::forge::EpicView,
    children: &[larch_core::implement_epic::forge::Issue],
    summary: &str,
    mut lines: Vec<String>,
) -> Verb {
    let host = if forge.kind() == ForgeKind::GitHub {
        "https://github.com".to_owned()
    } else {
        view.url.split("/groups/").next().unwrap_or("").to_owned()
    };
    let mut repos: Vec<String> = children
        .iter()
        .filter_map(|child| project_of(&child.reference))
        .map(|project| format!("{host}/{project}"))
        .collect();
    repos.sort();
    repos.dedup();
    let text = blocks::summary(&view.url, &view.title, children.len(), &repos, summary);
    run.write("summary.md", &text)?;
    lines.push(format!("summary {}", run.dir.join("summary.md").display()));
    Ok(Outcome::ok(lines))
}

/// The web URL of the forge's host the epic lives on: GitLab's up to its
/// `/groups/`, else the URL's scheme and host.
pub(super) fn web_host(kind: ForgeKind, url: &str) -> String {
    if kind == ForgeKind::GitLab
        && let Some((host, _)) = url.split_once("/groups/")
    {
        return host.to_owned();
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or(rest);
    let scheme = url.split_once("://").map_or("https", |(scheme, _)| scheme);
    format!("{scheme}://{host}")
}

/// Protocol 2's done summary (#9156): every repository with a child issue
/// or with a PR of a `merged` or `done` step, and the found and plan issues
/// the forge refused to make children for its child limit that are still
/// no child (#9356).
async fn summarize_two(
    forge: &dyn RunForge,
    run: &Run,
    view: &larch_core::implement_epic::forge::EpicView,
    children: &[larch_core::implement_epic::forge::Issue],
    summary: &str,
    mut lines: Vec<String>,
) -> Verb {
    let host = web_host(forge.kind(), &view.url);
    let table = run.table()?;
    let prs = table
        .steps
        .iter()
        .filter(|step| step.state.is_landed())
        .flat_map(|step| &step.mr);
    let mut repos: Vec<String> = children
        .iter()
        .map(|child| &child.reference)
        .chain(prs)
        .filter_map(|reference| project_of(reference))
        .map(|project| format!("{host}/{project}"))
        .collect();
    repos.sort();
    repos.dedup();
    let marks = unadopted_marks(forge, &run.epic())
        .await
        .map_err(|error| error.to_string())?;
    let mut limited: Vec<String> = run
        .found()?
        .into_iter()
        .filter(|row| row.child_limit)
        .map(|row| row.issue)
        .collect();
    for (issue, why) in marks {
        if why == NotChild::ChildLimit && !limited.contains(&issue) {
            limited.push(issue);
        }
    }
    limited.retain(|issue| !children.iter().any(|child| &child.reference == issue));
    let mut not_children = Vec::new();
    for reference in &limited {
        let issue = forge
            .read_issue(reference)
            .await
            .map_err(|error| error.to_string())?;
        not_children.push(issue.url);
    }
    let text = blocks::summary_two(
        &view.url,
        &view.title,
        children.len(),
        &repos,
        &not_children,
        summary,
    );
    run.write("summary.md", &text)?;
    lines.push(format!("summary {}", run.dir.join("summary.md").display()));
    Ok(Outcome::ok(lines))
}

pub fn finish(args: &FileArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let summary = if run.protocol()? == 2 {
        // Protocol 2 refuses a missing, empty or header-only file before any
        // forge call (#9156).
        let text = super::read_optional_file(&args.file)?;
        blocks::summary_text(&text)?;
        text
    } else {
        read_file(&args.file)?
    };
    with_forge(&run.epic(), async |forge, _| {
        finish_epic(forge, &run, &summary).await
    })
}
