//! Part (a) of the migration (#9141, rules 3 to 6): the hand-backs the old
//! version-58 loop's owners left that the epic never recorded, recorded by
//! version 58's own rules on a protocol-1 copy of the epic's tables, with
//! their follow-ups done as version 58's session agent would.

use super::{Request, Work, append_lines};
use crate::implement_epic_commands::{
    FoundArgs, Run,
    binding::with_forge,
    checkpoint::{durable, save_state},
    ledger::{pin_of, v58_dir_running},
    looping::loop_dir,
    recording::{read_handback, replay_line},
    steps::{self, add_question, write_status},
};
use larch_core::implement_epic::{
    blocks::{self, DurableState, parts},
    brief::owner_brief_number,
    forge::ChangeState,
    found::{FoundKind, found_step},
    handback::{
        OwnerHandback, Verdict, parse_owner, record_owner,
        recording::{RecordLine, digest, last_record},
    },
    migrate::{
        FoundSources, Line, PersonStep, effects_present, found_title, person_step, plan_found,
    },
    ops::{RunLists, add_step, shared_status},
    skill_step,
    table::{
        FoundRow, StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow, one_line,
        parse_found_for, parse_waiting_for, project_of,
    },
    utc_now, waiting,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// What part (a) did.
#[derive(Default)]
pub struct OldPart {
    /// Its `migration.md` lines.
    pub lines: Vec<Line>,
    /// The `filed` lines of found items, written to `migration.md` as each
    /// issue is filed, so a rerun after a crash files none again.
    pub appended: Vec<Line>,
    /// The protocol-1 copy's tables once a hand-back changed them.
    pub state: Option<DurableState>,
    /// Steps held by a question: their part (b) waits for the answer.
    pub held: Vec<String>,
    /// Each hand-back recorded whole: its step directory and record line,
    /// written once the body write is done.
    pub recorded: Vec<(PathBuf, RecordLine)>,
    /// The epic's description as part (a) read it, before unfolding: part
    /// (b) refuses an epic changed since.
    pub body: Option<String>,
}

impl OldPart {
    fn none(why: &str) -> Self {
        Self {
            lines: vec![Line::Note(format!("migration hand-backs none: {why}"))],
            ..Self::default()
        }
    }
}

/// Version 58's limit on an owner's hand-back (rule 5): 20 lines.
const HANDBACK_LINES: usize = 20;

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Why the old loop gives no run directory to read.
enum NoRun {
    /// None here: `migration hand-backs none: <why>`.
    None(String),
    /// One that is not read: an anomaly line, `anomaly: <why>`.
    Anomaly(String),
    /// The version-58 loop is still running: no migration.
    Running,
}

/// The old loop's last run directory (rule 3), or why there is none.
fn last_run(scratch: &Path, epic: &str) -> Result<PathBuf, NoRun> {
    let root = scratch.join("implement-epic");
    let old = loop_dir(scratch, epic);
    if !old.is_dir() || read(&old.join("epic")).trim() != epic {
        return Err(NoRun::None(format!(
            "no version-58 loop directory of {epic} here"
        )));
    }
    // An old-named directory pinned to protocol 2 is an ended trial loop
    // of protocol 2, as `locate` reads it: no version-58 loop.
    if pin_of(&old).is_ok_and(|pin| pin == Some(2)) {
        return Err(NoRun::None(format!(
            "{} holds an ended protocol-2 trial loop, no version-58 loop",
            old.display()
        )));
    }
    if v58_dir_running(&old) {
        return Err(NoRun::Running);
    }
    let newest = read(&old.join("sessions"))
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max();
    let named = newest.and_then(|n| {
        read(&old.join(format!("session-{n}.md")))
            .lines()
            .find_map(|line| line.strip_prefix("run: "))
            .map(|path| PathBuf::from(path.trim()))
    });
    let found = named.or_else(|| epic_runs(&root, epic).pop());
    let run = found.ok_or_else(|| {
        NoRun::None(format!(
            "no run directory of {epic} under {}",
            root.display()
        ))
    })?;
    let anomaly = |why: &str| NoRun::Anomaly(format!("anomaly: {}: {why}", run.display()));
    let linked = fs::symlink_metadata(&run).map_err(|error| anomaly(&error.to_string()))?;
    if linked.file_type().is_symlink() {
        return Err(anomaly("a symlink, not read"));
    }
    let under = fs::canonicalize(&run)
        .ok()
        .and_then(|real| real.parent().map(Path::to_path_buf))
        == fs::canonicalize(&root).ok();
    if !under {
        return Err(anomaly(&format!(
            "not under the run root {}",
            root.display()
        )));
    }
    if read(&run.join("epic")).trim() != epic {
        return Err(anomaly(&format!("records no run of {epic}")));
    }
    Ok(run)
}

/// The run directories of `epic` under `root`, oldest first: version 58
/// names each `<epic slug>-<UTC start>`.
fn epic_runs(root: &Path, epic: &str) -> Vec<PathBuf> {
    let slug = format!("{}-", epic.replace(['/', '#', '&', '!'], "-"));
    let mut runs: Vec<PathBuf> = fs::read_dir(root).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&slug))
                .map(|entry| entry.path())
                .filter(|dir| read(&dir.join("epic")).trim() == epic)
                .collect()
        },
    );
    runs.sort();
    runs
}

