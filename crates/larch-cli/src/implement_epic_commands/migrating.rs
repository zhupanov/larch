//! Moving a protocol-1 epic to protocol 2 (#9141): `migrate`, and the call
//! the first `loop-start` of a new protocol-2 loop makes. The rules are
//! [`larch_core::implement_epic::migrate`]'s; this module reads the epic and
//! the forge, and writes the migrated state block in one body write under
//! the epic's writers' lock.

mod handbacks;

use super::{
    MigrateArgs, Outcome, Run, Verb,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    checkpoint::{clean_parts, post_parts},
    clone::{Git, failed},
    ledger::v2_loop_dir,
    locks::{EpicLocks, hold_blocking, unlock, write_line},
    looping::epic_locks,
    recording::RECORDED,
    reviewing::gate,
    version::Identity,
};
use larch_adapters::{
    FetchMode, FetchRequest, GitRefspec, GitRemote, GitUrl, GixRepository, InitRequest,
    RemoteMutationRequest,
};
use larch_core::{
    ParseOptions, RepositoryRead as _, Revision,
    implement_epic::{
        blocks::{self, DurableState, parts},
        ci::full_sha,
        forge::{ChangeState, ForgeKind, RunForge},
        migrate::{
            AgreedMove, HeadResolution, Line, MIGRATED_PREFIX, agreed_move, head_question,
            is_short_head, migrated_line, migrated_steps, resolve_head, send_back_to_review,
            summary,
        },
        ops::RunLists,
        skill_step::{self, SkillHandback},
        table::{Review, SKILL_PR_STATES, StateTable, Step, StepKind, StepState, WaitingKind},
        utc_now, waiting,
    },
    parse_single_kv_row,
};
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

/// What one migration does: its epic, scratch directory and loop directory,
/// whether it writes, and for `--step`, the answer to one held head.
pub struct Request<'a> {
    pub epic: &'a str,
    pub scratch: &'a Path,
    pub loop_dir: &'a Path,
    pub dry_run: bool,
    pub answer: Option<Answer>,
}

/// `--step <step> --head <PR>=<full SHA>`.
pub struct Answer {
    pub step: String,
    pub pr: String,
    pub sha: String,
}

/// What a migration did.
pub struct Migrated {
    /// The lines of `migration.md`.
    pub lines: Vec<Line>,
    /// The epic's description as migrated, unfolded.
    pub body: String,
    /// `<loop>/migration.md`.
    pub file: PathBuf,
}

impl Migrated {
    /// The lines `migrate` prints: each line, then the summary.
    #[must_use]
    pub fn printed(&self) -> Vec<String> {
        let mut printed: Vec<String> = self.lines.iter().map(Line::render).collect();
        printed.push(self.summary());
        printed
    }

    /// Its `migration warning: …` lines: local records not written after
    /// the body write.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(Line::render)
            .filter(|line| line.starts_with(WARNING))
            .collect()
    }

    /// `migration <file> <recorded> <changed> <held>`, tab-separated.
    #[must_use]
    pub fn summary(&self) -> String {
        summary(&self.file.display().to_string(), &self.lines)
    }
}

/// How a warning line begins.
const WARNING: &str = "migration warning: ";

/// Whether the epic `body`'s state block is protocol 1's: a block naming no
/// protocol.
///
/// # Errors
/// Refuses a block naming a protocol newer than this larch reads.
pub fn needs_migration(body: &str) -> Result<bool, String> {
    Ok(blocks::read_block(body, "state")
        .map(|content| blocks::state_protocol(&content))
        .transpose()?
        == Some(1))
}

