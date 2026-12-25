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
    carrying::{carry_step, left_handback},
    ledger::{RUN_TSV, ledger, read_pairs, session_run},
    operator_answers::pending,
    replying::{stop_step_jobs, swept},
    waitlist::ask_once,
    watching::{AgentEnd, agents_of_session, run_transcript, session_dir_of},
    write_atomic,
};
use crate::bgjob_commands::jobs_left_under;
use larch_core::implement_epic::{
    cost::owner_step,
    evidence::Evidence,
    ledger::{BROKEN, LedgerRow},
    operator_answers::Answered,
    table::{StateTable, WaitingKind, one_line},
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
    /// Whether the agent has ended can't be told: only the operator can.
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
    /// The agent's file stem, or the job's name.
    who: String,
    what: String,
}

impl Hold {
    fn line(&self) -> String {
        let kind = match self.kind {
            Kind::Running => "running",
            Kind::Unsure => "unsure",
            Kind::Job => "job",
            Kind::Handback(_) => "unrecorded",
        };
        let steps = self.steps.join(",");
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

/// This run's unfinished steps that the earlier run's step `name` is: the
/// same name, or the same issue. `None` is every unfinished step.
fn steps_now(now: &StateTable, then: Option<&StateTable>, name: Option<&str>) -> Vec<String> {
    let issue = name.and_then(|name| then?.get(name)?.issue.clone());
    now.steps
        .iter()
        .filter(|step| !step.state.is_finished())
        .filter(|step| {
            name.is_none_or(|name| step.name == name) || (issue.is_some() && step.issue == issue)
        })
        .map(|step| step.name.clone())
        .collect()
}

/// What of the broken session `row` may still act, its finished steps too
/// (with no step of this run).
fn left_by(run: &Run, dir: &Path, row: &LedgerRow) -> Result<Vec<Hold>, String> {
    let epic = run.epic();
    let now = run.table()?;
    let old = session_run(dir, None, &epic, row.session, &row.id).map(|dir| Run { dir });
    let then = old.as_ref().and_then(|old| old.table().ok());
    let hold = |kind, name: Option<&str>, who: &str, what: &str| Hold {
        session: row.session,
        id: row.id.clone(),
        kind,
        steps: steps_now(&now, then.as_ref(), name),
        who: who.to_owned(),
        what: one_line(what),
    };
    let known = |word: &str| {
        then.as_ref().is_some_and(|table| table.get(word).is_some())
            || old
                .as_ref()
                .is_some_and(|old| old.dir.join("steps").join(word).is_dir())
    };
    // The binding of the issued id names the transcript even with no run.
    let transcript = match (&old, bindings::read_binding(&row.id, &epic)) {
        (_, Ok(Some(binding))) => super::watching::check_transcript(Path::new(&binding.transcript)),
        (Some(old), _) => run_transcript(old),
        (None, Ok(None)) => Err("no binding names its transcript".to_owned()),
        (None, Err(why)) => Err(why),
    };
    let agents = transcript
        .and_then(|path| agents_of_session(&session_dir_of(&path), row.session))
        .and_then(|agents| {
            if agents.is_empty() && old.is_some() {
                Err("its transcript shows no agent of it, yet it has a run".to_owned())
            } else {
                Ok(agents)
            }
        });
    let confirmed = settled(dir)?;
    let mut holds = Vec::new();
    match agents {
        Err(why) => {
            let who = format!("session-{}", row.session);
            holds.push(hold(
                Kind::Unsure,
                None,
                &who,
                &format!("it and every agent it started: {why}"),
            ));
        }
        Ok(agents) => {
            for agent in agents {
                let (kind, why) = match &agent.end {
                    AgentEnd::Ended => continue,
                    AgentEnd::Running => (Kind::Running, "still at work".to_owned()),
                    AgentEnd::Unread(why) => (Kind::Unsure, why.clone()),
                };
                // Its step is that of the nearest agent above it that has
                // one; an agent with none may act on every step.
                let step = agent.chain.iter().find_map(|description| {
                    owner_step(description)
                        .or_else(|| description.split(' ').next().filter(|word| known(word)))
                });
                let what = format!("`{}` {why}", agent.chain[0]);
                holds.push(hold(kind, step, &agent.stem, &what));
            }
        }
    }
    holds.retain(|hold| !confirmed.contains(&(hold.id.clone(), hold.who.clone())));
    if let Some(old) = &old {
        let registry = bindings::bgjob_registry_root();
        for (step, dir) in swept(old, None)? {
            for (job, pid) in jobs_left_under(&dir, &registry) {
                holds.push(hold(
                    Kind::Job,
                    Some(&step),
                    &job,
                    &format!("process {pid} of {}", dir.display()),
                ));
            }
            let lock =
                fs::read_to_string(dir.join(super::scripted::SCRIPT_LOCK)).unwrap_or_default();
            if let Some(pid) = larch_core::implement_epic::landing::lock_pid(&lock)
                .filter(|pid| super::locks::alive(*pid))
            {
                holds.push(hold(
                    Kind::Job,
                    Some(&step),
                    "script",
                    &format!("process {pid} of {}", dir.display()),
                ));
            }
            // A form no `record` takes is no result: the step goes on without.
            if let Some((line, to_carry)) =
                left_handback(run, old, &step)?.filter(|(line, _)| line.starts_with("ahead "))
            {
                holds.push(Hold {
                    steps: vec![step.clone()],
                    ..hold(Kind::Handback(to_carry), None, "handback.md", &line)
                });
            }
        }
    }
    Ok(holds)
}

fn all_holds(run: &Run) -> Result<Vec<Hold>, String> {
    let Some(dir) = loop_of(run) else {
        return Ok(Vec::new());
    };
    let mut holds = Vec::new();
    for row in broken_before(run, &dir)? {
        holds.extend(left_by(run, &dir, &row)?);
    }
    holds.retain(|hold| !hold.steps.is_empty());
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

/// Refuse to assign, land, close or clean a held step.
///
/// # Errors
/// That refusal, or [`held`]'s.
pub fn refuse(run: &Run, step: &str) -> Result<(), String> {
    refuse_for(run, step, |_| true)
}

fn refuse_for(run: &Run, step: &str, counts: impl Fn(Kind) -> bool) -> Result<(), String> {
    all_holds(run)?
        .iter()
        .find(|hold| counts(hold.kind) && hold.steps.iter().any(|name| name == step))
        .map_or(Ok(()), |hold| {
            Err(format!(
                "step {step} is held for a broken session: {}",
                hold.line()
            ))
        })
}

/// Refuse a command that would assign, land, close or clean a held step.
///
/// # Errors
/// As [`refuse`].
pub fn admit(command: &super::ImplementEpicCommand) -> Result<(), String> {
    use super::ImplementEpicCommand as C;
    let (run, step) = match command {
        C::Step(args) if args.operation != "give-up" => (&args.run, &args.step),
        C::Brief(args) if args.work.is_none() => (&args.run, &args.step),
        C::Land(args) if !args.check => (&args.run, &args.step),
        C::Clean(args) => (&args.run, &args.step),
        C::Chore(args) | C::ReformatDo(args) => (&args.run, &args.step),
        _ => return Ok(()),
    };
    // `record` may need the step back in review before it takes a hand-back.
    let review = matches!(command, C::Step(args) if args.operation == "review");
    // A path that is no run directory is left to the verb to refuse.
    Run::open(run).map_or(Ok(()), |run| {
        refuse_for(&run, step, |kind| {
            !(review && matches!(kind, Kind::Handback(false)))
        })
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
        "Session {} ({}) broke off, and larch can't tell whether these agents, which may act on {steps}, have stopped: {}. Stop each one, then say when each has stopped.",
        holds[0].session,
        holds[0].id,
        who.join("; ")
    )
}

fn names(why: &str, hold: &Hold) -> bool {
    why.starts_with(&format!("Session {} ({}) broke off", hold.session, hold.id))
        && why.contains(&format!("({})", hold.who))
}

/// Take the operator's recorded answer to the question `reference` as the end
/// of the agents it names.
fn confirm(run: &Run, dir: &Path, reference: &str) -> Result<(), String> {
    let row = run
        .waiting()?
        .into_iter()
        .find(|row| row.reference == reference && row.kind == WaitingKind::Question)
        .ok_or_else(|| format!("`{reference}` is no question on the waiting list"))?;
    let answered = Evidence::<Answered>::read(dir)?;
    if answered.to(reference, &row.why).is_none()
        && pending(dir, &answered, reference, &row.why)?.is_none()
    {
        return Err(format!(
            "the operator's answer to {reference} is not recorded"
        ));
    }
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
/// may still act holds its step, for `record` to take.
fn carry_handbacks(run: &Run, dir: &Path) -> Result<Vec<String>, String> {
    let holds = all_holds(run)?;
    let busy: BTreeSet<&String> = holds
        .iter()
        .filter(|hold| !matches!(hold.kind, Kind::Handback(_)))
        .flat_map(|hold| &hold.steps)
        .collect();
    let mut lines = Vec::new();
    for hold in holds
        .iter()
        .filter(|hold| hold.kind == Kind::Handback(true))
    {
        let old = session_run(dir, None, &run.epic(), hold.session, &hold.id);
        for step in hold.steps.iter().filter(|step| !busy.contains(step)) {
            let Some(old) = &old else { continue };
            match carry_step(run, &Run { dir: old.clone() }, step) {
                Ok(carried) => lines.extend(carried),
                Err(why) => lines.push(format!("uncarried {step} {}", one_line(&why))),
            }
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
    let broken = broken_before(&run, &dir)?;
    for row in &broken {
        let holds = left_by(&run, &dir, row)?;
        if let Some(old) = session_run(&dir, None, &run.epic(), row.session, &row.id) {
            // A job goes once no agent that could still need it is left.
            let old = Run { dir: old };
            let busy = |step: &str| {
                let steps = steps_now(
                    &run.table().unwrap_or_default(),
                    old.table().ok().as_ref(),
                    Some(step),
                );
                holds.iter().any(|hold| {
                    hold.kind.agent()
                        && (steps.is_empty() || hold.steps.iter().any(|name| steps.contains(name)))
                })
            };
            let free: Vec<_> = swept(&old, None)?
                .into_iter()
                .filter(|(step, _)| !busy(step))
                .collect();
            lines.extend(stop_step_jobs(&old, &free, STOP_REASON)?);
        }
    }
    lines.extend(carry_handbacks(&run, &dir)?);
    for row in &broken {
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
            .entry((hold.id.clone(), hold.steps.clone()))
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
