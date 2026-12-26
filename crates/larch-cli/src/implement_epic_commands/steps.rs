//! Table verbs: drafting, transitions, edits, the scheduler, briefs, logs,
//! hand-backs, rounds, findings, and the waiting list.

use super::{
    AddArgs, AnomalyArgs, BriefArgs, CheckWorkerArgs, DeadlineArgs, DraftArgs, FileArgs, FoundArgs,
    LogArgs, MoveArgs, Outcome, PanelArgs, Run, RunArgs, SetArgs, SettleArgs, SplitArgs, StepArgs,
    StepOnlyArgs, Verb, WaitingAddArgs, WaitingSettleArgs,
    binding::{Pace, is_gitlab, with_forge},
    carrying::is_past,
    checkpoint::{durable, not_adopted_line, session_start, unadopt},
    finding, named_step, read_file, read_optional_file,
    recording::{StateLock, keep_line},
    recovering::refuse_hiding,
    version::Identity,
};
use larch_core::implement_epic::{
    answers, blocks, brief, caps, chore, draft, elsewhere,
    forge::{ChangeState, Failure, RunForge},
    found::{FoundKind, anomaly_entry, found_step, next_anomaly},
    handback::{
        OwnerHandback, Verdict, WorkerClaim, check_worker as check_counts, compiled, parse_owner,
        record_owner,
        recording::{RecordLine, digest},
    },
    limit,
    operator_answers::answerable,
    ops::{ChildStatus, Effect, Op, add_step, apply, give_up, set_field, shared_status},
    reports, risk, rounds, scheduler, settle as tally, skill_step,
    sync::NotChild,
    table::{
        FoundRow, MovedRow, StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow, list,
        one_line, project_of, reference_parts, reference_step, render_list,
    },
    timeline, utc_now, waiting, watch,
};
use larch_core::{is_public_comment_of, redact_issue_description_outbound};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub fn draft(args: &DraftArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let text = read_file(&args.file)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        let (view, children) = epic_and_children(forge, &epic).await?;
        let chores: std::collections::BTreeSet<String> = children
            .iter()
            .filter(|child| chore::is_chore(&child.body))
            .map(|child| child.reference.clone())
            .collect();
        let no_skill_steps = args.no_skill_steps || draft::declares_no_skill_steps(&view.body);
        let protocol = run.protocol()?;
        let body = if protocol == 2 {
            blocks::parts::unfold(forge, &epic, &view.body).await?
        } else {
            view.body.clone()
        };
        let has_state = blocks::read_state(&body, protocol)?.is_some();
        let mut lines: Vec<String> = chores
            .iter()
            .map(|issue| format!("chore-child {issue}"))
            .collect();
        let mut table = match StateTable::parse_for(&text, protocol) {
            Ok(table) => table,
            Err(fault) => {
                lines.push(format!("fault {fault}"));
                return Ok(Outcome::with_code(lines, 1));
            }
        };
        let mut check = draft::check(&table, &chores, no_skill_steps, has_state, protocol);
        if protocol == 2 {
            let pacing = draft::check_parallel(&body, &table);
            check.faults.extend(pacing.faults);
            check.warnings.extend(pacing.warnings);
        }
        lines.extend(check.faults.iter().map(|fault| format!("fault {fault}")));
        lines.extend(
            check
                .warnings
                .iter()
                .map(|warning| format!("warning {warning}")),
        );
        if !check.faults.is_empty() {
            return Ok(Outcome::with_code(lines, 1));
        }
        // Every drafted step is new: none has decided anything alone yet.
        for step in &mut table.steps {
            step.decided_alone.get_or_insert(0);
        }
        let lock = StateLock::take(&run, "draft")?;
        run.save_table(&table)?;
        drop(lock);
        if no_skill_steps {
            run.write("no-skill-steps", "\n")?;
        }
        if protocol == 2 {
            run.write(draft::PARALLEL_TSV, &draft::render_parallel(&body))?;
        }
        lines.push(format!(
            "draft {} {}",
            table.steps.len(),
            check.warnings.len()
        ));
        Ok(Outcome::ok(lines))
    })
}

/// The stderr line of `show` when the steps wait for each other in a cycle.
pub const SHOW_CYCLE: &str = "show: the steps wait for each other in a cycle";

/// `show`: the plan table, an empty line, and the state block, exactly as
/// the next checkpoint renders them, from the run directory alone. A row the
/// run's `epic.md` already gives a What keeps it; any other shows its note,
/// since the title is the checkpoint's to fetch. No forge call, no write.
pub fn show(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    if blocks::plan_cycle(&StateTable::parse_rows_for(
        &run.read("state.tsv"),
        protocol,
    )?) {
        eprintln!("{SHOW_CYCLE}");
        return Ok(Outcome::with_code(Vec::new(), 1));
    }
    let state = durable(&run)?;
    let writer = if protocol == 2 {
        let (key, started) = session_start(&run)?;
        Some(blocks::writer_line(&key, &started))
    } else {
        None
    };
    let rendered = blocks::render_blocks(
        &state,
        protocol,
        &Identity::running().version,
        writer.as_deref(),
        &blocks::known_what(&run.read("epic.md")),
        &BTreeMap::new(),
    );
    Ok(Outcome::ok(
        format!("{}\n{}", rendered.plan, rendered.state)
            .lines()
            .map(str::to_owned)
            .collect(),
    ))
}

pub fn split(args: &SplitArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let body = read_file(&args.body_file)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        run.table()?.get_mut(&args.step)?;
        let issue = forge
            .create_issue(&args.project, &args.title, &body, &[])
            .await
            .map_err(|error| error.to_string())?;
        // The issue is recorded first, so a failed add leaves no orphan for
        // a rerun to file again; child sync tries the add again.
        let lock = StateLock::take(&run, &args.step)?;
        let mut table = run.table()?;
        set_field(&mut table, &args.step, "issue", &issue, false)?;
        run.save_table(&table)?;
        drop(lock);
        let mut lines = vec![format!("split {} {issue}", args.step)];
        if let Err(error) = forge.add_child(&epic, &issue).await {
            let Some(why) = NotChild::of(error.kind) else {
                return Err(error.to_string());
            };
            let unmarked = unadopt(forge, &run, &epic, &issue, why).await?;
            lines.push(not_adopted_line(&args.step, &issue, why, unmarked));
        }
        Ok(Outcome::ok(lines))
    })
}

/// Write one child's status, reporting a refusal as a line.
pub async fn write_status(forge: &dyn RunForge, issue: &str, status: ChildStatus) -> String {
    match forge.set_status(issue, status).await {
        Ok(()) => format!("status {issue} {}", status.as_str()),
        Err(error) => format!("differs - {issue} status not written: {error}"),
    }
}

/// Post `text` on `issue` unless a comment with that body is already there.
///
/// # Errors
/// Fails on a forge error.
pub async fn post_comment_once(
    forge: &dyn RunForge,
    issue: &str,
    text: &str,
) -> Result<(), String> {
    let posted = forge
        .comments(issue)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .any(|comment| is_public_comment_of(&comment.body, text));
    if !posted {
        forge
            .post_comment(issue, text)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn step(args: &StepArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let op = Op::parse_for(&args.operation, args.argument.as_deref(), run.protocol()?)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        step_op(forge, &run, &args.step, &op).await
    })
}

/// Apply one transition and write the child's wanted status.
///
/// # Errors
/// Refuses a move the step's state does not allow, or an already-done PR that
/// is not merged.
pub async fn step_op(forge: &dyn RunForge, run: &Run, name: &str, op: &Op) -> Verb {
    if let Op::Done(why) = op {
        return done_op(forge, run, name, why).await;
    }
    let table = run.table()?;
    let agreed = table.get(name).map(|step| step.state) == Some(StepState::Agreed);
    if (*op == Op::Merged || *op == Op::Close && agreed) && run.protocol()? == 2 {
        merged_now(forge, table.get(name)).await?;
    }
    let issue = table.get(name).and_then(|step| step.issue.clone());
    let comment = if let Op::AlreadyDone(pr) = op {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Err(format!("{pr} is not merged"));
        }
        let commit = change.merge_commit.unwrap_or_else(|| "-".to_owned());
        Some(format!(
            "Done already by {pr} (merge commit {commit}); step `{name}` of the epic records it."
        ))
    } else {
        None
    };
    let lock = StateLock::take(run, name)?;
    let (line, effect) = step_local(run, &lock, name, op)?;
    drop(lock);
    let mut lines = vec![line];
    if let (Some(text), Some(issue)) = (comment, issue) {
        forge
            .post_comment(&issue, &text)
            .await
            .map_err(|error| error.to_string())?;
    }
    lines.extend(step_status(forge, effect).await);
    Ok(Outcome::ok(lines))
}

/// Refuse `step merged`, and `step close` of an agreed step, unless the forge
/// shows each PR of the step merged at its agreed head, or at one the operator
/// settled (#9788).
async fn merged_now(forge: &dyn RunForge, step: Option<&Step>) -> Result<(), String> {
    let Some(step) = step else { return Ok(()) };
    if step.mr.len() != step.head.len() {
        return Err(format!(
            "step {} has {} PRs and {} agreed heads: record a hand-back that names both",
            step.name,
            step.mr.len(),
            step.head.len()
        ));
    }
    for (pr, agreed) in step.mr.iter().zip(&step.head) {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Err(format!("{pr} is not merged"));
        }
        if change.head != *agreed && !elsewhere::settled(&step.note, pr, &change.head) {
            return Err(format!(
                "{}: run `land` on the step, which compares the two",
                elsewhere::merged_at(pr, &change.head, agreed)
            ));
        }
    }
    Ok(())
}

/// The forge's part of a transition: the child's wanted status, and the
/// `kept` line.
pub(super) async fn step_status(forge: &dyn RunForge, effect: Effect) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some((issue, status)) = effect.child {
        lines.push(write_status(forge, &issue, status).await);
    }
    lines.extend(effect.kept);
    lines
}

/// The run's own part of a transition, under its state lock: the step's
/// line, and what is left to ask of the forge.
///
/// # Errors
/// Refuses a move the step's state does not allow, writing nothing, or names
/// a file that can't be read or written.
pub(super) fn step_local(
    run: &Run,
    _lock: &StateLock,
    name: &str,
    op: &Op,
) -> Result<(String, Effect), String> {
    let mut table = run.table()?;
    let mut lists = run.lists();
    let counted = if *op == Op::Start {
        count_start(run, &table, &lists.running, name)?
    } else {
        None
    };
    let effect = if *op == Op::GiveUp {
        let called = skill_agent_called(&run.dir.join("steps").join(name));
        give_up(&mut table, &mut lists, name, called)?
    } else {
        apply(&mut table, &mut lists, name, op)?
    };
    if *op == Op::Start {
        run.step_dir(name)?;
    }
    if let Some(counted) = counted {
        run.write_counted(&render_list(&counted))?;
    }
    run.save_table(&table)?;
    run.save_lists(&lists)?;
    let state = table.get(name).map_or(StepState::Todo, |step| step.state);
    Ok((format!("step {name} {state}"), effect))
}

