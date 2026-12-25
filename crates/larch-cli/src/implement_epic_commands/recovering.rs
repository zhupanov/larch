//! Protocol 2 (#9777): the steps a broken session left with work that may
//! still act on them, held until that work has ended.
//!
//! Nothing is remembered but what was settled: each reading derives the holds
//! again from the loop's ledger, the broken sessions' runs, the transcripts,
//! and the job registry, so a second break forgets no earlier agent.

use super::{
    Outcome, RecoverArgs, Run, Verb,
    binding::Pace,
    bindings,
    carrying::{carry_step, left_handback, own_waits},
    ledger::{RUN_TSV, ledger, read_pairs, session_runs},
    locks::{Processes as _, SystemProcesses},
    operator_answers::pending,
    replying::{modified, stop_step_jobs, swept},
    round_files::CARRIED,
    waitlist::ask_once,
    watching::{AgentEnd, SessionAgent, agents_of_session, run_transcript, session_dir_of},
    write_atomic,
};
use crate::bgjob_commands::jobs_left_under;
use larch_core::implement_epic::{
    brief::{Role, description},
    cost::owner_step,
    evidence::Evidence,
    holder,
    ledger::{BROKEN, LedgerRow},
    operator_answers::{Answered, Occurrence},
    table::{StateTable, StepKind, WaitingKind, WaitingRow, one_line},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

/// The loop file of what was settled: `<session id>\t<agent or ->\t<why>`, an
/// agent the operator said has stopped, or `-` for a session with nothing left.
const RECOVERED: &str = "recovered.tsv";

/// Why `recover` stops a job a broken session's ended agents left.
const STOP_REASON: &str = "its session broke off and its agents have ended";

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    /// The agent's files still change.
    Running,
    /// Whether an agent or a job has ended can't be told: only the operator can.
    Unsure,
    /// A job not proven gone.
    Job,
    /// A hand-back no session recorded; `true` until this run holds it.
    Handback(bool),
}

impl Kind {
    /// An agent that may still act.
    const fn agent(self) -> bool {
        matches!(self, Self::Running | Self::Unsure)
    }
}

/// One agent or job of a broken session that may still act, or a result of
/// it still to be recorded.
struct Hold {
    session: u32,
    id: String,
    kind: Kind,
    /// The steps of this run it holds, unfinished.
    steps: Vec<String>,
    /// The finished ones, held against `clean` alone.
    finished: Vec<String>,
    /// The agent's file stem, or the job's name.
    who: String,
    what: String,
    /// The broken session's run that has a hand-back.
    old: Option<PathBuf>,
}

impl Hold {
    fn all_steps(&self) -> Vec<String> {
        [self.steps.as_slice(), self.finished.as_slice()].concat()
    }

    fn line(&self) -> String {
        let kind = match self.kind {
            Kind::Running => "running",
            Kind::Unsure => "unsure",
            Kind::Job => "job",
            Kind::Handback(_) => "unrecorded",
        };
        let steps = self.all_steps().join(",");
        format!(
            "recovering {steps} session {} {kind} {}: {}",
            self.session, self.who, self.what
        )
    }
}

/// The loop directory of `run`, when it is a loop's.
fn loop_of(run: &Run) -> Option<PathBuf> {
    read_pairs(&run.dir.join(RUN_TSV))
        .get("loop")
        .map(PathBuf::from)
}

/// The sessions before this run's own that broke off or never ended, and
/// are not settled.
fn broken_before(run: &Run, dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let (_, key) = run.session();
    let settled = settled(dir)?;
    Ok(ledger(dir)?
        .into_iter()
        .take_while(|row| row.id != key)
        .filter(|row| row.verdict == BROKEN || row.verdict == "-")
        .filter(|row| !settled.contains(&(row.id.clone(), "-".to_owned())))
        .collect())
}

fn settled(dir: &Path) -> Result<BTreeSet<(String, String)>, String> {
    Ok(super::granting::read_ledger(&dir.join(RECOVERED))?
        .lines()
        .filter_map(|line| {
            let mut cells = line.split('\t');
            Some((cells.next()?.to_owned(), cells.next()?.to_owned()))
        })
        .collect())
}