/// `implement-epic migrate --epic <e> --scratch <s> [--dry-run]
/// [--step <step> --head <PR>=<full SHA>]`.
pub fn migrate(args: &MigrateArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let answer = match (&args.step, &args.head) {
        (None, None) => None,
        (Some(step), Some(head)) => {
            let row = parse_single_kv_row(head, ParseOptions::legacy())
                .ok_or_else(|| format!("--head `{head}` is not <PR>=<full SHA>"))?;
            Some(Answer {
                step: step.clone(),
                pr: row.key().to_owned(),
                sha: row.value().to_owned(),
            })
        }
        _ => return Err("--step and --head go together".to_owned()),
    };
    let scratch = super::real_path(&args.scratch)?;
    let host = epic_host(&epic)?;
    let loop_dir = v2_loop_dir(&scratch, &host, &epic);
    let locks = epic_locks(&epic, &scratch, &|name: &str| std::env::var(name).ok())?;
    let request = Request {
        epic: &epic,
        scratch: &scratch,
        loop_dir: &loop_dir,
        dry_run: args.dry_run,
        answer,
    };
    let migrated = run_migration(&Pace::real(), &locks, &request)?;
    Ok(Outcome::ok(migrated.printed()))
}

/// Migrate under the epic's writers' lock: `loop-start`'s call and
/// `migrate`'s.
///
/// # Errors
/// `migration: <why>`, which `emit` prints after `refused`: as
/// [`migrate_now`], or a lock that can't be had.
pub fn run_migration(
    pace: &Pace,
    locks: &EpicLocks,
    request: &Request<'_>,
) -> Result<Migrated, String> {
    let line = write_line("migrate", request.epic, "-");
    hold_blocking(pace, &locks.write, &line).map_err(|why| format!("migration: {why}"))?;
    let result = migrate_now(request).map_err(|why| format!("migration: {why}"));
    unlock(&locks.write, &line);
    result
}

/// The migration, with the lock held: (a) the old loop's unrecorded
/// hand-backs recorded (rules 3 to 6), then (b) the tables migrated and
/// written in one body write (rules 7 to 12). Without `dry_run`, the lines
/// go to `migration.md` and each hand-back recorded whole gets its
/// `recorded.tsv` line once the body is written.
///
/// # Errors
/// As [`handbacks::record_old`] and [`migrate_epic`].
pub fn migrate_now(request: &Request<'_>) -> Result<Migrated, String> {
    let work = Work::new(request.scratch)?;
    let old = if request.answer.is_none() {
        handbacks::record_old(request, &work)?
    } else {
        handbacks::OldPart::default()
    };
    let mut migrated = with_forge(request.epic, async |forge, _| {
        migrate_epic(forge, request, &work, &old).await
    })?;
    // The epic is migrated once its body is written: a local record that
    // can't be written after that is a warning line, not a refusal.
    let mut appended = old.appended.clone();
    let written: Vec<Line> = old
        .lines
        .iter()
        .filter(|line| {
            appended
                .iter()
                .position(|done| done == *line)
                .map(|at| appended.remove(at))
                .is_none()
        })
        .cloned()
        .collect();
    let mut warnings = Vec::new();
    if !request.dry_run {
        let local = || -> Result<(), String> {
            append_lines(&migrated.file, &written)?;
            append_lines(&migrated.file, &migrated.lines)?;
            for (dir, line) in &old.recorded {
                let path = dir.join(RECORDED);
                let mut text = fs::read_to_string(&path).unwrap_or_default();
                text.push_str(&line.render());
                super::write_atomic(&path, &text)?;
            }
            Ok(())
        };
        if let Err(why) = local() {
            warnings.push(Line::Note(format!(
                "{WARNING}the epic is migrated, but its local records were not all written: {why}"
            )));
        }
    }
    let mut lines = old.lines;
    lines.append(&mut migrated.lines);
    lines.append(&mut warnings);
    migrated.lines = lines;
    Ok(migrated)
}