/// The session number a version-58 run directory records: the first word
/// of its `session` file, as `start-run` writes it.
fn session_of(run: &Path) -> Option<u32> {
    read(&run.join("session"))
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The run directory of the session before `run`'s: its found table is
/// the epic's as `run` started, since each version-58 session starts from
/// the epic its previous session's checkpoints wrote. Version 58 numbers a
/// loop's sessions once each, so it is the one other run directory of
/// `epic`, older than `run` and no symlink, that records that number.
/// None when `run` records no session or the first, or not exactly one
/// directory records the one before.
fn run_before(scratch: &Path, epic: &str, run: &Path) -> Option<PathBuf> {
    let name = run.file_name()?;
    let before = session_of(run)?.checked_sub(1)?;
    let mut named = epic_runs(&scratch.join("implement-epic"), epic)
        .into_iter()
        .filter(|dir| dir.file_name().is_some_and(|other| other < name))
        .filter(|dir| fs::symlink_metadata(dir).is_ok_and(|meta| !meta.file_type().is_symlink()))
        .filter(|dir| session_of(dir) == Some(before));
    let first = named.next()?;
    named.next().is_none().then_some(first)
}

/// The found table `run` started with: `before`'s. A missing file gives
/// none; one that can't be read or does not parse gives none and an
/// anomaly line, and costs nothing else.
fn seed_of(before: Option<&Path>, run: &Path, lines: &mut Vec<Line>) -> Option<Vec<FoundRow>> {
    let path = before?.join("found.tsv");
    let why = match fs::read_to_string(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => error.to_string(),
        Ok(text) => match parse_found_for(&text, 1) {
            Ok(rows) => return Some(rows),
            Err(why) => why,
        },
    };
    lines.push(Line::Note(format!(
        "migration anomaly: {}: {why}; not read as the found table {} started with",
        path.display(),
        run.display()
    )));
    None
}

/// The issues earlier migration runs filed for each step: `migration.md`'s
/// `filed <step> <issue>` lines.
fn filed_before(file: &Path) -> BTreeMap<String, Vec<String>> {
    let mut filed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in read(file).lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if let ["filed", step, issue] = words[..] {
            filed
                .entry(step.to_owned())
                .or_default()
                .push(issue.to_owned());
        }
    }
    filed
}

/// Part (a) with nothing read from a run directory that is not read: its
/// anomaly line, then why.
fn anomaly(why: &str) -> OldPart {
    let mut part = OldPart::none("its last run directory is not read");
    part.lines.insert(0, Line::Note(format!("migration {why}")));
    part
}

/// One table of the old run: a missing file is empty, one that exists and
/// does not parse is refused.
fn run_table<T: Default>(
    path: &Path,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<T, String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
        Ok(text) => parse(&text).map_err(|why| format!("{}: {why}", path.display())),
    }
}