fn settle(dir: &Path, id: &str, who: &str, why: &str) -> Result<(), String> {
    if settled(dir)?.contains(&(id.to_owned(), who.to_owned())) {
        return Ok(());
    }
    let path = dir.join(RECOVERED);
    let mut text = super::granting::read_ledger(&path)?;
    let _ = writeln!(text, "{id}\t{who}\t{}", one_line(why));
    write_atomic(&path, &text)
}

/// This run's unfinished and finished steps that the step `name` of the broken
/// session's runs is: the same name, or the same issue. `None` is every step.
fn steps_now(
    now: &StateTable,
    then: &[StateTable],
    name: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let issues: Vec<&String> = name.map_or_default(|name| {
        then.iter()
            .filter_map(|table| table.get(name)?.issue.as_ref())
            .collect()
    });
    let (finished, open): (Vec<_>, Vec<_>) = now
        .steps
        .iter()
        .filter(|step| {
            name.is_none_or(|name| step.name == name)
                || step
                    .issue
                    .as_ref()
                    .is_some_and(|issue| issues.contains(&issue))
        })
        .partition(|step| step.state.is_finished());
    let names = |steps: Vec<&larch_core::implement_epic::table::Step>| {
        steps.into_iter().map(|step| step.name.clone()).collect()
    };
    (names(open), names(finished))
}

/// The broken session `row` as this run's holds read it.
struct Broken<'a> {
    run: &'a Run,
    dir: &'a Path,
    row: &'a LedgerRow,
    now: StateTable,
    /// Its run directories: a `start-run` run again makes a further one.
    runs: Vec<Run>,
    then: Vec<StateTable>,
}

impl<'a> Broken<'a> {
    fn read(run: &'a Run, dir: &'a Path, row: &'a LedgerRow) -> Result<Self, String> {
        let runs: Vec<Run> = session_runs(dir, &run.epic(), row.session, &row.id)?
            .into_iter()
            .map(|dir| Run { dir })
            .collect();
        Ok(Self {
            run,
            dir,
            row,
            now: run.table()?,
            then: runs.iter().filter_map(|old| old.table().ok()).collect(),
            runs,
        })
    }

    fn hold(&self, kind: Kind, name: Option<&str>, who: &str, what: &str) -> Hold {
        let (steps, finished) = steps_now(&self.now, &self.then, name);
        Hold {
            session: self.row.session,
            id: self.row.id.clone(),
            kind,
            steps,
            finished,
            who: who.to_owned(),
            what: one_line(what),
            old: None,
        }
    }