/// Read the epic, migrate its tables (or apply one answer), and write the
/// state block in one body write. Part (a)'s state, when it recorded any
/// hand-back, stands in for the epic's tables. Nothing is written with
/// `dry_run`.
///
/// # Errors
/// Refuses an epic with no state block, one already at protocol 2 (or, for
/// an answer, one still at protocol 1), a forge or git failure, or a body
/// write that fails.
async fn migrate_epic(
    forge: &dyn RunForge,
    request: &Request<'_>,
    work: &Work,
    old: &handbacks::OldPart,
) -> Result<Migrated, String> {
    let epic = request.epic;
    let view = forge
        .read_epic(epic)
        .await
        .map_err(|error| error.to_string())?;
    let before = view.body;
    if old.body.as_ref().is_some_and(|seen| *seen != before) {
        return Err(format!(
            "{epic} changed while its hand-backs were recorded: start again"
        ));
    }
    let unfolded = parts::unfold(forge, epic, &before).await?;
    let none = || format!("{epic} has no state block: there is nothing to migrate");
    // Protocol-1 records are read and checked as protocol 1 reads them (a
    // skill step's heads are commit SHAs there); the migrated block is
    // checked as protocol 2's before it is written.
    let records = blocks::read_block(&unfolded, "state")
        .map(|content| blocks::state_protocol(&content))
        .transpose()?
        .ok_or_else(none)?;
    let read = blocks::read_state(&unfolded, records)?.ok_or_else(none)?;
    let writer =
        blocks::read_block(&unfolded, "state").and_then(|content| blocks::read_writer(&content));
    let mut lines = Vec::new();
    let mut state = old.state.clone().unwrap_or(read.state);
    state.table.protocol = 2;
    match &request.answer {
        None => {
            if read.protocol != 1 {
                return Err(format!("{epic}'s records are already protocol 2"));
            }
            let names: Vec<String> = state
                .table
                .steps
                .iter()
                .map(|step| step.name.clone())
                .collect();
            migrate_tables(forge, work, epic, &mut state, &old.held, &mut lines).await?;
            state.migrated = Some(migrated_line(&utc_now(), &names));
        }
        Some(answer) => {
            if read.protocol != 2 {
                return Err(format!(
                    "{epic}'s records are protocol 1: migrate them before answering a held head"
                ));
            }
            apply_answer(forge, work, epic, &mut state, answer, &mut lines).await?;
        }
    }
    let mut content = blocks::render_state_written(&state, &Identity::running().version);
    if let Some((key, started)) = writer {
        content = format!("{}\n{content}", blocks::writer_line(&key, &started));
    }
    let body = blocks::write_block(&unfolded, "state", Some(&content))?;
    blocks::read_state(&body, 2)
        .map_err(|why| format!("the migrated records are not protocol 2's: {why}"))?;
    if !request.dry_run {
        write_body(forge, epic, &before, &body).await?;
    }
    Ok(Migrated {
        lines,
        body,
        file: request.loop_dir.join("migration.md"),
    })
}