/// The count of a limited run once `name` starts, read under the state lock:
/// a step started from `todo` counts (#9161), once. `None` for a start that
/// counts nothing.
///
/// # Errors
/// Refuses a step not counted yet when the limit has no room for it and what
/// it must merge after, or when what is left can't be established.
fn count_start(
    run: &Run,
    table: &StateTable,
    running: &[String],
    name: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(step) = table
        .get(name)
        .filter(|step| table.protocol == 2 && limit::counts_at_start(step))
    else {
        return Ok(None);
    };
    let Some(allowance) = run
        .startable()
        .map_err(|why| format!("step {name} is not started: {why}"))?
    else {
        return Ok(None);
    };
    let mut counted = allowance.counted;
    if !counted.iter().any(|kept| kept == name) {
        let scripted = scripted_steps(run, table);
        let running = running
            .iter()
            .chain(&scripted)
            .map(String::as_str)
            .filter(|other| *other != name)
            .collect();
        if !limit::Room::new(table, allowance.limit.n, &counted, &running).affords(step) {
            return Err(format!(
                "step {name} is not started: the limit of {} steps has no room for it ({} started)",
                allowance.limit.n,
                counted.len()
            ));
        }
        counted.push(name.to_owned());
    }
    Ok(Some(counted))
}

/// The steps a scripted job of a live process holds, without an agent.
fn scripted_steps(run: &Run, table: &StateTable) -> Vec<String> {
    table
        .steps
        .iter()
        .filter(|step| {
            let lock = run.dir.join("steps").join(&step.name);
            let holder =
                fs::read_to_string(lock.join(super::scripted::SCRIPT_LOCK)).unwrap_or_default();
            super::locks::held(&holder)
        })
        .map(|step| step.name.clone())
        .collect()
}

/// Protocol 2's `done`: a step whose issue's Done-when holds with no PR.
/// Each part is done once, so a retry after a failure logs and comments
/// nothing more: the log note, the state, the status, the comment, and the
/// close once every step sharing the issue is finished.
async fn done_op(forge: &dyn RunForge, run: &Run, name: &str, why: &str) -> Verb {
    let lock = StateLock::take(run, name)?;
    let mut table = run.table()?;
    let mut lists = run.lists();
    let effect = apply(&mut table, &mut lists, name, &Op::Done(why.to_owned()))?;
    note_once(run, name, &format!("done with no PR: {why}"))?;
    run.save_table(&table)?;
    run.save_lists(&lists)?;
    drop(lock);
    let mut lines = vec![format!("step {name} {}", StepState::Done)];
    lines.extend(done_child(forge, name, why, effect).await?);
    Ok(Outcome::ok(lines))
}

/// The child issue of a step moved `done` with no PR: its status, its
/// comment unless posted already, and its close once every step sharing it
/// is finished.
///
/// # Errors
/// Fails on a forge error posting the comment.
async fn done_child(
    forge: &dyn RunForge,
    name: &str,
    why: &str,
    effect: Effect,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let Some((issue, status)) = effect.child else {
        return Ok(lines);
    };
    if !status.is_closed() {
        lines.push(write_status(forge, &issue, status).await);
    }
    let text = format!(
        "Step {name} is done with no PR or review of its own: its Done-when holds with no change to make. {why} (/implement-epic)"
    );
    post_comment_once(forge, &issue, &text).await?;
    if status.is_closed() {
        lines.push(write_status(forge, &issue, status).await);
    }
    lines.extend(effect.kept);
    Ok(lines)
}

/// Read the epic and its children.
///
/// # Errors
/// Fails on a forge error.
pub async fn epic_and_children(
    forge: &dyn RunForge,
    epic: &str,
) -> Result<
    (
        larch_core::implement_epic::forge::EpicView,
        Vec<larch_core::implement_epic::forge::Issue>,
    ),
    String,
> {
    let view = forge
        .read_epic(epic)
        .await
        .map_err(|error| error.to_string())?;
    let children = forge
        .epic_children(epic)
        .await
        .map_err(|error| error.to_string())?;
    Ok((view, children))
}

/// Split one `key=value` argument through the shared KV codec.
pub(super) fn pair(text: &str) -> Result<(String, String), String> {
    larch_core::parse_single_kv_row(text, larch_core::ParseOptions::legacy())
        .map(|row| (row.key().to_owned(), row.value().to_owned()))
        .ok_or_else(|| format!("`{text}` is not `key=value`"))
}

/// Add a question row holding `holds`, logging it and keeping the run's
/// question counter.
///
/// # Errors
/// Names the file that could not be written.
pub fn add_question(run: &Run, holds: &[String], why: &str) -> Result<String, String> {
    if run.protocol()? == 2 {
        return super::waitlist::add_row(run, WaitingKind::Question, "", holds, why)
            .map(|added| added.reference);
    }
    let mut rows = run.waiting()?;
    let added = waiting::add(
        &mut rows,
        WaitingKind::Question,
        "",
        holds,
        why,
        &utc_now(),
        questions_given(run)?,
    )?;
    run.save_waiting(&rows)?;
    note_question(run, &added)?;
    Ok(added.reference)
}

/// The refusal of a note the description's redaction would change: a rule in
/// it would reach the next session in other words than the operator's.
pub const NOTE_NEEDS_PUBLIC_WORDING: &str = "note needs public wording: the epic can't show this note as it is written, since a local path or a secret in it would be redacted; nothing was written, and the same text is refused again: where it quotes the operator, ask the operator for wording that can be published";

/// Refuse a note the description's redaction would change.
fn check_note(note: &str) -> Result<(), String> {
    if redact_issue_description_outbound(note).is_ok_and(|text| text == note) {
        Ok(())
    } else {
        Err(NOTE_NEEDS_PUBLIC_WORDING.to_owned())
    }
}

pub fn set(args: &SetArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let lock = StateLock::take(&run, &args.step)?;
    let mut table = run.table()?;
    for field in &args.fields {
        let (column, value) = pair(field)?;
        let note = table.get(&args.step).map(|step| step.note.clone());
        set_field(&mut table, &args.step, &column, &value, args.force)?;
        if column == "note" {
            check_note(&value)?;
        }
        if table.protocol == 2 && column == "note" {
            keep_person_holds(&mut table, &args.step, &note.unwrap_or_default());
        }
    }
    super::waitlist::let_go(&run, &lock, &table, &args.step)?;
    run.save_table(&table)?;
    Ok(Outcome::ok(vec![format!("set {}", args.step)]))
}

/// Keep the steps a person step's `earlier` note recorded that it holds
/// (#9773) in a new note that says nothing of them, a `holds: -` that let
/// them go too.
fn keep_person_holds(table: &mut StateTable, name: &str, earlier: &str) {
    if let Some(holds) = waiting::person_holds(earlier)
        && let Ok(step) = table.get_mut(name)
        && step.kind == StepKind::Person
        && waiting::person_holds(&step.note).is_none()
    {
        let holds: Vec<String> = holds.into_iter().map(str::to_owned).collect();
        step.note = waiting::note_holding(&step.note, &holds);
    }
}

pub fn add(args: &AddArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let kind =
        StepKind::parse(&args.kind).ok_or_else(|| format!("unknown kind `{}`", args.kind))?;
    let mut step = Step::new(&args.step, kind, args.issue.as_deref());
    step.blocked_by = list(args.blocked_by.as_deref().unwrap_or("-"));
    step.merge_after = list(args.merge_after.as_deref().unwrap_or("-"));
    step.note = args.note.as_deref().map_or_default(one_line);
    check_note(&step.note)?;
    if kind == StepKind::Skill && run.exists("no-skill-steps") {
        return Err("the run is marked as having no skill steps".to_owned());
    }
    if run.protocol()? == 2
        && let Some(issue) = args.issue.as_deref()
    {
        chore_guard(&run, &args.step, kind, issue)?;
    }
    // Read once the forge has answered: a recording may have ended meanwhile.
    let _lock = StateLock::take(&run, &args.step)?;
    let mut table = run.table()?;
    add_step(&mut table, step, args.first)?;
    run.save_table(&table)?;
    Ok(Outcome::ok(vec![format!("added {}", args.step)]))
}

/// Protocol 2's chore guard on `add --issue`: read the issue and refuse a
/// non-chore step on a chore-marked issue, a chore step on an unmarked one,
/// and an issue it can't read.
///
/// # Errors
/// Names the refusal.
fn chore_guard(run: &Run, name: &str, kind: StepKind, issue: &str) -> Result<(), String> {
    let body = with_forge(&run.epic(), async |forge, _| {
        forge
            .read_issue(issue)
            .await
            .map(|read| read.body)
            .map_err(|error| error.to_string())
    })
    .map_err(|why| format!("add refused: can't read {issue}: {why}"))?;
    match (kind == StepKind::Chore, chore::is_chore(&body)) {
        (false, true) => Err(format!(
            "add refused: step {name} is no chore, and its issue {issue} is marked one: add it as --kind chore"
        )),
        (true, false) => Err(format!(
            "add refused: step {name} is a chore, and its issue {issue} is not marked one"
        )),
        _ => Ok(()),
    }
}

pub fn next(run: &Run) -> Verb {
    super::waitlist::recover_holds(run)?;
    let table = run.table()?;
    let waiting = run.waiting()?;
    let mut running = run.lists().running;
    let scripted = scripted_steps(run, &table);
    for name in &scripted {
        larch_core::implement_epic::ops::add(&mut running, name);
    }
    let mut handed_back = Vec::new();
    for step in &table.steps {
        let dir = run.dir.join("steps").join(&step.name);
        if table.protocol == 2 && dir.join(HANDBACK_RECORDED).exists() {
            handed_back.push(step.name.clone());
        }
    }
    let settings = Run::settings()?;
    let caps = if table.protocol == 2 {
        let (caps, warnings) = parallel_caps(run);
        for warning in warnings {
            eprintln!("{warning}");
        }
        caps
    } else {
        BTreeMap::new()
    };
    // With what is left unknown, nothing fresh has room: the steps under way
    // go on, and the pass says why.
    let (limit, unknown) = match run.startable() {
        Ok(kept) => (kept.map(|kept| (kept.limit.n, kept.counted)), None),
        Err(why) => (Some((0, Vec::new())), Some(why)),
    };
    let (recovering, mut held) = super::recovering::held(run)?;
    let (unfinished, lines) = super::unfinished::held(run)?;
    held.extend(lines);
    let recovering: Vec<String> = recovering.into_iter().collect();
    let mut lines = scheduler::next(scheduler::Inputs {
        recovering: &recovering,
        unfinished: &unfinished,
        table: &table,
        waiting: &waiting,
        running: &running,
        agents: settings.agents,
        draining: run.exists("draining"),
        no_skill_steps: run.exists("no-skill-steps"),
        handed_back: &handed_back,
        scripted: &scripted,
        caps: &caps,
        limit: limit
            .as_ref()
            .map(|(n, counted)| scheduler::Limit { n: *n, counted }),
    })?;
    // The verdict stays last.
    let verdict = lines.len().saturating_sub(1);
    if unknown.is_some()
        && let Some(line) = lines.last_mut().filter(|line| *line == "limit 0")
    {
        "blocked".clone_into(line);
    }
    lines.splice(verdict..verdict, held.into_iter().chain(unknown));
    Ok(Outcome::ok(lines))
}