/// Record the old loop's unrecorded hand-backs (rules 3 to 6).
///
/// # Errors
/// A version-58 loop still running, a forge failure, a protocol-1 copy that
/// can't be written, or a follow-up version 58's `found` refuses.
pub fn record_old(request: &Request<'_>, work: &Work) -> Result<OldPart, String> {
    let epic = request.epic;
    let run_dir = match last_run(request.scratch, epic) {
        Ok(dir) => dir,
        Err(NoRun::Anomaly(why)) => return Ok(anomaly(&why)),
        Err(NoRun::None(why)) => return Ok(OldPart::none(&why)),
        Err(NoRun::Running) => {
            return Err(format!("the version-58 loop of {epic} is still running"));
        }
    };
    let mut handbacks: Vec<(String, PathBuf)> = fs::read_dir(run_dir.join("steps")).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        entry.path(),
                    )
                })
                .filter(|(_, dir)| dir.join("handback.md").is_file())
                .collect()
        },
    );
    handbacks.sort();
    if handbacks.is_empty() {
        return Ok(OldPart::none(&format!(
            "{} holds no hand-back",
            run_dir.display()
        )));
    }
    let read_old = || -> Result<OldRun, String> {
        Ok(OldRun {
            found: run_table(&run_dir.join("found.tsv"), |text| parse_found_for(text, 1))?,
            seed: None,
            waiting: run_table(&run_dir.join("waiting.tsv"), |text| {
                parse_waiting_for(text, 1)
            })?,
            table: run_table(&run_dir.join("state.tsv"), |text| {
                StateTable::parse_for(text, 1)
            })?,
        })
    };
    let mut old = match read_old() {
        Ok(old) => old,
        Err(why) => return Ok(anomaly(&format!("anomaly: {why}"))),
    };
    let mut notes = Vec::new();
    let before = run_before(request.scratch, epic, &run_dir);
    old.seed = seed_of(before.as_deref(), &run_dir, &mut notes);
    let (raw, body) = with_forge(epic, async |forge, _| {
        let view = forge
            .read_epic(epic)
            .await
            .map_err(|error| error.to_string())?;
        let body = parts::unfold(forge, epic, &view.body).await?;
        Ok((view.body, body))
    })?;
    let Some(read_state) = blocks::read_state(&body, 1)? else {
        return Ok(OldPart::none("the epic has no state block"));
    };
    let copy = copy_run(work, epic, &read_state.state)?;
    let mut walk = Walk {
        request,
        work,
        copy: &copy,
        old: &old,
        filed: filed_before(&request.loop_dir.join("migration.md")),
        part: OldPart {
            lines: notes,
            body: Some(raw),
            ..OldPart::default()
        },
        changed: false,
    };
    for (step, dir) in &handbacks {
        walk.one(step, dir)?;
    }
    let mut part = walk.part;
    if walk.changed {
        part.state = Some(durable(&copy)?);
    }
    Ok(part)
}

/// The version-58 run directory's tables.
struct OldRun {
    found: Vec<FoundRow>,
    /// The found table the run started with, when known: the run before
    /// it's.
    seed: Option<Vec<FoundRow>>,
    waiting: Vec<WaitingRow>,
    table: StateTable,
}

/// A protocol-1 run of `epic` holding `state`, for version 58's commands.
fn copy_run(work: &Work, epic: &str, state: &DurableState) -> Result<Run, String> {
    let run = work.new_run("v58-run", epic)?;
    run.write("session", "1 migration\n")?;
    // The epic's tables and its `Skill steps: none`, as a run keeps them.
    save_state(&run, state)?;
    Ok(run)
}

/// The walk over the old run's hand-backs.
struct Walk<'a> {
    request: &'a Request<'a>,
    work: &'a Work,
    copy: &'a Run,
    old: &'a OldRun,
    filed: BTreeMap<String, Vec<String>>,
    part: OldPart,
    changed: bool,
}