/// Rules 8 to 11 over every step: short heads resolved first, a step whose
/// head does not resolve held by a question, then each other step's agreed
/// row moved by its kind.
async fn migrate_tables(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    state: &mut DurableState,
    held_before: &[String],
    lines: &mut Vec<Line>,
) -> Result<(), String> {
    let mut held = held_before.to_vec();
    for index in 0..state.table.steps.len() {
        let step = state.table.steps[index].clone();
        // A skill step's heads are no commits to resolve: protocol 2 gives
        // them PR states, below.
        if held_before.contains(&step.name) || step.kind == StepKind::Skill {
            continue;
        }
        for (slot, short) in step.head.iter().enumerate() {
            if !is_short_head(short) {
                continue;
            }
            let pr = step.mr.get(slot).cloned().unwrap_or_else(|| "-".to_owned());
            let resolution = if pr == "-" {
                HeadResolution::None
            } else {
                resolve_head(short, &history(forge, work, &pr).await?)?
            };
            match head_question(short, &pr, &resolution) {
                None => {
                    let HeadResolution::Full(full) = resolution else {
                        unreachable!("only a full resolution asks no question")
                    };
                    state.table.steps[index].head[slot].clone_from(&full);
                    lines.push(Line::Head {
                        step: step.name.clone(),
                        pr,
                        short: short.clone(),
                        full,
                    });
                }
                Some(why) => {
                    let added = waiting::add(
                        &mut state.waiting,
                        WaitingKind::Question,
                        "",
                        std::slice::from_ref(&step.name),
                        &why,
                        &utc_now(),
                        0,
                    )?;
                    lines.push(Line::Held {
                        step: step.name.clone(),
                        question: added.reference,
                        why,
                    });
                    held.push(step.name.clone());
                }
            }
        }
    }
    let names: Vec<String> = state
        .table
        .steps
        .iter()
        .map(|step| step.name.clone())
        .filter(|name| !held.contains(name))
        .collect();
    for name in &names {
        settle_agreed(forge, work, epic, state, name, lines).await?;
    }
    // A skill step that took no PR states above (one not agreed, disputed,
    // or held) keeps no commit SHA as a head: protocol 2 reads a skill
    // step's heads as PR states, and protocol 1's `skill-record` clears
    // them too.
    for step in &mut state.table.steps {
        if step.kind == StepKind::Skill
            && step
                .head
                .iter()
                .any(|head| !SKILL_PR_STATES.contains(&head.as_str()))
        {
            step.head.clear();
            lines.push(Line::SkillHeads {
                step: step.name.clone(),
            });
        }
    }
    Ok(())
}

/// Apply `--step <step> --head <PR>=<full SHA>`: the step's short head for
/// the PR becomes the SHA, the question that held it goes, and once no
/// other head question holds the step its rules 9 to 11 run.
async fn apply_answer(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    state: &mut DurableState,
    answer: &Answer,
    lines: &mut Vec<Line>,
) -> Result<(), String> {
    full_sha(&answer.sha)?;
    let full = answer.sha.to_ascii_lowercase();
    let step = state.table.get_mut(&answer.step)?;
    let slot = step
        .mr
        .iter()
        .position(|pr| *pr == answer.pr)
        .ok_or_else(|| format!("step {} has no PR {}", answer.step, answer.pr))?;
    let short = step.head.get(slot).cloned().unwrap_or_default();
    if !is_short_head(&short) {
        return Err(format!(
            "step {}'s head of {} is `{short}`, no short head",
            answer.step, answer.pr
        ));
    }
    if !full.starts_with(&short.to_ascii_lowercase()) {
        return Err(format!("{full} does not start with the short head {short}"));
    }
    step.head[slot].clone_from(&full);
    lines.push(Line::Head {
        step: answer.step.clone(),
        pr: answer.pr.clone(),
        short: short.clone(),
        full,
    });
    let asked = format!("head {short} of {} resolves to ", answer.pr);
    let holds_step = |row: &larch_core::implement_epic::table::WaitingRow| {
        row.kind == WaitingKind::Question && row.holds.contains(&answer.step)
    };
    state
        .waiting
        .retain(|row| !(holds_step(row) && row.why.starts_with(&asked)));
    let still_held = state
        .waiting
        .iter()
        .any(|row| holds_step(row) && row.why.starts_with("head "));
    if !still_held {
        settle_agreed(forge, work, epic, state, &answer.step, lines).await?;
    }
    let mut steps = migrated_steps(state.migrated.as_deref());
    if !steps.contains(&answer.step) {
        steps.push(answer.step.clone());
    }
    let at = state
        .migrated
        .as_deref()
        .and_then(|line| line.strip_prefix(MIGRATED_PREFIX))
        .and_then(|rest| rest.split_once(": "))
        .map_or_else(utc_now, |(at, _)| at.to_owned());
    state.migrated = Some(migrated_line(&at, &steps));
    Ok(())
}