/// The caps protocol 2's `next` reads from the saved `Parallel:` lines, and
/// the stderr lines it prints for their faults.
pub fn parallel_caps(run: &Run) -> (BTreeMap<String, usize>, Vec<String>) {
    let (caps, warnings) = draft::read_parallel(&run.read(draft::PARALLEL_TSV));
    let warnings = warnings
        .into_iter()
        .map(|warning| format!("next: warning: {warning}"))
        .collect();
    (caps, warnings)
}

/// The step-directory marker of a recorded hand-back (protocol 2): `record`
/// and `skill-record` write it, and the next owner's or skill agent's `brief`
/// removes it. A step on the running list that has it waits for no hand-back,
/// so a drain does not count it.
pub const HANDBACK_RECORDED: &str = "handback-recorded";

/// Mark the step's agent as handed back, under protocol 2.
pub(super) fn mark_handed_back(run: &Run, dir: &Path) -> Result<(), String> {
    if run.protocol()? == 2 {
        super::write_atomic(&dir.join(HANDBACK_RECORDED), &format!("{}\n", utc_now()))?;
    }
    Ok(())
}

/// The round a landing conflict or red CI left for a fixer, if any.
fn fix_round(dir: &Path) -> Option<u32> {
    fs::read_to_string(dir.join("fix-round"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn start_line(step: &Step, round: u32, fix_round: Option<u32>) -> String {
    let pr = step.mr.first().map_or("-", String::as_str);
    let head = step.head.first().map_or("-", String::as_str);
    // Each PR at the head the landing tested.
    let prs = step.mr.iter().zip(&step.head);
    let landed: Vec<String> = prs.map(|(pr, head)| format!("{pr} at {head}")).collect();
    let landed = landed.join(", ");
    // The owner makes each round's fixes itself.
    if let Some(fix) = fix_round {
        return format!(
            "Agreed on {landed}, then red or in conflict at landing: round {fix} is next, its fix on findings-{fix}.md first (on a conflict, merge-target merges the PR's target branch in)."
        );
    }
    match step.state {
        StepState::Todo => "New step: start at the default branch.".to_owned(),
        StepState::Doing | StepState::Review if round > 1 => {
            format!("In review at round {round}: continue at that round.")
        }
        StepState::Doing if step.mr.is_empty() => {
            "An earlier session left the step under way with no PR recorded: look for an open PR and branch of the issue.".to_owned()
        }
        StepState::Doing if step.head.is_empty() => format!("PR {pr}: continue the implementation on its branch."),
        StepState::Doing => format!("PR {pr} ready at {head}: wait for CI, then the first review."),
        StepState::Agreed => format!(
            "Agreed on {landed}, then red or in conflict: round {round} is next, its fix on those findings first."
        ),
        _ => format!("In review at round {round}: continue at that round."),
    }
}

/// The owner brief's land line: the session agent lands a step that merges
/// after others or has a check around its merge; the owner lands any other.
fn land_line(run: &Run, step: &Step) -> String {
    let note = step.note.to_ascii_lowercase();
    let check = ["before the merge", "after the merge", "around the merge"]
        .iter()
        .any(|phrase| note.contains(phrase));
    let why = if !step.merge_after.is_empty() {
        Some("it merges after other steps")
    } else if check {
        Some("a check runs around the merge")
    } else {
        None
    };
    if let Some(why) = why {
        // #9207: the session agent, never a loop driver, lands it.
        return format!(
            "The session agent lands this step ({why}): at agreement, hand back `agreed`."
        );
    }
    let keep = if step.keeps_commits() {
        " The step keeps its commits."
    } else {
        ""
    };
    // #9207: the owner lands before the session records its PRs, so it
    // names them and their agreed heads.
    format!(
        "You land this step: `\"${{CLAUDE_PLUGIN_ROOT}}/scripts/larch.sh\" implement-epic land --run {} --step {} --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits.{keep}",
        run.dir.display(),
        step.name
    )
}

pub(super) fn dashed(items: &[String]) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join(",")
    }
}

/// The values every brief template may use.
fn builtins(
    run: &Run,
    step: &Step,
    dir: &Path,
    description: &str,
    (round, next): (u32, u32),
    context: Option<&str>,
) -> [(&'static str, String); 17] {
    let context_line = context.map_or_else(String::new, |text| {
        format!("\n**Context**: {}", one_line(text))
    });
    let note = if step.note.is_empty() {
        "-"
    } else {
        &step.note
    };
    [
        ("step", step.name.clone()),
        ("epic", run.epic()),
        ("run", run.dir.display().to_string()),
        ("step_dir", dir.display().to_string()),
        (
            "issue",
            step.issue.clone().unwrap_or_else(|| "-".to_owned()),
        ),
        (
            "repo",
            step.issue
                .as_deref()
                .and_then(project_of)
                .unwrap_or("-")
                .to_owned(),
        ),
        (
            "project",
            step.issue
                .as_deref()
                .and_then(project_of)
                .unwrap_or("-")
                .to_owned(),
        ),
        // The session whose transcript `context` reads for the step's owner.
        ("session", run.session().0.to_string()),
        ("prs", dashed(&step.mr)),
        ("heads", dashed(&step.head)),
        ("description", description.to_owned()),
        ("round", round.to_string()),
        ("next", next.to_string()),
        (
            "note_line",
            format!("**The step's note**: {note}{context_line}"),
        ),
        ("context_line", context_line),
        ("start_line", start_line(step, next, fix_round(dir))),
        ("land_line", land_line(run, step)),
    ]
}

pub fn brief(args: &BriefArgs) -> Verb {
    brief_at(args, std::env::var("CLAUDE_PLUGIN_ROOT").ok().as_deref())
}

/// `brief` with the plugin `root` `scripts/larch.sh` exports: under protocol
/// 2 it replaces every `${CLAUDE_PLUGIN_ROOT}` of the template and the land
/// line, and leaves the values filled into them as they are.
///
/// # Errors
/// Under protocol 2, refuses a missing root or one a brief cannot quote.
pub fn brief_at(args: &BriefArgs, root: Option<&str>) -> Verb {
    let run = Run::open(&args.run)?;
    args.work.as_ref().map_or_else(
        || step_brief(&run, args, root),
        |qref| super::work::brief(&run, args, qref, root),
    )
}

/// What `brief --role implementer` refuses under protocol 2: version 58's
/// implementer went with protocol 1 (#9212).
const NO_IMPLEMENTER: &str = "no implementer under protocol 2: the owner writes the step's code";

/// [`brief_at`] for an agent of a step.
fn step_brief(run: &Run, args: &BriefArgs, root: Option<&str>) -> Verb {
    let role =
        brief::Role::parse(&args.role).ok_or_else(|| format!("unknown role `{}`", args.role))?;
    // #9212: version 58's briefs went with protocol 1; the protocol check
    // before each command refuses a run pinned to it before this.
    let protocol = run.protocol()?;
    if protocol != 2 {
        return Err(larch_core::implement_epic::settings::protocol_1_removed(
            &super::version::Identity::running().version,
        ));
    }
    if role == brief::Role::Implementer {
        return Err(NO_IMPLEMENTER.to_owned());
    }
    let root = root.ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    brief::check_root(root)?;
    let root = Some(root);
    let template = template_text(&args.template, role, root)?;
    let table = run.table()?;
    let step = named_step(&table, &args.step)?;
    let dir = run.step_dir(&args.step)?;
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for text in &args.values {
        let (key, value) = pair(text)?;
        values.insert(key, value);
    }
    let context = args.context_file.as_deref().map(read_file).transpose()?;
    let context = sized_context(args.size.as_deref(), context)?;
    let findings = args.findings_file.as_deref().map(read_file).transpose()?;
    place_files(
        args,
        &template,
        context.as_deref(),
        findings.as_deref(),
        &mut values,
    )?;
    let names = super::file_names(&dir);
    let (number, own_line) = if role == brief::Role::Owner {
        owner_number(args, step, &dir, &names, &template, &mut values)?
    } else {
        (args.number.unwrap_or(1), None)
    };
    // Protocol 2's reviewer CLIs' and fixer's briefs (#9192).
    let panel = super::panel_briefs::panel(
        args,
        (run, step),
        (&dir, &names),
        (role, protocol),
        &template,
        context.as_deref(),
        &values,
    )?;
    // Protocol 2's fixer starts only past the fixer limit, bound by the
    // owner's decisions, at most twice a round (#9175).
    let fixer_file = (role == brief::Role::Fixer)
        .then(|| super::fixing::fixer_brief((&dir, &names), args.number, &template, &mut values))
        .transpose()?;
    let description = panel
        .description
        .unwrap_or_else(|| brief::description(&args.step, role, number));
    let next = rounds::next_round(names.iter().map(String::as_str));
    let round = args.number.filter(|_| role.is_worker()).unwrap_or(next);
    let builtins = builtins(
        run,
        step,
        &dir,
        &description,
        (round, next),
        context.as_deref(),
    );
    place_builtins(&template, root, builtins, panel.values, &mut values)?;
    let attempt = fixer_file.as_ref().map(|(_, attempt)| *attempt);
    let at = (dir.as_path(), step.name.as_str());
    let clone_note = (role.is_worker() && template.contains("{{clone}}"))
        .then(|| super::fixing::place_clone(at, role, attempt, &panel.changes, &mut values))
        .transpose()?
        .flatten();
    if role == brief::Role::Owner {
        owner_values(run, step, &template, &mut values)?;
    }
    let filled = brief::fill(&template, &values, &["context", "findings"])?;
    let suffix = if number > 1 {
        format!("-{number}")
    } else {
        String::new()
    };
    let path = fixer_file
        .map(|(path, _)| path)
        .or_else(|| panel.file.map(|file| dir.join(file)))
        .unwrap_or_else(|| dir.join(format!("brief-{}{suffix}.md", role.word())));
    super::write_atomic(&path, &filled)?;
    if let Some(line) = own_line {
        run.log(&args.step, &line)?;
    }
    if matches!(role, brief::Role::Owner | brief::Role::Skill) {
        // The step now has an agent: it holds a slot until its hand-back.
        let _ = fs::remove_file(dir.join(HANDBACK_RECORDED));
        let mut lists = run.lists();
        larch_core::implement_epic::ops::add(&mut lists.running, &args.step);
        run.save_lists(&lists)?;
    }
    let mut lines = brief_lines(&path, &description, !role.is_panel());
    lines.extend(clone_note);
    Ok(Outcome::ok(lines))
}

/// Protocol 2's owner brief's values beyond the built-ins (#9207): the
/// issue's URL, read from the forge, and `<clone>` for the clone the owner
/// makes with `clone` after its brief.
///
/// # Errors
/// Refuses a step with no issue, and an issue the forge cannot read.
fn owner_values(
    run: &Run,
    step: &Step,
    template: &str,
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    // #9207: the owner makes its clones with `clone`, after its brief, so
    // its clone-call sentence names the one `clone` printed.
    if template.contains("{{clone}}") {
        values.insert("clone".to_owned(), "<clone>".to_owned());
    }
    if template.contains("{{issue_url}}") {
        values.insert(
            "issue_url".to_owned(),
            super::panel_briefs::issue_url(run, step)?,
        );
    }
    Ok(())
}

/// The template's text, its plugin root filled under protocol 2 (`root`
/// given), from [`owner_template`]'s file.
///
/// # Errors
/// Names a file that can't be read, and a root the brief cannot quote.
fn template_text(template: &Path, role: brief::Role, root: Option<&str>) -> Result<String, String> {
    let text = read_file(&owner_template(template, role, root.is_some()))?;
    match root {
        Some(root) => brief::fill_root(&text, root),
        None => Ok(text),
    }
}

/// The template an owner's brief is filled from: under protocol 2 (`v2`),
/// `references/owner.md` gives way to its `references/v2/owner.md` (#9207).
/// #9212 removed version 58's `references/owner.md`, but a session brief
/// filled before then still names it. Any other template, and every
/// template under protocol 1, is used as given.
fn owner_template(template: &Path, role: brief::Role, v2: bool) -> PathBuf {
    let parent = template.parent();
    let shipped = template.file_name().is_some_and(|name| name == "owner.md")
        && parent
            .and_then(Path::file_name)
            .is_some_and(|name| name == "references");
    let newer = parent.map(|parent| parent.join("v2/owner.md"));
    match newer {
        Some(newer) if v2 && role == brief::Role::Owner && shipped && newer.is_file() => newer,
        _ => template.to_path_buf(),
    }
}

/// What `brief` prints: the brief's path and description, then, for a brief
/// an Agent call runs, its model and prompt lines. A reviewer CLI's brief
/// goes to `review-cli --brief`, which runs the reviewer's pinned model, so
/// it gets neither.
pub(super) fn brief_lines(path: &Path, description: &str, agent: bool) -> Vec<String> {
    let mut lines = vec![
        format!("brief {}", path.display()),
        format!("description {description}"),
    ];
    if agent {
        lines.push("model opus".to_owned());
        lines.push(format!(
            "prompt {}",
            brief::prompt_line(&path.display().to_string())
        ));
    }
    lines
}

/// Puts each built-in the template uses into `values`, a protocol-2 brief's
/// `extra` value in its place, then each other `extra` value it uses; a
/// `--set` of the same name wins.
///
/// # Errors
/// Refuses a land line the plugin root cannot fill.
fn place_builtins(
    template: &str,
    root: Option<&str>,
    builtins: impl IntoIterator<Item = (&'static str, String)>,
    mut extra: BTreeMap<&'static str, String>,
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    for (key, value) in builtins {
        let value = extra.remove(key).unwrap_or(value);
        if template.contains(&format!("{{{{{key}}}}}")) {
            let value = match root {
                Some(root) if key == "land_line" => brief::fill_root(&value, root)?,
                _ => value,
            };
            values.entry(key.to_owned()).or_insert(value);
        } else {
            // A `--set` of a built-in name this template doesn't use, such as
            // the owner brief's `heads` for a fixer, is skipped like the
            // built-in itself; any other unused key is still refused.
            values.remove(key);
        }
    }
    for (key, value) in extra {
        if template.contains(&format!("{{{{{key}}}}}")) {
            values.entry(key.to_owned()).or_insert(value);
        } else {
            values.remove(key);
        }
    }
    Ok(())
}

/// Puts the given context and findings texts into `values` for the slots
/// the template has. A context the template has none of `{{context}}`,
/// `{{note_line}}`, and `{{context_line}}` for, or findings with no
/// `{{findings}}`, is refused, so a given file is never dropped without a
/// word.
///
/// # Errors
/// Refuses a text that asks for a history rewrite, and a text with no slot.
fn place_files(
    args: &BriefArgs,
    template: &str,
    context: Option<&str>,
    findings: Option<&str>,
    values: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    let context_flag = if args.context_file.is_some() {
        "--context-file"
    } else {
        "--size"
    };
    for (key, text, flag) in [
        ("context", context, context_flag),
        ("findings", findings, "--findings-file"),
    ] {
        if let Some(text) = text {
            brief::refuse_rewrite_in(key, text)?;
            if template.contains(&format!("{{{{{key}}}}}")) {
                values.insert(key.to_owned(), text.to_owned());
            } else if key == "findings"
                || !(template.contains("{{note_line}}") || template.contains("{{context_line}}"))
            {
                let slots = if key == "context" {
                    "`{{context}}`, `{{note_line}}`, or `{{context_line}}`"
                } else {
                    "`{{findings}}`"
                };
                return Err(format!(
                    "brief {flag}: the {} template has no {slots} to hold it",
                    args.role
                ));
            }
        }
    }
    Ok(())
}

/// The context text with its `size: <words>` line first when `--size` is
/// given.
///
/// # Errors
/// Refuses a size `brief::size_line` refuses.
fn sized_context(size: Option<&str>, context: Option<String>) -> Result<Option<String>, String> {
    let Some(words) = size else {
        return Ok(context);
    };
    let line = brief::size_line(words)?;
    Ok(Some(context.map_or_else(
        || format!("{line}\n"),
        |text| format!("{line}\n{text}"),
    )))
}

/// A new owner's number and its `own` log line. A `next-phase` file's start
/// line also fills `{{start_line}}`, and a `--set start_line` is refused.
///
/// # Errors
/// Refuses a reason the protocol refuses, a `--set start_line` beside a
/// `next-phase` file, and a `next-phase` file that does not parse.
fn owner_number(
    args: &BriefArgs,
    step: &Step,
    dir: &Path,
    names: &[String],
    template: &str,
    values: &mut BTreeMap<String, String>,
) -> Result<(u32, Option<String>), String> {
    let log = fs::read_to_string(dir.join("log.md")).unwrap_or_default();
    let (number, line, start) = owner_v2(step, dir, names, &log, args.why.as_deref())?;
    if let Some(start) = start {
        if values.contains_key("start_line") {
            return Err(format!(
                "the start line comes from {} under --why more: drop --set start_line",
                dir.join("next-phase").display()
            ));
        }
        if template.contains("{{start_line}}") {
            values.insert("start_line".to_owned(), start);
        }
    }
    Ok((number, line))
}

/// Protocol 2's new owner: its number, its `own` note when it has a reason,
/// and the start line a `next-phase` file gives it.
///
/// # Errors
/// Refuses a reason that breaks its form, a missing one for an owner with a
/// predecessor, and a `next-phase` file that does not parse.
fn owner_v2(
    step: &Step,
    dir: &Path,
    names: &[String],
    log: &str,
    why: Option<&str>,
) -> Result<(u32, Option<String>, Option<String>), String> {
    let briefs: Vec<(u32, &str)> = names
        .iter()
        .filter_map(|name| brief::owner_brief_number(name).map(|n| (n, name.as_str())))
        .collect();
    let predecessor =
        step.state != StepState::Todo || !briefs.is_empty() || brief::logged_work(log);
    let reason = brief::owner_reason_v2(why, predecessor)?;
    let numbers: Vec<u32> = briefs.iter().map(|(n, _)| *n).collect();
    let number = brief::owners_seen(log, &numbers) + 1;
    let word = reason.as_deref().and_then(|why| why.split(' ').next());
    let start = next_phase_start(dir, word, &briefs, step)?;
    let line = reason.map(|reason| {
        timeline::line(
            &utc_now(),
            "note",
            &timeline::Own { number, reason }.to_string(),
        )
    });
    Ok((number, line, start))
}

/// Protocol 2: the start line a `next-phase` file gives a new owner started
/// `--why more`, or `--why stale` when the file is newer than every other
/// owner's brief in the step directory; `None` without one.
///
/// # Errors
/// Names a `next-phase` file that does not parse.
fn next_phase_start(
    dir: &Path,
    why: Option<&str>,
    briefs: &[(u32, &str)],
    step: &Step,
) -> Result<Option<String>, String> {
    let path = dir.join("next-phase");
    let Ok(written) = fs::metadata(&path).and_then(|meta| meta.modified()) else {
        return Ok(None);
    };
    let counts = match why {
        Some("more") => true,
        Some("stale") => briefs.iter().all(|(_, name)| {
            fs::metadata(dir.join(name))
                .and_then(|meta| meta.modified())
                .is_ok_and(|brief| written > brief)
        }),
        _ => false,
    };
    if !counts {
        return Ok(None);
    }
    let next = brief::NextPhase::parse_file(&read_file(&path)?)
        .map_err(|why| format!("{}: {why}", path.display()))?;
    Ok(Some(next.start_line(
        &dir.display().to_string(),
        &step.mr,
        &step.head,
    )))
}

/// Keep the phase a `more` hand-back names for the step's next owner in
/// `<step dir>/next-phase` (the phase on line 1, its advice on line 2), and
/// remove the file for any other hand-back, so no later owner reads a phase
/// gone by.
///
/// # Errors
/// Names the file that could not be written or removed.
pub fn keep_next_phase(
    dir: &Path,
    verdict: Verdict,
    next: Option<&brief::NextPhase>,
) -> Result<(), String> {
    let path = dir.join("next-phase");
    match next {
        Some(next) if verdict == Verdict::More => super::write_atomic(&path, &next.render_file()),
        _ => larch_adapters::remove_file_if_present(&path),
    }
}

pub fn log(args: &LogArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    if protocol == 2 && args.phase == "risk" {
        let table = run.table()?;
        let note = table.get(&args.step).map_or("", |step| step.note.as_str());
        risk::check(&args.text, note)?;
    }
    timeline::check(protocol, &args.phase, &args.text)?;
    run.log(
        &args.step,
        &waiting::log_line(&utc_now(), &args.phase, &args.text),
    )?;
    Ok(Outcome::ok(Vec::new()))
}

/// Print a step's review panel: by the last risk line of its log, then each
/// `--add` reviewer once.
///
/// # Errors
/// Refuses a reviewer the pins file does not list, a step with no risk
/// line, and a log that exists but cannot be read.
pub fn panel(args: &PanelArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let added = if args.add.is_empty() {
        Vec::new()
    } else {
        let pins = super::reviewers::read_pins(
            larch_core::implement_epic::settings::reviewers_setting(super::bindings::env),
        )?;
        risk::reviewers(&args.add, &pins)?
    };
    if !larch_core::implement_epic::is_token(&args.step) {
        return Err(format!("`{}` is not a step name", args.step));
    }
    // A step with no log has no risk; any other read failure is
    // an error, not an absent risk.
    let path = run.dir.join("steps").join(&args.step).join("log.md");
    let log = read_optional_file(&path)?;
    let level = risk::last_risk(&log)
        .ok_or_else(|| risk::no_risk(&args.step))?
        .level;
    let panel = risk::panel(level, &added);
    // A round's record names the panel the step was given.
    if risk::last_panel(&log).as_ref() != Some(&panel) {
        let line = waiting::log_line(&utc_now(), "note", &risk::panel_note(&panel));
        run.log(&args.step, &line)?;
    }
    Ok(Outcome::ok(vec![risk::panel_line(&panel)]))
}

/// The deadline the step's newest agent was given, `None` before its first:
/// a deadline from before that agent's brief is a predecessor's.
fn given_deadline(dir: &Path) -> Option<watch::Deadline> {
    let path = dir.join("deadline");
    let text = fs::read_to_string(&path).ok()?;
    let given = watch::Deadline::parse(&text, super::watching::mtime(&path)?)?;
    let briefed = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("brief-own") || name.starts_with("brief-skill")
        })
        .filter_map(|entry| super::watching::mtime(&entry.path()))
        .max();
    briefed
        .is_none_or(|briefed| briefed <= given.cutoff)
        .then_some(given)
}

/// The time a new owner starts at: a second after that of its predecessor's
/// hand-back in `dir`, waited for where the two are the same, so the cutoff
/// tells them apart and is never in the future.
fn owner_start(dir: &Path) -> i64 {
    let handback = super::watching::mtime(&dir.join("handback.md"));
    loop {
        let now = Pace::real().now();
        if handback != Some(now) {
            return now;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// `deadline`: a new owner's first deadline, or more time for the owner under
/// way, whose hand-back written since its start is named instead, by the
/// watcher's own test.
pub fn deadline(args: &DeadlineArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let minutes = watch::deadline_minutes(args.minutes, args.ci);
    let dir = run.step_dir(&args.step)?;
    let next = match given_deadline(&dir) {
        Some(given) if given.handed_back(super::watching::mtime(&dir.join("handback.md"))) => {
            return Ok(Outcome::ok(vec![format!("handback {}", args.step)]));
        }
        Some(given) => {
            let now = Pace::real().now();
            given.renewed(now, minutes, now)
        }
        None => watch::Deadline::new(owner_start(&dir), minutes),
    };
    super::write_atomic(&dir.join("deadline"), &next.text())?;
    Ok(Outcome::ok(vec![format!(
        "deadline {} {}",
        args.step,
        larch_core::implement_epic::utc_seconds(next.due)
    )]))
}

/// `record`: the owner's hand-back in the form of the run's protocol, checked
/// whole before anything changes. Under protocol 2 it is recorded once, or
/// with a clear remainder ([`super::recording`]).
pub fn record(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let dir = run.step_dir(&args.step)?;
    if run.protocol()? == 2 {
        return super::recording::record(&run, &args.step, &dir);
    }
    let handback = parse_owner(&read_file(&dir.join("handback.md"))?, &args.step)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        record_handback(forge, &run, &handback, &dir).await
    })
}

async fn record_handback(
    forge: &dyn RunForge,
    run: &Run,
    handback: &OwnerHandback,
    dir: &Path,
) -> Verb {
    if let Some(pr) = &handback.done_by {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        if change.state != ChangeState::Merged {
            return Err(format!("{pr} is not merged"));
        }
    }
    let lock = StateLock::take(run, &handback.step)?;
    let mut table = run.table()?;
    let mut lists = run.lists();
    let mut rows = run.waiting()?;
    let issue = table
        .get(&handback.step)
        .and_then(|step| step.issue.clone());
    let recorded = record_owner(&mut table, &mut lists, handback, &utc_now())?;
    if let Some(row) = &recorded.approval {
        let added = waiting::add(
            &mut rows,
            row.kind,
            &row.reference,
            &row.holds,
            &row.why,
            &row.since,
            0,
        )?;
        write_logs(run, &added.logs)?;
    }
    run.save_table(&table)?;
    run.save_lists(&lists)?;
    run.save_waiting(&rows)?;
    drop(lock);
    mark_handed_back(run, dir)?;
    let _ = fs::remove_file(dir.join("deadline"));
    let _ = fs::remove_file(dir.join("fix-round"));
    let mut lines = recorded.lines;
    if let (Some(pr), Some(issue)) = (&recorded.already_done, &issue) {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| error.to_string())?;
        let commit = change.merge_commit.unwrap_or_else(|| "-".to_owned());
        let text = format!(
            "Done already by {pr} (merge commit {commit}); step `{}` of the epic records it.",
            handback.step
        );
        forge
            .post_comment(issue, &text)
            .await
            .map_err(|error| error.to_string())?;
        let status = shared_status(&table, issue);
        lines.insert(0, write_status(forge, issue, status).await);
    }
    Ok(Outcome::ok(lines))
}

pub(super) fn write_logs(run: &Run, logs: &[waiting::LogLine]) -> Result<(), String> {
    for log in logs {
        run.log(&log.step, &log.line)?;
    }
    Ok(())
}

/// `check-worker`: a reviewer's `findings` file checked by its counts;
/// `answers` by its grammar, against `--findings` and `--decisions`
/// (#9182); `--kind compiled` checks a round's compiled list against the
/// tally (#9187), and `--kind checked` a reviewer's check of a round of
/// fixes (#9188). Version 58's answers by counts and its findings' review
/// evidence went with protocol 1 (#9212).
pub fn check_worker(args: &CheckWorkerArgs) -> Verb {
    let Some(file) = &args.file else {
        let (Some(dir), Some(round)) = (&args.dir, args.round) else {
            unreachable!("clap requires --file unless --dir and --round are given");
        };
        return check_compiled(dir, round, &args.kind);
    };
    if args.kind == "checked" {
        return super::checks::check_checked(args, file);
    }
    if args.blocking.is_some() || args.not_blocking.is_some() || args.only.is_some() {
        return Err(
            "--blocking, --not-blocking and --only are protocol 2's --kind checked".to_owned(),
        );
    }
    if args.kind == "answers" {
        return check_answers(args, file);
    }
    if args.fixed.is_some()
        || args.disputed.is_some()
        || args.later.is_some()
        || args.findings.is_some()
    {
        return Err(
            "--fixed, --disputed, --later and --findings are protocol 2's answers'".to_owned(),
        );
    }
    let text = if file.exists() {
        read_file(file)?
    } else {
        return Err(format!("{} does not exist", file.display()));
    };
    let counts: Vec<usize> = args
        .counts
        .as_deref()
        .ok_or_else(|| "check-worker needs --counts".to_owned())?
        .split(',')
        .map(|count| {
            count
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("`{count}` is not a count"))
        })
        .collect::<Result<_, _>>()?;
    let claim = match (args.kind.as_str(), counts.as_slice()) {
        ("findings", [blocking, not_blocking]) => WorkerClaim::Findings {
            blocking: *blocking,
            not_blocking: *not_blocking,
        },
        _ => return Err(KINDS.to_owned()),
    };
    check_counts(&text, claim)?;
    Ok(Outcome::ok(vec!["ok".to_owned()]))
}