    /// The step of the agent whose descriptions, its own first, are `chain`:
    /// that of the nearest that has one. An agent with none may act on every
    /// step.
    fn step_of<'c>(&self, chain: &'c [String]) -> Option<&'c str> {
        let known = |word: &str| {
            self.then.iter().any(|table| table.get(word).is_some())
                || self
                    .runs
                    .iter()
                    .any(|old| old.dir.join("steps").join(word).is_dir())
        };
        chain.iter().find_map(|description| {
            owner_step(description)
                .or_else(|| description.split(' ').next().filter(|word| known(word)))
        })
    }

    fn agents(&self) -> Result<Vec<SessionAgent>, String> {
        // The binding of the issued id names the transcript even with no run.
        let transcript = match (
            self.runs.last(),
            bindings::read_binding(&self.row.id, &self.run.epic()),
        ) {
            (_, Ok(Some(binding))) => {
                super::watching::check_transcript(Path::new(&binding.transcript))
            }
            (Some(old), _) => run_transcript(old),
            (None, Ok(None)) => Err("no binding names its transcript".to_owned()),
            (None, Err(why)) => Err(why),
        }?;
        let agents = agents_of_session(&session_dir_of(&transcript), self.row.session)?;
        if agents.is_empty() && !self.runs.is_empty() {
            return Err("its transcript shows no agent of it, yet it has a run".to_owned());
        }
        Ok(agents)
    }

    fn agent_holds(&self) -> Result<Vec<Hold>, String> {
        let agents = match self.agents() {
            Ok(agents) => agents,
            Err(why) => {
                let who = format!("session-{}", self.row.session);
                let what = format!("it and every agent it started: {why}");
                return Ok(vec![self.hold(Kind::Unsure, None, &who, &what)]);
            }
        };
        let mut holds = Vec::new();
        for agent in &agents {
            let (kind, why) = match &agent.end {
                AgentEnd::Ended => continue,
                AgentEnd::Running => (Kind::Running, "still at work"),
                AgentEnd::Unread(why) => (Kind::Unsure, why.as_str()),
            };
            let what = format!("`{}` {why}", agent.chain[0]);
            holds.push(self.hold(kind, self.step_of(&agent.chain), &agent.stem, &what));
        }
        holds.extend(self.lost_starts(&agents)?);
        Ok(holds)
    }

    /// The agents the session's runs show were started, or about to be, that
    /// are none of those read: by a brief with no hand-back since, else by the
    /// running list.
    fn lost_starts(&self, agents: &[SessionAgent]) -> Result<Vec<Hold>, String> {
        let mut holds = self.lost_briefs(agents)?;
        for old in &self.runs {
            let table = old.table()?;
            for step in old.lists().running {
                let has_agent = table
                    .get(&step)
                    .is_some_and(|row| matches!(row.kind, StepKind::Issue | StepKind::Skill));
                let read = agents
                    .iter()
                    .any(|agent| self.step_of(&agent.chain) == Some(step.as_str()));
                let brief = format!("{step}/");
                if has_agent && !read && !holds.iter().any(|hold| hold.who.starts_with(&brief)) {
                    holds.push(self.hold(
                        Kind::Unsure,
                        Some(&step),
                        &format!("{step}/running"),
                        &format!("the agent of {step}, which the session had running, is not read"),
                    ));
                }
            }
        }
        Ok(holds)
    }

    /// The briefs with no hand-back since and no agent read of their own. An
    /// agent stands for one brief alone, no newer than its start: the two
    /// fixers of a round have one description.
    fn lost_briefs(&self, agents: &[SessionAgent]) -> Result<Vec<Hold>, String> {
        let mut briefs = Vec::new();
        for old in &self.runs {
            for (step, dir) in swept(old, None)? {
                let carried = fs::read_to_string(dir.join(CARRIED)).unwrap_or_default();
                for name in super::file_names(&dir) {
                    let Some((role, number)) = started_by(&name) else {
                        continue;
                    };
                    if carried.lines().any(|line| line == name) {
                        continue;
                    }
                    let handback = match role {
                        Role::Fixer => dir.join(format!("fixer-{number}.md")),
                        _ => dir.join("handback.md"),
                    };
                    let written = modified(&dir.join(&name));
                    let done = modified(&handback) >= written;
                    let who = description(&step, role, number);
                    briefs.push((written, done, step.clone(), name, who));
                }
            }
        }
        // The newest brief has the fewest agents that can be its own.
        briefs.sort_by(|a, b| b.cmp(a));
        let mut taken = BTreeSet::new();
        let mut holds = Vec::new();
        for (written, done, step, name, who) in briefs {
            let written = written.and_then(|time| jiff::Timestamp::try_from(time).ok());
            let own = agents.iter().find(|agent| {
                // One with no end holds the step itself.
                let since = agent.started.map_or_else(
                    || !matches!(agent.end, AgentEnd::Ended),
                    |started| written.is_some_and(|written| started >= written),
                );
                since && agent.chain[0] == who && !taken.contains(&agent.stem)
            });
            if let Some(agent) = own {
                taken.insert(&agent.stem);
            } else if !done {
                holds.push(self.hold(
                    Kind::Unsure,
                    Some(&step),
                    &format!("{step}/{name}"),
                    &format!("`{who}` has a brief and no hand-back, and no agent of it is read"),
                ));
            }
        }
        Ok(holds)
    }

    /// The jobs and the scripted command of the step directory `dir` that are
    /// not proven gone.
    fn job_holds(&self, step: &str, dir: &Path) -> Vec<Hold> {
        let hold = |kind, who: &str, what: &str| self.hold(kind, Some(step), who, what);
        let (jobs, unread) = jobs_left_under(dir, &bindings::bgjob_registry_root());
        let mut holds: Vec<Hold> = jobs
            .iter()
            .map(|(job, pid)| {
                hold(
                    Kind::Job,
                    job,
                    &format!("process {pid} of {}", dir.display()),
                )
            })
            .collect();
        if let Some(why) = unread {
            let what = format!("the jobs of {}: {why}", dir.display());
            holds.push(hold(Kind::Unsure, &format!("{step}/jobs"), &what));
        }
        let lock = dir.join(super::scripted::SCRIPT_LOCK);
        let text = fs::read_to_string(&lock).unwrap_or_default();
        if let Some(pid) = larch_core::implement_epic::landing::lock_pid(&text)
            .filter(|_| super::locks::held(&text))
        {
            let what = format!("process {pid} of {}", dir.display());
            let proven = holder::split_start(&text).1.is_some()
                && larch_adapters::process_start(pid).is_some();
            match if proven { Some(true) } else { took(pid, &lock) } {
                Some(true) => holds.push(hold(Kind::Job, "script", &what)),
                Some(false) => {}
                None => holds.push(hold(
                    Kind::Unsure,
                    &format!("{step}/script"),
                    &format!("the scripted command, if it is {what}, whose start is unread"),
                )),
            }
        }
        holds
    }

    /// What of the session may still act, or is still to be recorded.
    fn left(&self) -> Result<Vec<Hold>, String> {
        let confirmed = settled(self.dir)?;
        let mut holds = self.agent_holds()?;
        for (at, old) in self.runs.iter().enumerate() {
            let mut between: Vec<Run> = self.runs[at + 1..]
                .iter()
                .map(|run| Run {
                    dir: run.dir.clone(),
                })
                .collect();
            between.extend(self.later()?);
            for (step, dir) in swept(old, None)? {
                holds.extend(self.job_holds(&step, &dir));
                if let Some((line, to_carry)) = left_handback(self.run, old, &between, &step)? {
                    holds.push(Hold {
                        steps: vec![step],
                        finished: Vec::new(),
                        old: Some(old.dir.clone()),
                        ..self.hold(Kind::Handback(to_carry), None, "handback.md", &line)
                    });
                }
            }
        }
        holds.retain(|hold| {
            !hold.kind.agent() || !confirmed.contains(&(hold.id.clone(), hold.who.clone()))
        });
        Ok(holds)
    }

    /// The runs of the sessions between this one and the run's own.
    fn later(&self) -> Result<Vec<Run>, String> {
        let (_, key) = self.run.session();
        let mut runs = Vec::new();
        for row in ledger(self.dir)?
            .iter()
            .skip_while(|row| row.id != self.row.id)
            .skip(1)
            .take_while(|row| row.id != key)
        {
            let dirs = session_runs(self.dir, &self.run.epic(), row.session, &row.id)?;
            runs.extend(dirs.into_iter().map(|dir| Run { dir }));
        }
        Ok(runs)
    }
}