impl Walk<'_> {
    fn one(&mut self, step: &str, dir: &Path) -> Result<(), String> {
        let (file, bytes) = read_handback(dir)?;
        let resolved = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
        let digest = digest(&bytes);
        let modified = fs::metadata(&file)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| jiff::Timestamp::try_from(time).ok());
        if let Some(last) = last_record(&read(&dir.join(super::RECORDED)))
            && modified.is_some_and(|time| last.replays(&digest, time))
        {
            self.part
                .lines
                .push(Line::Note(replay_line(step, &resolved, &last)));
            return Ok(());
        }
        let refused = |why: &str| {
            format!(
                "a protocol-1 hand-back could not be recorded: {}: {why}",
                resolved.display()
            )
        };
        let table = self.copy.table()?;
        let Some(row) = table.get(step).cloned() else {
            return self.hold(step, &refused(&format!("the epic has no step `{step}`")));
        };
        // Version 58 reads a hand-back as UTF-8 and refuses any other file.
        let Ok(text) = String::from_utf8(bytes) else {
            return self.hold(step, &refused("stream did not contain valid UTF-8"));
        };
        let record = RecordLine {
            digest,
            path: resolved.display().to_string(),
            verdict: String::new(),
            when: jiff::Timestamp::now(),
        };
        // A skill step's `handback.md` is its finish agent's (rule 11's
        // skill branch), recorded by version 58's `skill-record` rules.
        if row.kind == StepKind::Skill {
            return match skill_step::parse_for(&text, step, 1) {
                Ok(handback) => self.skill(step, &row, &handback, dir, record),
                Err(why) => self.hold(step, &refused(&why)),
            };
        }
        let lines = text.lines().filter(|line| !line.trim().is_empty()).count();
        if lines > HANDBACK_LINES {
            return self.hold(
                step,
                &refused(&format!("{lines} lines, more than {HANDBACK_LINES}")),
            );
        }
        let handback = match parse_owner(&text, step) {
            Ok(handback) => handback,
            Err(why) => return self.hold(step, &refused(&why)),
        };
        let waiting = self.copy.waiting()?;
        let owed = self.owed(step, dir, &row, &handback, &waiting)?;
        let table_done = effects_present(&row, &handback, &waiting);
        if table_done && owed.is_empty() {
            self.part.lines.push(Line::RecordedAlready {
                step: step.to_owned(),
            });
            return Ok(());
        }
        self.changed = true;
        if !table_done && let Err(why) = self.record(&handback)? {
            return self.hold(step, &refused(&why));
        }
        self.recorded(step, dir, handback.verdict.as_str(), record);
        let project = row
            .issue
            .as_deref()
            .and_then(project_of)
            .map(str::to_owned)
            .ok_or_else(|| format!("step {step} has no issue, so no project to file in"))?;
        self.follow_up(step, &project, &owed)
    }

    /// A `recorded <step> <verdict>` line, and the hand-back's record line
    /// for its `recorded.tsv` (rule 4): each hand-back whose missing
    /// effects the migration completes gets both.
    fn recorded(&mut self, step: &str, dir: &Path, verdict: &str, mut record: RecordLine) {
        verdict.clone_into(&mut record.verdict);
        self.part.lines.push(Line::Recorded {
            step: step.to_owned(),
            verdict: verdict.to_owned(),
        });
        self.part.recorded.push((dir.to_path_buf(), record));
    }

    /// Record `handback` on the copy with version 58's moves (`record`'s,
    /// without its forge writes, which are follow-ups): `Ok(Err(why))` is a
    /// refusal that holds the step (rule 5), an `Err` a forge failure that
    /// refuses the migration.
    fn record(&self, handback: &OwnerHandback) -> Result<Result<(), String>, String> {
        if let Some(pr) = &handback.done_by {
            let change = with_forge(self.request.epic, async |forge, _| {
                forge
                    .read_change(pr)
                    .await
                    .map_err(|error| format!("cannot read {pr}: {error}"))
            })?;
            if change.state != ChangeState::Merged {
                return Ok(Err(format!("{pr} is not merged")));
            }
        }
        let mut table = self.copy.table()?;
        let mut lists = self.copy.lists();
        let mut rows = self.copy.waiting()?;
        let recorded = match record_owner(&mut table, &mut lists, handback, &utc_now()) {
            Ok(recorded) => recorded,
            Err(why) => return Ok(Err(why)),
        };
        if let Some(row) = &recorded.approval
            && let Err(why) = waiting::add(
                &mut rows,
                row.kind,
                &row.reference,
                &row.holds,
                &row.why,
                &row.since,
                0,
            )
        {
            return Ok(Err(why));
        }
        self.copy.save_table(&table)?;
        self.copy.save_waiting(&rows)?;
        Ok(Ok(()))
    }

    /// A skill step's hand-back, by version 58's `skill-record` rules (no
    /// forge read under protocol 1). It is left when the epic shows its
    /// moves: an unfinished hand-back moves nothing the epic keeps, and a
    /// step already merged, done or dropped has moved.
    fn skill(
        &mut self,
        step: &str,
        row: &Step,
        handback: &skill_step::SkillHandback,
        dir: &Path,
        record: RecordLine,
    ) -> Result<(), String> {
        let moved_on = matches!(
            row.state,
            StepState::Merged | StepState::Done | StepState::Dropped
        );
        let table = self.copy.table()?;
        let mut rows = self.copy.waiting()?;
        let mut after = table.clone();
        let mut probe = rows.clone();
        let next = if handback.finished && !moved_on {
            match skill_step::record(
                &mut after,
                &mut RunLists::default(),
                &mut probe,
                &self.copy.moved()?,
                handback,
                &utc_now(),
            ) {
                Ok(next) => next,
                Err(why) => {
                    let why = format!(
                        "a protocol-1 hand-back could not be recorded: {}: {why}",
                        record.path
                    );
                    return self.hold(step, &why);
                }
            }
        } else {
            String::new()
        };
        let added: Vec<WaitingRow> = probe
            .into_iter()
            .filter(|new| !rows.iter().any(|known| same_row(known, new)))
            .collect();
        if after == table && added.is_empty() {
            self.part.lines.push(Line::RecordedAlready {
                step: step.to_owned(),
            });
            return Ok(());
        }
        rows.extend(added);
        self.copy.save_table(&after)?;
        self.copy.save_waiting(&rows)?;
        self.changed = true;
        let verdict = next.strip_prefix("next ").unwrap_or(&next).to_owned();
        self.recorded(step, dir, &verdict, record);
        Ok(())
    }

    /// What `step`'s hand-back still owes beyond its table moves (rule 6):
    /// found rows to carry (the run directory's), issues an earlier
    /// migration run filed that the copy lacks, found lines to file, a
    /// person step, each `question` or `infra` escalation's row not made
    /// yet, and an `already-done` note not posted yet.
    fn owed(
        &self,
        step: &str,
        dir: &Path,
        row: &Step,
        handback: &OwnerHandback,
        waiting: &[WaitingRow],
    ) -> Result<Owed, String> {
        let found = self.copy.found()?;
        let earlier = self.filed.get(step).cloned().unwrap_or_default();
        let person_issues: Vec<String> = self
            .old
            .table
            .steps
            .iter()
            .chain(&self.copy.table()?.steps)
            .filter(|row| row.kind == StepKind::Person)
            .filter_map(|row| row.issue.clone())
            .collect();
        let plan = plan_found(&FoundSources {
            step,
            lines: &handback.found,
            run_found: &self.old.found,
            seed: self.old.seed.as_deref(),
            filed_before: &earlier,
            epic_found: &found,
            person_issues: &person_issues,
            successor: successor(dir),
        });
        let lost: Vec<String> = earlier
            .iter()
            .filter(|issue| !found.iter().any(|row| &row.issue == *issue))
            .filter(|issue| !plan.carried.iter().any(|row| &row.issue == *issue))
            .cloned()
            .collect();
        let holds = |rows: &[WaitingRow], kind: WaitingKind| {
            rows.iter()
                .any(|row| row.kind == kind && row.holds.iter().any(|held| held == step))
        };
        // An escalation is met by a row of its kind holding the step with
        // its own words, not by any row of that kind.
        let unmet = |kind: WaitingKind, line: &String| !holds_why(waiting, kind, step, line);
        let disputed = escalations(handback, "disputed").into_iter().next();
        let person = disputed.as_ref().map(|_| {
            person_step(
                holds(waiting, WaitingKind::Person),
                holds(&self.old.waiting, WaitingKind::Person),
            )
        });
        // A question already asked for the same lines is not asked again.
        let unsure = plan
            .unsure
            .filter(|why| !holds_why(waiting, WaitingKind::Question, step, why));
        Ok(Owed {
            carried: plan.carried,
            lost,
            to_file: plan.to_file,
            unsure,
            person: person.filter(|person| *person != PersonStep::InEpic),
            disputed: disputed.unwrap_or_default(),
            question: escalations(handback, "question")
                .into_iter()
                .filter(|line| unmet(WaitingKind::Decision, line))
                .collect(),
            infra: escalations(handback, "infra")
                .into_iter()
                .filter(|line| unmet(WaitingKind::Question, line))
                .collect(),
            note: self.note_owed(step, row, handback)?,
        })
    }

    /// An `already-done` hand-back's note on the step's issue, as version
    /// 58's `record` posts it, unless a comment with that body is there.
    fn note_owed(
        &self,
        step: &str,
        row: &Step,
        handback: &OwnerHandback,
    ) -> Result<Option<Note>, String> {
        let (Verdict::AlreadyDone, Some(pr), Some(issue)) =
            (handback.verdict, &handback.done_by, &row.issue)
        else {
            return Ok(None);
        };
        with_forge(self.request.epic, async |forge, _| {
            let change = forge
                .read_change(pr)
                .await
                .map_err(|error| format!("cannot read {pr}: {error}"))?;
            if change.state != ChangeState::Merged {
                return Ok(None);
            }
            let commit = change.merge_commit.unwrap_or_else(|| "-".to_owned());
            let text = format!(
                "Done already by {pr} (merge commit {commit}); step `{step}` of the epic records it."
            );
            let comments = forge
                .comments(issue)
                .await
                .map_err(|error| format!("cannot read {issue}'s comments: {error}"))?;
            Ok(
                (!comments.iter().any(|comment| comment.body.trim() == text)).then(|| Note {
                    issue: issue.clone(),
                    text,
                }),
            )
        })
    }

    /// Do what `step`'s hand-back still owes, filing in `project`.
    fn follow_up(&mut self, step: &str, project: &str, owed: &Owed) -> Result<(), String> {
        self.carry_found(step, &owed.carried)?;
        self.rebuild(step, &owed.lost)?;
        for line in &owed.to_file {
            self.file(step, "work", project, line, None)?;
        }
        if let Some(why) = &owed.unsure {
            self.ask(step, why)?;
        }
        match owed.person {
            // A rerun finds the person step's issue by its title.
            Some(PersonStep::Make) => {
                self.file(step, "person", project, &owed.disputed, Some(step))?;
            }
            Some(PersonStep::Carry) => self.carry_person(step)?,
            Some(PersonStep::InEpic) | None => {}
        }
        for line in &owed.question {
            self.decision(step, project, line)?;
        }
        for line in &owed.infra {
            add_question(self.copy, &[step.to_owned()], line)?;
        }
        if let Some(note) = &owed.note {
            self.post_note(note)?;
        }
        Ok(())
    }

    /// Post an `already-done` note and set the issue's status, as version
    /// 58's `record` does after its moves. A dry run posts nothing; a forge
    /// failure refuses the migration.
    fn post_note(&self, note: &Note) -> Result<(), String> {
        if self.request.dry_run {
            return Ok(());
        }
        let status = shared_status(&self.copy.table()?, &note.issue);
        with_forge(self.request.epic, async |forge, _| {
            forge
                .post_comment(&note.issue, &note.text)
                .await
                .map_err(|error| format!("cannot post on {}: {error}", note.issue))?;
            write_status(forge, &note.issue, status).await;
            Ok(())
        })
    }

    /// Issues an earlier migration run filed for `step` that the copy lacks
    /// (its body write never came): each found row and work step rebuilt as
    /// version 58's `found` made them, with no forge call.
    fn rebuild(&mut self, step: &str, issues: &[String]) -> Result<(), String> {
        if issues.is_empty() {
            return Ok(());
        }
        let mut table = self.copy.table()?;
        let mut found = self.copy.found()?;
        for issue in issues {
            if !found.iter().any(|row| &row.issue == issue) {
                found.push(FoundRow::new(issue, step, None));
            }
            if table.sharing(issue).is_empty() {
                let work = found_step(FoundKind::Work, issue, &table)?;
                add_step(&mut table, work, true)?;
            }
            self.part.lines.push(Line::Carried {
                step: step.to_owned(),
                issue: issue.clone(),
            });
        }
        self.copy.save_table(&table)?;
        self.copy.save_found(&found)
    }

    /// Hold `step` with a question row whose why is `why` (rule 5); its
    /// part (b) waits for the answer.
    fn hold(&mut self, step: &str, why: &str) -> Result<(), String> {
        self.ask(step, why)?;
        self.part.held.push(step.to_owned());
        Ok(())
    }

    /// A question row holding `step` whose why is `why`; its part (b)
    /// still runs.
    fn ask(&mut self, step: &str, why: &str) -> Result<(), String> {
        let mut rows = self.copy.waiting()?;
        let added = waiting::add(
            &mut rows,
            WaitingKind::Question,
            "",
            &[step.to_owned()],
            why,
            &utc_now(),
            0,
        )?;
        self.copy.save_waiting(&rows)?;
        self.changed = true;
        self.part.lines.push(Line::Held {
            step: step.to_owned(),
            question: added.reference,
            why: why.to_owned(),
        });
        Ok(())
    }

    /// Carry found rows into the copy as they are.
    fn carry_found(&mut self, step: &str, rows: &[FoundRow]) -> Result<(), String> {
        let mut found = self.copy.found()?;
        for row in rows {
            if !found.iter().any(|known| known.issue == row.issue) {
                found.push(row.clone());
                self.part.lines.push(Line::Carried {
                    step: step.to_owned(),
                    issue: row.issue.clone(),
                });
            }
        }
        self.copy.save_found(&found)
    }

    /// Carry the run directory's person step holding `step` into the copy:
    /// its waiting row, its step row, and its found row.
    fn carry_person(&mut self, step: &str) -> Result<(), String> {
        let mut table = self.copy.table()?;
        let mut rows = self.copy.waiting()?;
        let mut found = self.copy.found()?;
        for held in self.old.waiting.iter().filter(|row| {
            row.kind == WaitingKind::Person && row.holds.iter().any(|name| name == step)
        }) {
            if !rows.iter().any(|row| row.reference == held.reference) {
                rows.push(held.clone());
            }
            let Some(person) = self.old.table.get(&held.reference) else {
                continue;
            };
            if table.get(&person.name).is_none() {
                table.steps.push(person.clone());
            }
            if let Some(issue) = &person.issue {
                if let Some(row) = self.old.found.iter().find(|row| &row.issue == issue)
                    && !found.iter().any(|known| &known.issue == issue)
                {
                    found.push(row.clone());
                }
                self.part.lines.push(Line::Carried {
                    step: step.to_owned(),
                    issue: issue.clone(),
                });
            }
        }
        self.copy.save_table(&table)?;
        self.copy.save_waiting(&rows)?;
        self.copy.save_found(&found)
    }

    /// File one follow-up issue with version 58's `found`; a found item's
    /// `filed` line is written at once. A dry run files nothing.
    fn file(
        &mut self,
        step: &str,
        kind: &str,
        project: &str,
        line: &str,
        holds: Option<&str>,
    ) -> Result<(), String> {
        if self.request.dry_run {
            self.part.lines.push(Line::Filed {
                step: step.to_owned(),
                issue: "-".to_owned(),
            });
            return Ok(());
        }
        let body_file = self.work.claim("found")?.join("body.md");
        fs::write(&body_file, format!("{line}\n"))
            .map_err(|error| format!("{}: {error}", body_file.display()))?;
        let outcome = steps::found(&FoundArgs {
            run: self.copy.dir.clone(),
            kind: kind.to_owned(),
            step: step.to_owned(),
            project: project.to_owned(),
            title: found_title(step, line),
            body_file,
            holds: holds.map(str::to_owned),
            ..FoundArgs::default()
        })?;
        let issue = outcome
            .lines
            .iter()
            .find_map(|line| line.strip_prefix(&format!("found {kind} ")))
            .and_then(|rest| rest.split_whitespace().next())
            .ok_or_else(|| format!("found printed no issue: {:?}", outcome.lines))?
            .to_owned();
        let filed = Line::Filed {
            step: step.to_owned(),
            issue,
        };
        if holds.is_none() {
            append_lines(
                &self.request.loop_dir.join("migration.md"),
                std::slice::from_ref(&filed),
            )?;
            self.part.appended.push(filed.clone());
        }
        self.part.lines.push(filed);
        Ok(())
    }

    /// An `escalate question`: an issue for the issue's owner and a
    /// `decision` row holding the step.
    fn decision(&mut self, step: &str, project: &str, line: &str) -> Result<(), String> {
        let issue = if self.request.dry_run {
            "-".to_owned()
        } else {
            let title = found_title(step, line);
            let issue = with_forge(self.request.epic, async |forge, _| {
                let existing = forge
                    .find_open_issue(project, &title)
                    .await
                    .map_err(|error| error.to_string())?;
                match existing {
                    Some(issue) => Ok(issue),
                    None => forge
                        .create_issue(project, &title, line, &[])
                        .await
                        .map_err(|error| error.to_string()),
                }
            })?;
            self.part.lines.push(Line::Filed {
                step: step.to_owned(),
                issue: issue.clone(),
            });
            issue
        };
        let mut rows = self.copy.waiting()?;
        waiting::add(
            &mut rows,
            WaitingKind::Decision,
            &issue,
            &[step.to_owned()],
            line,
            &utc_now(),
            0,
        )?;
        self.copy.save_waiting(&rows)
    }
}