/// The refusal of a kind `check-worker` does not know.
pub(super) const KINDS: &str =
    "findings takes 2 counts; answers, compiled and checked take their own flags";

/// `check-worker --kind compiled --dir <step dir> --round <n>` (protocol 2):
/// check `findings-<n>.md` against the tally of `settle`, then append the
/// round's records to the step's log, each once. The run is the step
/// directory's `<run>/steps/<step>`.
fn check_compiled(dir: &Path, round: u32, kind: &str) -> Verb {
    let (run, step) = step_of(dir)?;
    let step = step.as_str();
    if run.protocol()? != 2 || kind != "compiled" {
        return Err(KINDS.to_owned());
    }
    let migrated = super::checkpoint::migrated(&run, step);
    let compiled = compiled::check(round, &settle_files(dir)?, migrated)
        .map_err(|faults| faults.join("; "))?;
    for note in &compiled.notes {
        note_once(&run, step, note)?;
    }
    Ok(Outcome::ok(vec![format!(
        "findings-{round}.md: {} blocking, {} not blocking",
        compiled.blocking, compiled.not_blocking
    )]))
}

/// The run and step of a step directory, `<run>/steps/<step>`.
///
/// # Errors
/// Refuses a directory that is no step directory of a run.
pub(super) fn step_of(dir: &Path) -> Result<(Run, String), String> {
    let no_step = || format!("{} is no step directory of a run", dir.display());
    let step = dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(no_step)?;
    let run = dir
        .parent()
        .filter(|steps| steps.file_name().is_some_and(|name| name == "steps"))
        .and_then(Path::parent)
        .ok_or_else(no_step)?;
    let run = Run::open(run).map_err(|_| no_step())?;
    Ok((run, step.to_owned()))
}