/// The agent whose brief the step file `name` is: an owner's, a skill agent's
/// or a fixer's, and its number, a fixer's being its round, the same for the
/// `brief-fix-<n>-<k>.md` of the one that replaces it.
fn started_by(name: &str) -> Option<(Role, u32)> {
    let rest = name.strip_prefix("brief-")?.strip_suffix(".md")?;
    [Role::Owner, Role::Skill, Role::Fixer]
        .into_iter()
        .find_map(|role| {
            let number = match rest.strip_prefix(role.word())? {
                "" => 1,
                number => {
                    let number = number.strip_prefix('-')?;
                    let round = number
                        .split_once('-')
                        .filter(|(_, attempt)| {
                            role == Role::Fixer && attempt.parse::<u32>().is_ok()
                        })
                        .map_or(number, |(round, _)| round);
                    round.parse().ok()?
                }
            };
            Some((role, number))
        })
}

/// Whether the process `pid` can have taken `lock`, by its start: one that
/// started later has only the number of the one that did. `None` when a time
/// can't be read.
fn took(pid: u32, lock: &Path) -> Option<bool> {
    // The probe makes a runtime, and the caller may be on one.
    let started = std::thread::scope(|scope| {
        let probe = scope.spawn(|| SystemProcesses::new().start_time(pid));
        probe.join().ok().flatten()
    })?;
    let started = jiff::fmt::strtime::parse("%a %b %d %H:%M:%S %Y", started)
        .and_then(|time| time.to_datetime())
        .and_then(|time| jiff::tz::TimeZone::system().to_timestamp(time))
        .ok()?;
    let taken = jiff::Timestamp::try_from(modified(lock)?).ok()?;
    Some(started <= taken)
}