/// What a hand-back still owes beyond its table moves.
struct Owed {
    carried: Vec<FoundRow>,
    /// Issues an earlier migration run filed that the copy lacks.
    lost: Vec<String>,
    to_file: Vec<String>,
    /// The why of a question for found lines not known to be filed.
    unsure: Option<String>,
    person: Option<PersonStep>,
    /// The `disputed` escalation, for a person step made.
    disputed: String,
    question: Vec<String>,
    infra: Vec<String>,
    note: Option<Note>,
}

impl Owed {
    const fn is_empty(&self) -> bool {
        self.carried.is_empty()
            && self.lost.is_empty()
            && self.to_file.is_empty()
            && self.unsure.is_none()
            && self.person.is_none()
            && self.question.is_empty()
            && self.infra.is_empty()
            && self.note.is_none()
    }
}

/// An `already-done` note owed on an issue.
struct Note {
    issue: String,
    text: String,
}

/// The hand-back's escalations of `kind`, as written, in order.
fn escalations(handback: &OwnerHandback, kind: &str) -> Vec<String> {
    handback
        .escalate
        .iter()
        .filter(|item| item.split_whitespace().next() == Some(kind))
        .cloned()
        .collect()
}

/// Whether a row of `kind` holds `step` with the why `why`, as written.
fn holds_why(rows: &[WaitingRow], kind: WaitingKind, step: &str, why: &str) -> bool {
    rows.iter().any(|row| {
        row.kind == kind && row.holds.iter().any(|held| held == step) && row.why == one_line(why)
    })
}

/// Whether the step whose run directory is `dir` had more than one owner
/// in the run: version 58's `brief` writes `brief-own.md` for its first
/// owner there and `brief-own-<n>.md` for each later one.
fn successor(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            owner_brief_number(&entry.file_name().to_string_lossy()).is_some_and(|n| n > 1)
        })
    })
}

/// Whether two waiting rows are one: a question by its holds and why (its
/// number is given when it is added), any other row also by its ref.
fn same_row(known: &WaitingRow, new: &WaitingRow) -> bool {
    known.kind == new.kind
        && known.holds == new.holds
        && known.why == new.why
        && (new.kind == WaitingKind::Question || known.reference == new.reference)
}