/// Append `text` to the step's log as a `note`, unless a note of that text
/// is there already: a round's records (`findings`, `panel`, `checked`) are
/// written once.
///
/// # Errors
/// Refuses a text that breaks its note form, and names a log that cannot be
/// read or written.
pub(super) fn note_once(run: &Run, step: &str, text: &str) -> Result<(), String> {
    timeline::check(2, "note", text)?;
    let path = run.step_dir(step)?.join("log.md");
    let log = match fs::read_to_string(&path) {
        Ok(log) => log,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let (entries, _) = timeline::parse_timeline(&format!("### step\n{log}"));
    if entries
        .iter()
        .any(|entry| entry.phase == "note" && entry.text == text)
    {
        return Ok(());
    }
    run.log(step, &waiting::log_line(&utc_now(), "note", text))
}

/// Protocol 2's `check-worker --kind answers`: every fault on its own line,
/// exit 1; nothing is recorded or posted.
fn check_answers(args: &CheckWorkerArgs, file: &Path) -> Verb {
    if args.counts.is_some() {
        return Err(
            "protocol 2's answers take --fixed, --disputed and --later, not --counts".to_owned(),
        );
    }
    let (Some(fixed), Some(disputed), Some(later)) = (args.fixed, args.disputed, args.later) else {
        return Err("protocol 2's answers need --fixed, --disputed and --later".to_owned());
    };
    if let (Some(run), Some(step)) = (&args.run, &args.step) {
        Run::open(run)?.step_dir(step)?;
    }
    let name = file.file_name().map_or_else(
        || file.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let text = match read_worker_file(file)? {
        Ok(text) => text,
        Err(missing) => return Ok(missing),
    };
    let findings = args.findings.as_deref().map(read_file).transpose()?;
    let decisions = args.decisions.as_deref().map(read_file).transpose()?;
    let claim = answers::Counts {
        fixed,
        disputed,
        later,
    };
    let panel = match args.findings.as_deref() {
        Some(path) => panel_later(path, &text)?,
        None => Vec::new(),
    };
    match answers::check(&text, claim, findings.as_deref(), decisions.as_deref()) {
        Ok(counts) if panel.is_empty() => {
            let (faults, unread) = landing_answers(args, &text)?;
            if !faults.is_empty() {
                return Ok(Outcome::with_code(faults, 1));
            }
            let mut lines = vec![format!(
                "{name}: {} fixed, {} disputed, {} later",
                counts.fixed, counts.disputed, counts.later
            )];
            lines.extend(unread);
            Ok(Outcome::ok(lines))
        }
        Ok(_) => Ok(Outcome::with_code(panel, 1)),
        Err(mut faults) => {
            faults.extend(panel);
            Ok(Outcome::with_code(faults, 1))
        }
    }
}

/// With `--prs`, what the landing would refuse of the answers at the PRs'
/// heads now, and the resolutions it would hold for a reading (#9910).
fn landing_answers(
    args: &CheckWorkerArgs,
    text: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let (Some(prs), Some(run), Some(step)) = (&args.prs, &args.run, &args.step) else {
        return Ok(Default::default());
    };
    let round = args
        .findings
        .as_deref()
        .and_then(Path::file_name)
        .and_then(|name| larch_core::implement_epic::reviewed::list_round(name.to_str()?))
        .ok_or("--prs needs --findings <step dir>/findings-<n>.md")?;
    let run = Run::open(run)?;
    let table = run.table()?;
    let step = named_step(&table, step)?;
    with_forge(&run.epic(), async |forge, _| {
        let prs = larch_core::implement_epic::clone::parse_prs(prs, forge.kind())?;
        super::reviewing::answered(forge, &run, step, &prs, (round, text)).await
    })
}

/// Rule 6 of the caps (#9189): the faults of `later` answers to a panel
/// round's list, `findings` a step directory's `findings-<p>.md`.
fn panel_later(findings: &Path, text: &str) -> Result<Vec<String>, String> {
    let round = findings
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("findings-")?.strip_suffix(".md"))
        .and_then(|round| round.parse::<u32>().ok());
    let Some(round) = round else {
        return Ok(Vec::new());
    };
    let dir = findings
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let later = answers::later_numbers(text, false);
    if later.is_empty() {
        return Ok(Vec::new());
    }
    Ok(caps::panel_later_faults(
        &settle_files(dir)?,
        round,
        &later,
        "answer",
    ))
}

/// The text of a file `check-worker` checks, or, when it is missing, the
/// exit-1 outcome that says so.
pub(super) fn read_worker_file(file: &Path) -> Result<Result<String, Outcome>, String> {
    if !file.exists() {
        return Ok(Err(Outcome::with_code(
            vec![format!("{} does not exist", file.display())],
            1,
        )));
    }
    read_file(file).map(Ok)
}

/// The files `settle` reads, by name, in one scan of the step directory.
pub(super) fn settle_files(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if tally::reads(&name) && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            files.insert(name, read_file(&entry.path())?);
        }
    }
    Ok(files)
}