/// What of the broken session `row` may still act.
fn left_by(run: &Run, dir: &Path, row: &LedgerRow) -> Result<Vec<Hold>, String> {
    Broken::read(run, dir, row)?.left()
}

fn all_holds(run: &Run) -> Result<Vec<Hold>, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Vec::new());
    };
    let mut holds = Vec::new();
    for row in broken_before(run, &dir)? {
        holds.extend(left_by(run, &dir, &row)?);
    }
    holds.retain(|hold| !hold.steps.is_empty() || !hold.finished.is_empty());
    Ok(holds)
}

/// The steps held for a broken session's work, and their `recovering` lines.
///
/// # Errors
/// Names a loop or run file that can't be read: no step is then known free.
pub fn held(run: &Run) -> Result<(BTreeSet<String>, Vec<String>), String> {
    let holds = all_holds(run)?;
    let steps = holds
        .iter()
        .flat_map(|hold| hold.steps.iter().cloned())
        .collect();
    Ok((steps, holds.iter().map(Hold::line).collect()))
}

/// The `recovering` lines `start-run` prints, or why they can't be read.
pub fn start_lines(run: &Run) -> Vec<String> {
    held(run).map_or_else(
        |why| vec![format!("recovering unread {}", one_line(&why))],
        |(_, lines)| lines,
    )
}

/// Refuse to clean a held step, finished or not.
///
/// # Errors
/// That refusal, or [`held`]'s.
pub fn refuse(run: &Run, step: &str) -> Result<(), String> {
    all_holds(run)?
        .iter()
        .find(|hold| hold.all_steps().iter().any(|name| name == step))
        .map_or(Ok(()), |hold| Err(refusal(step, hold)))
}

fn refusal(step: &str, hold: &Hold) -> String {
    format!("step {step} is held for a broken session: {}", hold.line())
}

/// Refuse to record the hand-back `bytes`, which would end the work on `step`,
/// while a broken session left another of the step still to be recorded: the
/// step's new state would hide that one.
///
/// # Errors
/// That refusal, naming the other, or [`held`]'s.
pub fn refuse_hiding(run: &Run, step: &str, bytes: &[u8]) -> Result<(), String> {
    for hold in all_holds(run)? {
        let (Kind::Handback(true), Some(old)) = (hold.kind, &hold.old) else {
            continue;
        };
        let other = old.join("steps").join(step).join("handback.md");
        if hold.steps.iter().any(|name| name == step)
            && fs::read(&other).ok().as_deref() != Some(bytes)
        {
            return Err(format!(
                "this hand-back would end {step} and hide another of it that is not recorded, {}: move the superseded one of the two aside in its own directory, then record the one that stands",
                other.display()
            ));
        }
    }
    Ok(())
}

/// The run and the step of a command that would assign, land, close or clean
/// a step.
pub(super) fn acting(command: &super::ImplementEpicCommand) -> Option<(&PathBuf, &String)> {
    use super::ImplementEpicCommand as C;
    match command {
        C::Step(args) if args.operation != "give-up" => Some((&args.run, &args.step)),
        C::Brief(args) if args.work.is_none() => Some((&args.run, &args.step)),
        C::Land(args) if !args.check => Some((&args.run, &args.step)),
        C::Clean(args) => Some((&args.run, &args.step)),
        C::Chore(args) | C::ReformatDo(args) | C::SkillRecord(args) => {
            Some((&args.run, &args.step))
        }
        _ => None,
    }
}