/// Rules 9 and 11 for the step `name`: a disputed review is kept as it is;
/// an agreed step not landed moves as its kind needs.
async fn settle_agreed(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    state: &mut DurableState,
    name: &str,
    lines: &mut Vec<Line>,
) -> Result<(), String> {
    let table = state.table.clone();
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    if step.review == Review::Disputed {
        lines.push(Line::Kept {
            step: name.to_owned(),
            why: "review disputed: its person step decides".to_owned(),
        });
        return Ok(());
    }
    if step.state != StepState::Agreed {
        return Ok(());
    }
    let evidence =
        step.kind == StepKind::Issue && panel_evidence(forge, work, epic, &table, step).await?;
    match agreed_move(step, evidence) {
        Some(AgreedMove::BackToReview) => {
            send_back_to_review(state.table.get_mut(name)?);
            release_approvals(state, name);
            lines.push(Line::Review {
                step: name.to_owned(),
            });
        }
        Some(AgreedMove::Keep) => lines.push(Line::Kept {
            step: name.to_owned(),
            why: if step.kind == StepKind::Reformat {
                "agreed: its formatter recheck is its gate"
            } else {
                "agreed: the reviewed gate passes"
            }
            .to_owned(),
        }),
        Some(AgreedMove::ForgeStates) => {
            let mut states = Vec::with_capacity(step.mr.len());
            for pr in &step.mr {
                states.push(match forge.read_change(pr).await {
                    Ok(change) => match change.state {
                        ChangeState::Merged => "merged",
                        ChangeState::Open => "open",
                        ChangeState::Closed => "closed",
                    },
                    Err(_) => "-",
                });
            }
            let states: Vec<String> = states.into_iter().map(str::to_owned).collect();
            skill_states(state, name, &states)?;
            lines.push(Line::Skill {
                step: name.to_owned(),
                states,
            });
        }
        Some(AgreedMove::Untouched) | None => {}
    }
    Ok(())
}

/// An agreed skill step's PRs at `states`, as `skill-record` records them
/// (rule 11): `head` takes the states; while any PR is `open` or `-` the
/// step is `doing` with an approval row for each such PR, holding it and
/// the later steps in that PR's project; once every PR is merged or closed
/// it is `merged`.
///
/// # Errors
/// As `skill-record`'s own refusals.
fn skill_states(state: &mut DurableState, name: &str, states: &[String]) -> Result<(), String> {
    // `skill-record` checks the whole table as protocol 2's, where the
    // heads of a skill step not moved yet are still commit SHAs: it reads
    // a copy with those heads left out, and only this step's row and the
    // rows it adds are taken back.
    let mut copy = state.table.clone();
    for other in &mut copy.steps {
        if other.kind == StepKind::Skill && other.name != name {
            other.head.clear();
        }
    }
    let step = copy.get_mut(name)?;
    step.state = StepState::Doing;
    let handback = SkillHandback {
        step: name.to_owned(),
        finished: true,
        merged: Vec::new(),
        waiting: step.mr.clone(),
        stopped: Vec::new(),
        issues: Vec::new(),
        waiting_for: None,
        targets: None,
        follow_ups: None,
        given: Vec::new(),
    };
    skill_step::record_read(
        &mut copy,
        &mut RunLists::default(),
        &mut state.waiting,
        &state.moved,
        &handback,
        states,
        &utc_now(),
    )?;
    let moved = copy
        .get(name)
        .cloned()
        .ok_or_else(|| format!("no step `{name}`"))?;
    *state.table.get_mut(name)? = moved;
    Ok(())
}

/// An issue step sent back to `review` is held by no approval row: version
/// 58's `review-required` row is released, since only an `agreed` step's
/// row is ever settled by `waiting-check`, and the landing asks for the
/// approval again when it is still owed.
fn release_approvals(state: &mut DurableState, name: &str) {
    let Some(step) = state.table.get(name) else {
        return;
    };
    let prs = step.mr.clone();
    state.waiting.retain_mut(|row| {
        if row.kind != WaitingKind::Approval
            || !prs.contains(&row.reference)
            || !row.holds.iter().any(|held| held == name)
        {
            return true;
        }
        row.holds.retain(|held| held != name);
        !row.holds.is_empty()
    });
}