/// `settle` (#9185): read the round's triage, findings and vote files in
/// one scan of the step directory, then tally them. A step the run's
/// migration line names counts its version-58 rounds toward its cap (#9141).
pub fn settle(args: &SettleArgs) -> Verb {
    let migrated =
        step_of(&args.dir).is_ok_and(|(run, step)| super::checkpoint::migrated(&run, &step));
    tally::settle(args.round, &settle_files(&args.dir)?, migrated)
        .map(Outcome::ok)
        .map_err(|faults| faults.join("; "))
}

pub(super) fn log_anomaly(
    run: &Run,
    what: &str,
    place: &str,
    instead: &str,
    filed: &str,
) -> Result<u32, String> {
    let text = run.read("anomalies.md");
    let number = next_anomaly(&text);
    let mut updated = text;
    if !updated.is_empty() && !updated.ends_with("\n\n") {
        updated.push('\n');
    }
    updated.push_str(&anomaly_entry(number, what, place, instead, filed));
    run.write("anomalies.md", &updated)?;
    Ok(number)
}

pub fn skill_record(args: &StepOnlyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    let dir = run.step_dir(&args.step)?;
    let file = dir.join("handback.md");
    let text = read_file(&file)?;
    let handback = skill_step::parse_for(&text, &args.step, protocol)?;
    run.waiting()?;
    let mut lines = Vec::new();
    let whole = protocol == 2 && handback.finished;
    let read_states = if whole {
        let prs: Vec<String> = handback
            .merged
            .iter()
            .chain(&handback.waiting)
            .cloned()
            .collect();
        let (states, read) = if prs.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            with_forge(&run.epic(), async |forge, _| {
                Ok(read_pr_states(forge, &prs).await)
            })?
        };
        lines.extend(read);
        states
    } else {
        Vec::new()
    };
    let _lock = StateLock::take(&run, &args.step)?;
    let mut table = run.table()?;
    let mut lists = run.lists();
    let mut rows = run.waiting()?;
    let moved = run.moved()?;
    let next = if whole {
        skill_step::record_read(
            &mut table,
            &mut lists,
            &mut rows,
            &moved,
            &handback,
            &read_states,
            &utc_now(),
        )?
    } else {
        skill_step::record(
            &mut table,
            &mut lists,
            &mut rows,
            &moved,
            &handback,
            &utc_now(),
        )?
    };
    let past = table
        .get(&args.step)
        .is_some_and(|step| is_past(step.state));
    if protocol == 2 && past {
        refuse_hiding(&run, &args.step, text.as_bytes())?;
    }
    run.save_table(&table)?;
    run.save_lists(&lists)?;
    run.save_waiting(&rows)?;
    if protocol == 2 {
        let row = handback.row(&skill_agent(&dir, &args.step));
        let path = dir.join(reports::HANDBACK_LEDGER);
        let ledger = fs::read_to_string(&path).unwrap_or_default();
        super::write_atomic(
            &path,
            &reports::add_ledger_row(&ledger, &reports::HANDBACK_COLUMNS, &row[1..]),
        )?;
    }
    if protocol == 2 {
        let line = RecordLine {
            digest: digest(text.as_bytes()),
            path: file.display().to_string(),
            verdict: handback.verdict().to_owned(),
            when: jiff::Timestamp::now(),
        };
        keep_line(&dir, &line)?;
    }
    mark_handed_back(&run, &dir)?;
    lines.push(next);
    Ok(Outcome::ok(lines))
}

/// Each PR's state as the forge gives it (`merged`, `open`, `closed`, or `-`
/// when it cannot be read), and its `mr <PR> <state> <URL>` or
/// `mr <PR> - <why>` line.
async fn read_pr_states(forge: &dyn RunForge, prs: &[String]) -> (Vec<String>, Vec<String>) {
    let mut states = Vec::new();
    let mut lines = Vec::new();
    for pr in prs {
        match forge.read_change(pr).await {
            Ok(change) => {
                let state = match change.state {
                    ChangeState::Merged => "merged",
                    ChangeState::Open => "open",
                    ChangeState::Closed => "closed",
                };
                lines.push(format!("mr {pr} {state} {}", change.url));
                states.push(state.to_owned());
            }
            Err(error) => {
                lines.push(format!("mr {pr} - {}", one_line(&error.to_string())));
                states.push("-".to_owned());
            }
        }
    }
    (states, lines)
}

/// The description of the skill step's latest agent: `<step> skill`, or
/// `<step> skill <n>` for the highest `brief-skill-<n>.md` in its directory.
pub(super) fn skill_agent(dir: &Path, step: &str) -> String {
    brief::description(step, brief::Role::Skill, skill_brief_number(dir))
}

/// The number of the skill step's latest agent's brief: `n` for the highest
/// `brief-skill-<n>.md` in its directory, else 1 (`brief-skill.md`).
fn skill_brief_number(dir: &Path) -> u32 {
    super::file_names(dir)
        .iter()
        .filter_map(|name| {
            name.strip_prefix("brief-skill-")?
                .strip_suffix(".md")?
                .parse::<u32>()
                .ok()
        })
        .max()
        .unwrap_or(1)
}

/// Whether the step's directory shows that a skill agent of the step was
/// given its Agent call (#9208): `called`, which the skill-step brief has
/// every agent write first, before it runs or resumes its skill; a
/// `handback.md` it wrote, recorded or not; a file the brief has it keep
/// (`skill-run`, `targets`, `stopped`); a report gathered or relayed; or a
/// finish agent's brief, which follows a first agent's `finished: no`.
/// `brief --role skill` and `step start` write none of these, and an agent
/// writes `called` before its skill starts, so a step with none of them
/// never had its skill started and may go back to `todo`.
fn skill_agent_called(dir: &Path) -> bool {
    [
        "called",
        "handback.md",
        "skill-run",
        "targets",
        "stopped",
        "reports",
        "reports.md",
        "relayed.md",
    ]
    .iter()
    .any(|name| dir.join(name).exists())
        || skill_brief_number(dir) > 1
}

pub fn found(args: &FoundArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let kind =
        FoundKind::parse(&args.kind).ok_or_else(|| format!("unknown kind `{}`", args.kind))?;
    let protocol = run.protocol()?;
    if protocol != 2 {
        refuse_protocol_two_options(args)?;
    }
    let body = read_file(&args.body_file)?;
    let epic = run.epic();
    with_forge(&epic, async |forge, _| {
        if protocol == 2 {
            finding::file_found(forge, &run, args, kind, &body).await
        } else {
            file_found(forge, &run, args, kind, &body).await
        }
    })
}

/// Under protocol 1 `found` takes what version 58 took.
fn refuse_protocol_two_options(args: &FoundArgs) -> Result<(), String> {
    for (option, given) in [
        ("against", args.against.is_some()),
        ("labels", args.labels.is_some()),
        ("name", args.name.is_some()),
        ("blocked-by", args.blocked_by.is_some()),
        ("merge-after", args.merge_after.is_some()),
        ("issue", args.issue.is_some()),
    ] {
        if given {
            return Err(format!("`--{option}` is protocol 2's"));
        }
    }
    Ok(())
}

