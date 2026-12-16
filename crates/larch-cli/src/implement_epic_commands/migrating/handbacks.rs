//! Part (a) of the migration (#9141, rules 3 to 6): the hand-backs the old
//! version-58 loop's owners left that the epic never recorded, recorded by
//! version 58's own rules on a protocol-1 copy of the epic's tables, with
//! their follow-ups done as version 58's session agent would.

use super::{Request, Work, append_lines};
use crate::implement_epic_commands::{
    FoundArgs, Run, StepOnlyArgs,
    binding::with_forge,
    checkpoint::durable,
    ledger::v58_dir_running,
    looping::loop_dir,
    steps::{self, add_question},
};
use larch_core::implement_epic::{
    blocks::{self, DurableState, parts},
    handback::{
        OwnerHandback, parse_owner,
        recording::{RecordLine, digest, last_record, utc_nanos},
    },
    migrate::{Line, PersonStep, effects_present, found_title, person_step, plan_found},
    table::{
        FoundRow, StateTable, WaitingKind, WaitingRow, parse_found_for, parse_waiting_for,
        project_of,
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
}

impl OldPart {
    fn none(why: &str) -> Self {
        Self {
            lines: vec![Line::Note(format!("migration hand-backs none: {why}"))],
            ..Self::default()
        }
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// The old loop's last run directory (rule 3), or why there is none; an
/// anomaly's why begins with `anomaly`.
fn last_run(scratch: &Path, epic: &str) -> Result<PathBuf, String> {
    let root = scratch.join("implement-epic");
    let old = loop_dir(scratch, epic);
    if !old.is_dir() || read(&old.join("epic")).trim() != epic {
        return Err(format!("no version-58 loop directory of {epic} here"));
    }
    if v58_dir_running(&old) {
        return Err("the version-58 loop has not ended".to_owned());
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
    let slug = format!("{}-", epic.replace(['/', '#', '&', '!'], "-"));
    let found = named.or_else(|| {
        let mut runs: Vec<PathBuf> = fs::read_dir(&root)
            .ok()?
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&slug))
            .map(|entry| entry.path())
            .filter(|dir| read(&dir.join("epic")).trim() == epic)
            .collect();
        runs.sort();
        runs.pop()
    });
    let run =
        found.ok_or_else(|| format!("no run directory of {epic} under {}", root.display()))?;
    let anomaly = |why: &str| format!("anomaly: {}: {why}", run.display());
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

/// Record the old loop's unrecorded hand-backs (rules 3 to 6).
///
/// # Errors
/// A forge failure, a protocol-1 copy that can't be written, or a follow-up
/// version 58's `found` refuses.
pub fn record_old(request: &Request<'_>, work: &Work) -> Result<OldPart, String> {
    let epic = request.epic;
    let run_dir = match last_run(request.scratch, epic) {
        Ok(dir) => dir,
        Err(why) if why.starts_with("anomaly") => {
            let mut part = OldPart::none("its last run directory is not read");
            part.lines.insert(0, Line::Note(format!("migration {why}")));
            return Ok(part);
        }
        Err(why) => return Ok(OldPart::none(&why)),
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
    let body = with_forge(epic, async |forge, _| {
        let view = forge
            .read_epic(epic)
            .await
            .map_err(|error| error.to_string())?;
        parts::unfold(forge, epic, &view.body).await
    })?;
    let Some(read_state) = blocks::read_state(&body, 1)? else {
        return Ok(OldPart::none("the epic has no state block"));
    };
    let copy = copy_run(work, epic, &read_state.state)?;
    let old = OldRun {
        found: parse_found_for(&read(&run_dir.join("found.tsv")), 1).unwrap_or_default(),
        waiting: parse_waiting_for(&read(&run_dir.join("waiting.tsv")), 1).unwrap_or_default(),
        table: StateTable::parse_for(&read(&run_dir.join("state.tsv")), 1).unwrap_or_default(),
    };
    let mut walk = Walk {
        request,
        work,
        copy: &copy,
        old: &old,
        filed: filed_before(&request.loop_dir.join("migration.md")),
        part: OldPart::default(),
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
    waiting: Vec<WaitingRow>,
    table: StateTable,
}

/// A protocol-1 run of `epic` holding `state`, for version 58's commands.
fn copy_run(work: &Work, epic: &str, state: &DurableState) -> Result<Run, String> {
    let dir = work.claim("v58-run")?;
    fs::create_dir_all(dir.join("steps")).map_err(|error| format!("{}: {error}", dir.display()))?;
    let run = Run { dir };
    run.write("epic", &format!("{epic}\n"))?;
    run.write("session", "1 migration\n")?;
    run.save_table(&state.table)?;
    run.save_waiting(&state.waiting)?;
    run.save_found(&state.found)?;
    run.save_moved(&state.moved)?;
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
        let file = dir.join("handback.md");
        let bytes = fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        let resolved = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
        let digest = digest(&bytes);
        let modified = fs::metadata(&file)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| jiff::Timestamp::try_from(time).ok());
        if let Some(last) = last_record(&read(&dir.join(super::RECORDED)))
            && modified.is_some_and(|time| last.replays(&digest, time))
        {
            self.part.lines.push(Line::Note(format!(
                "replay {step}: {} was recorded whole at {} (next {}) and not written since: nothing changed, no line for the session again",
                resolved.display(),
                utc_nanos(last.when),
                last.verdict
            )));
            return Ok(());
        }
        let refused = |why: &str| {
            format!(
                "a protocol-1 hand-back could not be recorded: {}: {why}",
                resolved.display()
            )
        };
        let handback = match parse_owner(&String::from_utf8_lossy(&bytes), step) {
            Ok(handback) => handback,
            Err(why) => return self.hold(step, &refused(&why)),
        };
        let table = self.copy.table()?;
        let Some(row) = table.get(step).cloned() else {
            return self.hold(step, &refused(&format!("the epic has no step `{step}`")));
        };
        let waiting = self.copy.waiting()?;
        let owed = self.owed(step, &handback, &waiting)?;
        let table_done = effects_present(&row, &handback, &waiting);
        if table_done && owed.is_empty() {
            self.part.lines.push(Line::RecordedAlready {
                step: step.to_owned(),
            });
            return Ok(());
        }
        self.changed = true;
        if !table_done {
            let copied = self.copy.step_dir(step)?.join("handback.md");
            fs::write(&copied, &bytes).map_err(|error| format!("{}: {error}", copied.display()))?;
            if let Err(why) = steps::record(&StepOnlyArgs {
                run: self.copy.dir.clone(),
                step: step.to_owned(),
            }) {
                return self.hold(step, &refused(&why));
            }
            let verdict = handback.verdict.as_str().to_owned();
            self.part.lines.push(Line::Recorded {
                step: step.to_owned(),
                verdict: verdict.clone(),
            });
            self.part.recorded.push((
                dir.to_path_buf(),
                RecordLine {
                    digest,
                    path: resolved.display().to_string(),
                    verdict,
                    when: jiff::Timestamp::now(),
                },
            ));
        }
        let project = row
            .issue
            .as_deref()
            .and_then(project_of)
            .map(str::to_owned)
            .ok_or_else(|| format!("step {step} has no issue, so no project to file in"))?;
        self.follow_up(step, &project, owed)
    }

    /// What `step`'s hand-back still owes beyond its table moves (rule 6):
    /// found rows to carry (the run directory's, and those an earlier
    /// migration run filed), found lines to file, a person step, and a
    /// `question` or `infra` escalation's row.
    fn owed(
        &self,
        step: &str,
        handback: &OwnerHandback,
        waiting: &[WaitingRow],
    ) -> Result<Owed, String> {
        let found = self.copy.found()?;
        let earlier = self.filed.get(step).cloned().unwrap_or_default();
        let plan = plan_found(step, &handback.found, &self.old.found, &earlier, &found);
        let mut carried = plan.carried;
        let lost: Vec<FoundRow> = earlier
            .iter()
            .filter(|issue| !found.iter().any(|row| &row.issue == *issue))
            .filter(|issue| !carried.iter().any(|row| &row.issue == *issue))
            .map(|issue| FoundRow::new(issue, step, None))
            .collect();
        carried.extend(lost);
        let holds = |rows: &[WaitingRow], kind: WaitingKind| {
            rows.iter()
                .any(|row| row.kind == kind && row.holds.iter().any(|held| held == step))
        };
        let disputed = escalation(handback, "disputed");
        let person = disputed.as_ref().map(|_| {
            person_step(
                holds(waiting, WaitingKind::Person),
                holds(&self.old.waiting, WaitingKind::Person),
            )
        });
        Ok(Owed {
            carried,
            to_file: plan.to_file,
            person: person.filter(|person| *person != PersonStep::InEpic),
            disputed: disputed.unwrap_or_default(),
            question: escalation(handback, "question")
                .filter(|_| !holds(waiting, WaitingKind::Decision)),
            infra: escalation(handback, "infra").filter(|_| !holds(waiting, WaitingKind::Question)),
        })
    }

    /// Do what `step`'s hand-back still owes, filing in `project`.
    fn follow_up(&mut self, step: &str, project: &str, owed: Owed) -> Result<(), String> {
        self.carry_found(step, &owed.carried)?;
        for line in &owed.to_file {
            self.file(step, "work", project, line, None)?;
        }
        match owed.person {
            // A rerun finds the person step's issue by its title.
            Some(PersonStep::Make) => {
                self.file(step, "person", project, &owed.disputed, Some(step))?;
            }
            Some(PersonStep::Carry) => self.carry_person(step)?,
            Some(PersonStep::InEpic) | None => {}
        }
        if let Some(line) = owed.question {
            self.decision(step, project, &line)?;
        }
        if let Some(line) = owed.infra {
            add_question(self.copy, &[step.to_owned()], &line)?;
        }
        Ok(())
    }

    /// Hold `step` with a question row whose why is `why` (rule 5).
    fn hold(&mut self, step: &str, why: &str) -> Result<(), String> {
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
        self.part.held.push(step.to_owned());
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
    to_file: Vec<String>,
    person: Option<PersonStep>,
    /// The `disputed` escalation, for a person step made.
    disputed: String,
    question: Option<String>,
    infra: Option<String>,
}

impl Owed {
    const fn is_empty(&self) -> bool {
        self.carried.is_empty()
            && self.to_file.is_empty()
            && self.person.is_none()
            && self.question.is_none()
            && self.infra.is_none()
    }
}

/// The hand-back's escalation of `kind`, as written.
fn escalation(handback: &OwnerHandback, kind: &str) -> Option<String> {
    handback
        .escalate
        .iter()
        .find(|item| item.split_whitespace().next() == Some(kind))
        .cloned()
}