/// Whether the `reviewed` gate passes the agreed issue `step` at its heads,
/// its round files fetched from its PRs into a run of the migration's own.
async fn panel_evidence(
    forge: &dyn RunForge,
    work: &Work,
    epic: &str,
    table: &StateTable,
    step: &Step,
) -> Result<bool, String> {
    let run = work.run(epic, table)?;
    let mut merged = Vec::with_capacity(step.mr.len());
    for pr in &step.mr {
        let change = forge
            .read_change(pr)
            .await
            .map_err(|error| format!("cannot read {pr}: {error}"))?;
        merged.push(
            (change.state == ChangeState::Merged)
                .then_some(change.merge_commit)
                .flatten(),
        );
    }
    let verdict = gate(forge, &run, step, &step.mr, &step.head, &merged, true).await?;
    Ok(matches!(
        verdict,
        larch_core::implement_epic::reviewed::Verdict::Reviewed(_)
    ))
}

/// The one body write: the composed body folded as a checkpoint folds it.
async fn write_body(
    forge: &dyn RunForge,
    epic: &str,
    before: &str,
    composed: &str,
) -> Result<(), String> {
    let plan = parts::plan_fold(composed, forge.kind())?;
    let mut posted = Vec::new();
    let ids = post_parts(forge, epic, &plan, &parts::listings(before)?, &mut posted).await?;
    let body = plan.render(&ids)?;
    if body != before {
        forge
            .write_epic_body(epic, before, &body)
            .await
            .map_err(|failure| format!("the epic could not be written: {failure}"))?;
    }
    for line in clean_parts(forge, epic, &body).await {
        eprintln!("{line}");
    }
    Ok(())
}

pub(super) fn append_lines(file: &Path, lines: &[Line]) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(|error| format!("{}: {error}", file.display()))?;
    for line in lines {
        writeln!(out, "{}", line.render())
            .map_err(|error| format!("{}: {error}", file.display()))?;
    }
    Ok(())
}

/// The migration's own scratch: bare clones and the gate's run, removed
/// when the migration ends.
pub(super) struct Work {
    dir: PathBuf,
    next: AtomicU32,
}