/// The line of protocol 1's `found` whose add of `issue` the forge
/// refused. A refusal for the child limit or another parent marks the epic
/// once and asks nothing (#9356); an issue already a child needs no line;
/// any other refusal asks, holding `step`.
///
/// # Errors
/// Fails when the found rows or the question can't be written.
async fn refused_add(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    issue: &str,
    error: &Failure,
) -> Result<Option<String>, String> {
    let epic = run.epic();
    if let Some(why) = NotChild::of(error.kind) {
        match finding::a_child(forge, &epic, issue).await {
            Ok(true) => return Ok(None),
            Ok(false) => {
                let unmarked = unadopt(forge, run, &epic, issue, why).await?;
                return Ok(Some(not_adopted_line(step, issue, why, unmarked)));
            }
            Err(_) => {}
        }
    }
    add_question(
        run,
        &[step.to_owned()],
        &format!("{issue} not adopted: {error}"),
    )?;
    Ok(Some(format!("differs {step} {issue} not adopted: {error}")))
}

/// `found` under protocol 1, as version 58 files.
async fn file_found(
    forge: &dyn RunForge,
    run: &Run,
    args: &FoundArgs,
    kind: FoundKind,
    body: &str,
) -> Verb {
    let epic = run.epic();
    run.table()?;
    // A person row or a refused add's question is written after the issue.
    question_reads(run)?;
    let mut lines = Vec::new();
    let existing = forge
        .find_open_issue(&args.project, &args.title)
        .await
        .map_err(|error| error.to_string())?;
    let issue = if let Some(issue) = existing {
        forge
            .post_comment(&issue, body)
            .await
            .map_err(|error| error.to_string())?;
        lines.push(format!("commented {issue}"));
        issue
    } else {
        let labels = if kind == FoundKind::Bug {
            vec!["bug".to_owned()]
        } else {
            Vec::new()
        };
        forge
            .create_issue(&args.project, &args.title, body, &labels)
            .await
            .map_err(|error| error.to_string())?
    };
    let refused = forge.add_child(&epic, &issue).await.err();
    let mut found_rows = run.found()?;
    if !found_rows.iter().any(|row| row.issue == issue) {
        found_rows.push(FoundRow::new(&issue, &args.step, args.bug_of.as_deref()));
        run.save_found(&found_rows)?;
    }
    if let Some(error) = refused {
        lines.extend(refused_add(forge, run, &args.step, &issue, &error).await?);
    }
    let _lock = StateLock::take(run, "found")?;
    let mut table = run.table()?;
    if !table.sharing(&issue).is_empty() {
        lines.push(format!("found {} {issue} -", args.kind));
        return Ok(Outcome::ok(lines));
    }
    let step = found_step(kind, &issue, &table)?;
    let name = step.name.clone();
    add_step(&mut table, step, true)?;
    run.save_table(&table)?;
    if kind == FoundKind::Person {
        let mut rows = run.waiting()?;
        let holds = list(args.holds.as_deref().unwrap_or("-"));
        let added = waiting::add(
            &mut rows,
            WaitingKind::Person,
            &name,
            &holds,
            &args.title,
            &utc_now(),
            0,
        )?;
        write_logs(run, &added.logs)?;
        run.save_waiting(&rows)?;
    }
    lines.push(format!("found {} {issue} {name}", args.kind));
    Ok(Outcome::ok(lines))
}

/// The run's question counter, 0 when there is none.
///
/// # Errors
/// Names `questions` when it is there but can't be read.
pub(super) fn questions_given(run: &Run) -> Result<u32, String> {
    Ok(run.read_kept("questions")?.trim().parse().unwrap_or(0))
}

/// Raise the run's question counter to a question ref's number.
pub(super) fn keep_count(run: &Run, reference: &str) -> Result<(), String> {
    if let Some(number) = waiting::question_number(reference) {
        run.write(
            "questions",
            &format!("{}\n", number.max(questions_given(run)?)),
        )?;
    }
    Ok(())
}

fn note_question(run: &Run, added: &waiting::Added) -> Result<(), String> {
    keep_count(run, &added.reference)?;
    write_logs(run, &added.logs)
}

pub fn move_out(args: &MoveArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let epic = run.epic();
    let table = run.table()?;
    let step = table
        .get(&args.step)
        .ok_or_else(|| format!("no step `{}`", args.step))?;
    let issue = step
        .issue
        .clone()
        .ok_or("a step with no issue cannot move")?;
    if step.state != StepState::Todo || !step.mr.is_empty() {
        return Err("only a todo step with no PR can move".to_owned());
    }
    if table.steps.iter().any(|other| {
        other
            .blocked_by
            .iter()
            .chain(&other.merge_after)
            .any(|item| reference_step(item).0 == args.step)
    }) {
        return Err("another step depends on it".to_owned());
    }
    if table.sharing(&issue).len() > 1 || issue == epic || args.to.as_deref() == Some(epic.as_str())
    {
        return Err("a shared issue or the run's own epic cannot move".to_owned());
    }
    with_forge(&epic, async |forge, _| {
        forge
            .remove_child(&epic, &issue)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(to) = &args.to {
            forge
                .add_child(to, &issue)
                .await
                .map_err(|error| error.to_string())?;
        }
        let _lock = StateLock::take(&run, &args.step)?;
        let mut table = run.table()?;
        table.steps.retain(|step| step.name != args.step);
        run.save_table(&table)?;
        let mut moved = run.moved()?;
        moved.push(MovedRow {
            issue: issue.clone(),
            to: args.to.clone(),
        });
        run.save_moved(&moved)?;
        Ok(Outcome::ok(vec![format!(
            "moved {issue} {}",
            args.to.as_deref().unwrap_or("-")
        )]))
    })
}

pub fn anomaly(args: &AnomalyArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let settings = Run::settings()?;
    let Some(repo) = settings.skill_bugs_repo else {
        let number = log_anomaly(
            &run,
            &args.what,
            &args.place,
            &args.instead,
            "- SKILL_BUGS_REPO is unset; named in the hand-back",
        )?;
        return Ok(Outcome::ok(vec![format!("anomaly A{number} -")]));
    };
    with_forge(&run.epic(), async |forge, _| {
        let title = format!("/implement-epic: {}", one_line(&args.what));
        let body = format!(
            "What: {}\nWhere: {}\nInstead: {}\n",
            args.what, args.place, args.instead
        );
        let filed = forge
            .create_issue(&repo, &title, &body, &["bug".to_owned()])
            .await
            .map_err(|error| error.to_string())?;
        let number = log_anomaly(&run, &args.what, &args.place, &args.instead, &filed)?;
        Ok(Outcome::ok(vec![format!("anomaly A{number} {filed}")]))
    })
}

pub fn waiting_add(args: &WaitingAddArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let protocol = run.protocol()?;
    let kind = WaitingKind::parse(&args.kind)
        .filter(|kind| protocol == 2 || *kind != WaitingKind::Author)
        .ok_or_else(|| format!("unknown kind `{}`", args.kind))?;
    if protocol == 2 {
        if let Some(pr) = &args.lift {
            return super::lifting::add(&run, kind, args, pr, &Pace::real());
        }
        return super::waitlist::waiting_add(&run, kind, args);
    }
    if args.lift.is_some() {
        return Err("--lift binds a question to a PR, which only protocol 2 does".to_owned());
    }
    let mut rows = run.waiting()?;
    let added = waiting::add(
        &mut rows,
        kind,
        &args.reference,
        &list(&args.holds),
        &args.why,
        &utc_now(),
        questions_given(&run)?,
    )?;
    run.save_waiting(&rows)?;
    note_question(&run, &added)?;
    let verb = if added.added { "added" } else { "kept" };
    Ok(Outcome::ok(vec![format!(
        "waiting {} {verb}",
        added.reference
    )]))
}

/// Check an `author` row (protocol 2): its ref is a PR in the epic's forge's
/// form and no issue the run knows (on GitHub an issue has a PR's form), and
/// it holds a step.
pub(super) fn check_author(run: &Run, reference: &str, holds: &[String]) -> Result<(), String> {
    const NOT_A_PR: &str = "waiting-add refused: an author's ref is its PR";
    let epic = run.epic();
    let separator = if is_gitlab(&epic) { '!' } else { '#' };
    let Some(parts) = reference_parts(reference, separator) else {
        return Err(NOT_A_PR.to_owned());
    };
    let table = run.table()?;
    let found = run.found()?;
    let moved = run.moved()?;
    let mut issues = std::iter::once(epic.as_str())
        .chain(table.steps.iter().filter_map(|step| step.issue.as_deref()))
        .chain(found.iter().map(|row| row.issue.as_str()))
        .chain(moved.iter().map(|row| row.issue.as_str()));
    if issues.any(|issue| reference_parts(issue, separator) == Some(parts)) {
        return Err(NOT_A_PR.to_owned());
    }
    if holds.is_empty() {
        return Err("an author row holds the agreed steps whose PR it is".to_owned());
    }
    Ok(())
}

pub fn waiting_settle(args: &WaitingSettleArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? == 2 {
        if let Some(pr) = &args.lift {
            if args.answer.is_some() {
                return Err("--answer: a lift settles on the operator's recorded words".to_owned());
            }
            return super::lifting::settle(&run, &args.reference, pr, &Pace::real());
        }
        return settle_two(
            &run,
            &args.reference,
            args.answer.as_deref(),
            args.withdrawn.as_deref(),
            &Pace::real(),
        );
    }
    if args.lift.is_some() {
        return Err("--lift settles a lift question, which only protocol 2 asks".to_owned());
    }
    let mut rows = run.waiting()?;
    let mut parked = parked(&run)?;
    let answer = args.answer.as_deref().unwrap_or("-");
    let (row, logs) = waiting::settle(&mut rows, &args.reference, answer, &utc_now())?;
    run.save_waiting(&rows)?;
    write_logs(&run, &logs)?;
    park(&run, &mut parked, &row.holds)?;
    Ok(Outcome::ok(vec![format!("settled {}", row.reference)]))
}