/// Refuse a command that would assign, record, land, close or clean a held
/// step.
///
/// # Errors
/// As [`refuse`].
pub fn admit(command: &super::ImplementEpicCommand) -> Result<(), String> {
    use super::ImplementEpicCommand as C;
    let (run, step) = match command {
        C::Record(args) if !args.check => (&args.run, &args.step),
        _ => match acting(command) {
            Some(named) => named,
            None => return Ok(()),
        },
    };
    let clean = matches!(command, C::Clean(_));
    let record = matches!(command, C::Record(_) | C::SkillRecord(_));
    // `record` may need the step back in review before it takes a hand-back.
    let review = matches!(command, C::Step(args) if args.operation == "review");
    // A path that is no run directory is left to the verb to refuse.
    Run::open(run).map_or(Ok(()), |run| {
        if clean {
            return refuse(&run, step);
        }
        let mut holds = all_holds(&run)?;
        holds.retain(|hold| hold.steps.iter().any(|name| name == step));
        let carried = holds.iter().any(|hold| hold.kind == Kind::Handback(false));
        let free = record || review && carried;
        holds
            .iter()
            .find(|hold| !(free && matches!(hold.kind, Kind::Handback(_))))
            .map_or(Ok(()), |hold| Err(refusal(step, hold)))
    })
}

/// What the question about `holds` of one session says; each agent's
/// `(<stem>)` binds the answer to it.
fn question(holds: &[&Hold], steps: &str) -> String {
    let who: Vec<String> = holds
        .iter()
        .map(|hold| format!("{} ({})", hold.what, hold.who))
        .collect();
    format!(
        "Session {} ({}) broke off, and larch can't tell whether these, which may act on {steps}, have stopped: {}. Stop each one, then say when each has stopped.",
        holds[0].session,
        holds[0].id,
        who.join("; ")
    )
}

fn names(why: &str, hold: &Hold) -> bool {
    why.starts_with(&format!("Session {} ({}) broke off", hold.session, hold.id))
        && why.contains(&format!("({})", hold.who))
}

/// The listed question `reference`, as it was asked, and the words of the
/// operator's recorded answer to it.
///
/// # Errors
/// Names a ref that is no listed question, or one with no recorded answer.
pub(super) fn answered_question(
    run: &Run,
    reference: &str,
) -> Result<(WaitingRow, Occurrence, String), String> {
    let dir = &loop_of(run).ok_or_else(|| format!("no loop holds an answer to {reference}"))?;
    let row = run
        .waiting()?
        .into_iter()
        .find(|row| row.reference == reference && row.kind == WaitingKind::Question)
        .ok_or_else(|| format!("`{reference}` is no question on the waiting list"))?;
    let answered = Evidence::<Answered>::read(dir)?;
    let asked = super::issuing::occurrence(dir, Some(&run.dir), &row)?;
    let words = match answered.to(&asked) {
        Some(answer) => Some(answer.words()),
        None => pending(dir, &answered, &asked)?,
    };
    let words =
        words.ok_or_else(|| format!("the operator's answer to {reference} is not recorded"))?;
    Ok((row, asked, words))
}

/// Take the operator's recorded answer to the question `reference` as the end
/// of the agents it names.
fn confirm(run: &Run, dir: &Path, reference: &str) -> Result<(), String> {
    let (row, ..) = answered_question(run, reference)?;
    if !row.why.starts_with("Session ") || !row.why.contains(") broke off, ") {
        return Err(format!("{reference} asks of no broken session's agents"));
    }
    for hold in all_holds(run)?
        .iter()
        .filter(|hold| hold.kind.agent() && names(&row.why, hold))
    {
        settle(
            dir,
            &hold.id,
            &hold.who,
            &format!("the operator's answer to {reference}"),
        )?;
    }
    super::steps::settle_two(run, reference, None, None, &Pace::real()).map(drop)
}