impl Work {
    fn new(scratch: &Path) -> Result<Self, String> {
        let dir = scratch
            .join("implement-epic")
            .join(format!("migration-{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        }
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Self {
            dir,
            next: AtomicU32::new(0),
        })
    }

    /// A new directory `<name>-<n>` in the work directory.
    pub(super) fn claim(&self, name: &str) -> Result<PathBuf, String> {
        let number = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let dir = self.dir.join(format!("{name}-{number}"));
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(dir)
    }

    /// A new run directory `<name>-<n>` of `epic`, with its `steps`
    /// directory and `epic` file.
    pub(super) fn new_run(&self, name: &str, epic: &str) -> Result<Run, String> {
        let dir = self.claim(name)?;
        fs::create_dir_all(dir.join("steps"))
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let run = Run { dir };
        run.write("epic", &format!("{epic}\n"))?;
        Ok(run)
    }

    /// A protocol-2 run of `epic` holding `table`, for the `reviewed` gate.
    /// Skill steps' heads are left out: one not migrated yet still has
    /// commit SHAs there, which no protocol-2 row holds.
    fn run(&self, epic: &str, table: &StateTable) -> Result<Run, String> {
        let run = self.new_run("run", epic)?;
        run.write("protocol", "2\n")?;
        let mut table = table.clone();
        for step in &mut table.steps {
            if step.kind == StepKind::Skill {
                step.head.clear();
            }
        }
        run.write("state.tsv", &table.render_for(2))?;
        Ok(run)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
thread_local! {
    static TEST_HISTORIES: std::cell::RefCell<Option<std::collections::BTreeMap<String, Vec<String>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Answer every PR history lookup of this thread from `histories` (a PR
/// missing from it has no commits), as the fake forges have no git.
#[cfg(test)]
pub fn set_test_histories(histories: Option<std::collections::BTreeMap<String, Vec<String>>>) {
    TEST_HISTORIES.with(|slot| *slot.borrow_mut() = histories);
}

/// [`history`] in a work directory of its own under `scratch`.
#[cfg(test)]
pub async fn pr_history(
    forge: &dyn RunForge,
    scratch: &Path,
    pr: &str,
) -> Result<Vec<String>, String> {
    let work = Work::new(scratch)?;
    history(forge, &work, pr).await
}

/// The head ref a PR's commits are fetched from (rule 8).
fn head_ref(kind: ForgeKind, number: &str) -> String {
    match kind {
        ForgeKind::GitHub => format!("refs/pull/{number}/head"),
        ForgeKind::GitLab => format!("refs/merge-requests/{number}/head"),
    }
}

/// The full SHAs of the commits of `pr`'s history (rule 8): a bare clone of
/// its project with its head ref fetched, walked from that ref.
async fn history(forge: &dyn RunForge, work: &Work, pr: &str) -> Result<Vec<String>, String> {
    #[cfg(test)]
    if let Some(histories) = TEST_HISTORIES.with(|slot| slot.borrow().clone()) {
        return Ok(histories.get(pr).cloned().unwrap_or_default());
    }
    let (project, number) = pr
        .rsplit_once(['#', '!'])
        .filter(|(project, number)| {
            !project.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
        })
        .ok_or_else(|| format!("`{pr}` is no PR"))?;
    let url = forge
        .settings(project)
        .await
        .map_err(|error| format!("cannot read {project}'s settings: {error}"))?
        .clone_url;
    let dir = work.claim("history")?;
    let git = Git::new(&dir);
    git.cli()?
        .init(
            InitRequest {
                directory: None,
                initial_branch: None,
                bare: true,
            },
            &git.cancellation,
        )
        .await
        .map_err(|error| failed(&format!("start a bare clone of {project}"), &error))?;
    git.cli()?
        .remote_mutation(
            RemoteMutationRequest::Add {
                name: GitRemote::new("origin").map_err(|error| error.to_string())?,
                url: GitUrl::new(&url).map_err(|error| error.to_string())?,
            },
            &git.cancellation,
        )
        .await
        .map_err(|error| failed(&format!("add the remote {project}"), &error))?;
    let source = head_ref(forge.kind(), number);
    git.cli()?
        .fetch(
            FetchRequest {
                remote: GitRemote::new("origin").map_err(|error| error.to_string())?,
                refspec: Some(
                    GitRefspec::new(format!("+{source}:refs/heads/pr"))
                        .map_err(|error| error.to_string())?,
                ),
                quiet: true,
                no_tags: true,
                mode: FetchMode::Standard,
            },
            &git.cancellation,
        )
        .await
        .map_err(|error| failed(&format!("fetch {source} of {project}"), &error))?;
    let repository = GixRepository::open(&dir).map_err(|error| error.to_string())?;
    let tip = repository
        .resolve_revision(&Revision::new("refs/heads/pr"))
        .map_err(|error| format!("cannot resolve {source} of {project}: {error}"))?;
    let commits = repository
        .walk_commits(&tip, usize::MAX)
        .map_err(|error| format!("cannot walk {source} of {project}: {error}"))?;
    Ok(commits
        .into_iter()
        .map(|commit| commit.id.to_hex())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::head_ref;
    use larch_core::implement_epic::forge::ForgeKind;

    /// Rule 8's lookup fetches the PR's own head ref on each forge.
    #[test]
    fn the_head_ref_is_the_forges_own() {
        assert_eq!(head_ref(ForgeKind::GitHub, "12"), "refs/pull/12/head");
        assert_eq!(
            head_ref(ForgeKind::GitLab, "12"),
            "refs/merge-requests/12/head"
        );
    }
}