/// Protocol 2's `waiting-settle` (#9159): a question row's answer is the
/// operator's words `loop-answer` recorded in the loop's `answered.tsv`,
/// taken and marked used under the loop's ledger lock; `--answer` is
/// refused for it. A person row's recorded answer is marked used the same
/// way (#9408). No row records a given answer, so `--answer` is refused
/// for every row. With no recorded answer, a question or person row settles
/// only as `withdrawn`, for a why that is logged (#9734).
///
/// # Errors
/// Refuses a ref not listed, any `--answer`, a question or person row with
/// neither a recorded answer nor `withdrawn`, or a ledger lock that can't
/// be taken.
pub fn settle_two(
    run: &Run,
    reference: &str,
    given: Option<&str>,
    withdrawn: Option<&str>,
    pace: &Pace,
) -> Verb {
    let row = run
        .waiting()?
        .into_iter()
        .find(|row| row.reference == reference)
        .ok_or_else(|| format!("`{reference}` is not on the waiting list"))?;
    settle_reads(run)?;
    let now = utc_now();
    let asks = answerable(row.kind);
    // Under the ledger lock when an answer may settle the row, the state
    // lock is taken second, and the row is read again under it.
    let settle = |answer: Option<&str>,
                  used: &dyn Fn() -> Result<(), String>|
     -> Result<WaitingRow, String> {
        let lock = StateLock::take(run, reference)?;
        let mut rows = run.waiting()?;
        let mut parked = settle_reads(run)?;
        let read = |now: &&WaitingRow| {
            now.reference == reference
                && now.kind == row.kind
                && now.why == row.why
                && now.since == row.since
        };
        if !rows.iter().any(|now| read(&now)) {
            return Err(format!(
                "waiting-settle refused: `{reference}` changed while it was settled; nothing settled"
            ));
        }
        if asks && answer.is_none() && withdrawn.is_none_or(|why| why.trim().is_empty()) {
            return Err(format!(
                "waiting-settle refused: the operator's answer to {reference} is not recorded; a question no longer asked is settled with --withdrawn <why>"
            ));
        }
        if row.kind == WaitingKind::Person {
            // The work may still be outstanding: only the step's end lets go
            // of what it holds.
            super::waitlist::person_intent(run, &lock, reference, &[])?;
        }
        super::waitlist::finish_ask(run, &lock, &row)?;
        let table = run.table()?;
        let has = |step: &str| table.get(step).is_some();
        let (row, mut logs) = waiting::settle_recorded(&mut rows, reference, answer, &now, &has)?;
        if let (None, Some(why)) = (answer, withdrawn) {
            let text = format!("{reference} withdrawn: {}", one_line(why));
            let step = logs.first().map_or("-", |log| log.step.as_str()).to_owned();
            logs.push(waiting::LogLine {
                step,
                line: timeline::line(&now, "note", &text),
            });
        }
        // The row leaves last, right after its answer is used: a settle cut
        // short is made again, and writes only what is missing.
        for log in &logs {
            let written = super::waitlist::log_text(run, &log.step)?;
            if !waiting::logged_since(&written, &row.since, &log.line) {
                run.log(&log.step, &log.line)?;
            }
        }
        if answer.is_some() {
            settle_elsewhere(run, &row)?;
        }
        keep_count(run, reference)?;
        super::waitlist::park_new(run, &mut parked, &row.holds)?;
        used()?;
        run.save_waiting(&rows)?;
        if asks && answer.is_none() {
            super::operator_answers::drop_marks(run, reference)?;
        }
        Ok(row)
    };
    if given.is_some() {
        return Err(if answerable(row.kind) {
            "--answer: a question's answer is the operator's recorded words".to_owned()
        } else {
            format!(
                "--answer: {} rows take no answer under protocol 2",
                row.kind
            )
        });
    }
    let settled = if answerable(row.kind) {
        let pairs = super::ledger::read_pairs(&run.dir.join(super::ledger::RUN_TSV));
        let dir = pairs.get("loop").map(Path::new);
        super::operator_answers::settle_question(
            pace,
            dir.map(|dir| (dir, run.dir.as_path())),
            &row,
            &now,
            settle,
        )?
    } else {
        settle(None, &|| Ok(()))?
    };
    Ok(Outcome::ok(vec![format!("settled\t{}", settled.reference)]))
}

/// Keep that the operator's answer to `row` settled the merge at another head
/// it asked about (#9788), before the row that holds the step leaves the list.
fn settle_elsewhere(run: &Run, row: &WaitingRow) -> Result<(), String> {
    let mut table = run.table()?;
    let mut changed = false;
    for step in &mut table.steps {
        let asked = elsewhere::all(&step.note).find(|merge| {
            merge.standing == elsewhere::Standing::Differs && merge.asked_by(&row.why)
        });
        if let Some(merge) = asked.filter(|_| row.holds.contains(&step.name)) {
            let settled = elsewhere::Elsewhere {
                standing: elsewhere::Standing::Settled(row.reference.clone()),
                ..merge
            };
            step.note = settled.noted(&step.note);
            changed = true;
        }
    }
    if changed {
        run.save_table(&table)?;
    }
    Ok(())
}

/// The steps parked so far.
///
/// # Errors
/// Names `parked` when it is there but can't be read.
pub(super) fn parked(run: &Run) -> Result<Vec<String>, String> {
    Ok(larch_core::implement_epic::table::parse_list(
        &run.read_kept("parked")?,
    ))
}

/// Read the run files a settle rewrites after its first write, `questions`
/// and `parked`, so one that can't be read refuses the settle with nothing
/// written. The steps parked so far.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn settle_reads(run: &Run) -> Result<Vec<String>, String> {
    questions_given(run)?;
    parked(run)
}

/// Read every run file a question add rewrites, so one that can't be read
/// refuses a command that may ask before its first write: the waiting list
/// and `questions`, and under protocol 2 `adds` and `parked` too.
///
/// # Errors
/// Names the file that can't be read.
pub(super) fn question_reads(run: &Run) -> Result<(), String> {
    run.waiting()?;
    if run.protocol()? == 2 {
        super::waitlist::add_reads(run).map(drop)
    } else {
        questions_given(run).map(drop)
    }
}

/// Record steps released from the waiting list that need a fresh agent:
/// add them to `parked`, the steps parked so far, which the caller read
/// before its first write, and write the list.
///
/// # Errors
/// Names the file that could not be written.
pub fn park(run: &Run, parked: &mut Vec<String>, steps: &[String]) -> Result<(), String> {
    parked.extend(steps.iter().cloned());
    run.write(
        "parked",
        &larch_core::implement_epic::table::render_list(parked),
    )
}

pub fn continuation(args: &FileArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let text = read_file(&args.file)?;
    check_continuation_file(&run, &args.file, &text)?;
    run.write("continue.md", &text)?;
    Ok(Outcome::ok(vec!["continuation ok".to_owned()]))
}

/// Check the continuation `text` of the file `file` as `continuation` does:
/// by `run`'s protocol, held to the run when the file is in its directory.
///
/// # Errors
/// Names the first fault.
pub fn check_continuation_file(
    run: &Run,
    file: &Path,
    text: &str,
) -> Result<Vec<larch_core::implement_epic::continuation::Named>, String> {
    let held = match (fs::canonicalize(file), fs::canonicalize(&run.dir)) {
        (Ok(file), Ok(dir)) => file.starts_with(dir),
        _ => false,
    };
    check_continuation_for(run, text, held)
}

/// Check a continuation as the run's protocol says: protocol 1's form, or
/// protocol 2's form and step paths under this machine's run root, and,
/// when `held`, rule 4's hold on the run (#9168). Gives the step paths it
/// names (none under protocol 1).
///
/// # Errors
/// Names the first fault.
pub fn check_continuation_for(
    run: &Run,
    text: &str,
    held: bool,
) -> Result<Vec<larch_core::implement_epic::continuation::Named>, String> {
    if run.protocol()? != 2 {
        return blocks::check_continuation(text).map(|()| Vec::new());
    }
    let root = run
        .dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", run.dir.display()))?;
    let mut roots = vec![root.display().to_string()];
    if let Ok(canonical) = std::fs::canonicalize(root) {
        roots.push(canonical.display().to_string());
    }
    // A work outside steps (#9184) is named by its key, whatever the run
    // holds: a new run has no directory of it before it is carried.
    let steps: Vec<String> = run
        .table()?
        .steps
        .into_iter()
        .map(|step| step.name)
        .collect();
    let named = larch_core::implement_epic::continuation::check(text, &roots, &steps)?;
    if held {
        held_to_run(run, &named)?;
    }
    Ok(named)
}

/// Protocol 2's rule 4: a continuation written in its run names every step
/// under way, every work outside steps not ended (#9184), and every
/// hand-back recorded since the last checkpoint, and is written only once
/// no owner the session started is still working.
///
/// # Errors
/// Names every such step in one message.
fn held_to_run(
    run: &Run,
    named: &[larch_core::implement_epic::continuation::Named],
) -> Result<(), String> {
    let table = run.table()?;
    let run_dir = run
        .dir
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let under_way = |name: &str| {
        table
            .get(name)
            .is_some_and(|step| matches!(step.state, StepState::Doing | StepState::Review))
    };
    let is_named = |step: &str, whole: bool| {
        named.iter().any(|path| {
            path.run_dir == run_dir && path.step == step && (!whole || path.path.is_empty())
        })
    };
    let since = checkpointed_since(run);
    let mut faults = Vec::new();
    for step in larch_core::implement_epic::table::parse_list(&run.read("running")) {
        if under_way(&step) {
            // An early end gives up each step no owner will hand back for
            // (`step give-up`, which keeps its PR): the one move for every
            // step left on the running list, whatever left it there.
            faults.push(format!(
                "{step} is still running (once no owner will hand it back this session, `step give-up` takes it off the running list)"
            ));
        }
    }
    for step in &table.steps {
        let dir = run.dir.join("steps").join(&step.name);
        if under_way(&step.name) && dir.is_dir() && !is_named(&step.name, true) {
            faults.push(format!(
                "{} is under way and its directory {} is not named",
                step.name,
                dir.display()
            ));
        }
        if !under_way(&step.name)
            && super::unfinished::stands(run, &dir, step)?
            && !is_named(&step.name, true)
        {
            faults.push(format!(
                "{}'s hand-back is recorded only in part and its directory {} is not named",
                step.name,
                dir.display()
            ));
        }
        let recorded = fs::metadata(dir.join(super::recording::RECORDED))
            .and_then(|meta| meta.modified())
            .ok();
        if recorded.is_some_and(|when| when > since) && !is_named(&step.name, false) {
            faults.push(format!(
                "{}'s hand-back was recorded after the last checkpoint and is not named",
                step.name
            ));
        }
    }
    // A work with no `result` yet has its sessions, answers and files of
    // what is left to carry.
    for key in run.work_keys() {
        let dir = run.dir.join("steps").join(&key);
        let ended = dir
            .join(larch_core::implement_epic::work::RESULT_FILE)
            .exists();
        if !ended && !is_named(&key, true) {
            faults.push(format!(
                "work {key} is under way and its directory {} is not named",
                dir.display()
            ));
        }
    }
    if faults.is_empty() {
        Ok(())
    } else {
        Err(format!("held to its run: {}", faults.join("; ")))
    }
}

/// The run's last confirmed checkpoint (`checkpointed`), else its start
/// (`run.tsv`), else the epoch.
fn checkpointed_since(run: &Run) -> std::time::SystemTime {
    ["checkpointed", super::ledger::RUN_TSV]
        .iter()
        .find_map(|name| {
            fs::metadata(run.dir.join(name))
                .and_then(|meta| meta.modified())
                .ok()
        })
        .unwrap_or(std::time::UNIX_EPOCH)
}