/// Bring each hand-back no session recorded into this run, once nothing that
/// may still act holds its step, for `record` to take: one at a time, the
/// oldest first, so none replaces another still to be recorded.
fn carry_handbacks(run: &Run) -> Result<Vec<String>, String> {
    let holds = all_holds(run)?;
    let busy: BTreeSet<&String> = holds
        .iter()
        .filter(|hold| !matches!(hold.kind, Kind::Handback(_)))
        .flat_map(|hold| &hold.steps)
        .collect();
    let mut waiting = Vec::new();
    let mut here = BTreeSet::new();
    for hold in &holds {
        let (Kind::Handback(to_carry), Some(old)) = (hold.kind, &hold.old) else {
            continue;
        };
        for step in &hold.steps {
            if !to_carry || own_waits(run, step)? {
                here.insert(step);
            } else if !busy.contains(step) {
                let file = old.join("steps").join(step).join("handback.md");
                waiting.push((modified(&file), old, step));
            }
        }
    }
    waiting.sort();
    let mut lines = Vec::new();
    for (_, old, step) in waiting {
        if !here.insert(step) {
            continue;
        }
        match carry_step(run, &Run { dir: old.clone() }, step) {
            Ok(carried) => lines.extend(carried),
            Err(why) => lines.push(format!("uncarried {step} {}", one_line(&why))),
        }
    }
    Ok(lines)
}

/// `recover`: stop the jobs whose agents have ended, carry the hand-backs no
/// session recorded, ask the operator about each agent whose end can't be
/// told, settle each session with nothing left, and print what is still held.
///
/// # Errors
/// Refuses protocol 1 and a `--confirmed` with no recorded answer.
pub fn recover(args: &RecoverArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if run.protocol()? != 2 {
        return Err("recover is protocol 2's".to_owned());
    }
    let Some(dir) = loop_of(&run) else {
        return Ok(Outcome::ok(vec!["recovered".to_owned()]));
    };
    if let Some(reference) = &args.confirmed {
        confirm(&run, &dir, reference)?;
    }
    let mut lines = Vec::new();
    let rows = broken_before(&run, &dir)?;
    for row in &rows {
        let broken = Broken::read(&run, &dir, row)?;
        let holds = broken.left()?;
        // A job goes once no agent that could still need it is left.
        let busy = |step: &str| {
            let (mut steps, finished) = steps_now(&broken.now, &broken.then, Some(step));
            steps.extend(finished);
            holds.iter().any(|hold| {
                hold.kind.agent()
                    && (steps.is_empty()
                        || hold.all_steps().iter().any(|name| steps.contains(name)))
            })
        };
        for old in &broken.runs {
            let free: Vec<_> = swept(old, None)?
                .into_iter()
                .filter(|(step, _)| !busy(step))
                .collect();
            lines.extend(stop_step_jobs(old, &free, STOP_REASON)?);
        }
    }
    lines.extend(carry_handbacks(&run)?);
    for row in &rows {
        if left_by(&run, &dir, row)?.is_empty() {
            settle(&dir, &row.id, "-", "its agents and jobs have ended")?;
            lines.push(format!("recovered session {}", row.session));
        }
    }
    let holds = all_holds(&run)?;
    let mut asked: Vec<String> = Vec::new();
    for row in run
        .waiting()?
        .into_iter()
        .filter(|row| row.kind == WaitingKind::Question)
    {
        if !row.why.starts_with("Session ") || !row.why.contains(") broke off, ") {
            continue;
        }
        if holds.iter().any(|hold| names(&row.why, hold)) {
            asked.push(row.why);
        } else {
            super::steps::settle_two(
                &run,
                &row.reference,
                None,
                Some("each agent it names has ended"),
                &Pace::real(),
            )?;
        }
    }
    let mut groups: BTreeMap<(String, Vec<String>), Vec<&Hold>> = BTreeMap::new();
    for hold in holds
        .iter()
        .filter(|hold| hold.kind == Kind::Unsure && !asked.iter().any(|why| names(why, hold)))
    {
        groups
            .entry((hold.id.clone(), hold.all_steps()))
            .or_default()
            .push(hold);
    }
    for ((_, steps), group) in groups {
        let reference = ask_once(&run, &steps, &question(&group, &steps.join(", ")))?;
        lines.push(format!("asked {reference} {}", steps.join(",")));
    }
    lines.extend(holds.iter().map(Hold::line));
    if holds.is_empty() {
        lines.push("recovered".to_owned());
    }
    Ok(Outcome::ok(lines))
}
