//! The scheduler (section 3, The scheduler): a pure function of the run's state. It calls no
//! API and prints action lines in table order, one `waiting` line per waiting
//! row, then a verdict.
//!
//! Under protocol 2 (#9162) `land` also needs a free `blocked_by`, a skill
//! step an earlier session left `doing` gets `close`, a `close` counts as an
//! act unless the merged step's note says what it waits for, a drain counts
//! only work that must still hand back, `done` needs an empty waiting list,
//! and a skill step under way frees each project once its own PRs there
//! merged. When `AGENTS` slots are short, a ready step in `review` takes one
//! first, then a ready `doing` step, then `todo` steps; lines still print in
//! table order. Protocol 1 is version 58's scheduler, unchanged.
//!
//! Under protocol 2 the epic's `Parallel: <project> <n>` lines (#9163) also
//! cap how many of one project's steps are under way at once, and a step
//! under way that waits lends its place to what it waits for.
//!
//! Under protocol 2 a run's limit (#9161) holds each `todo` step it would
//! leave unable to merge, and ends the run with `limit <n>` once the counted
//! steps are finished.

use super::limit::Room;
use super::table::{
    StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow, project_of, reference_step,
};
use super::waiting::person_holds;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Everything the scheduler reads.
#[derive(Clone, Copy, Debug)]
pub struct Inputs<'a> {
    /// The steps held while a broken session's work may still act (#9777).
    pub recovering: &'a [String],
    /// The steps held while their hand-back is recorded only in part (#9790).
    pub unfinished: &'a [String],
    pub table: &'a StateTable,
    pub waiting: &'a [WaitingRow],
    /// Steps with an agent or a scripted command under way.
    pub running: &'a [String],
    /// The `AGENTS` limit.
    pub agents: usize,
    pub draining: bool,
    /// The run was marked as having no skill steps.
    pub no_skill_steps: bool,
    /// Steps whose agent's hand-back is recorded, with no successor started
    /// since (protocol 2's drain count).
    pub handed_back: &'a [String],
    /// Steps whose `script.lock` holder process is alive.
    pub scripted: &'a [String],
    /// The epic's `Parallel:` caps, by project (protocol 2).
    pub caps: &'a BTreeMap<String, usize>,
    /// The run's limit (protocol 2, #9161), if it has one.
    pub limit: Option<Limit<'a>>,
}

/// A run's limit as `next` reads it: `n`, and the steps counted so far.
#[derive(Clone, Copy, Debug)]
pub struct Limit<'a> {
    pub n: usize,
    pub counted: &'a [String],
}

/// A skill step's PR state in its `head` cell (protocol 2) that frees its
/// project.
const PR_MERGED: &str = "merged";

/// The steps held: each waiting row's `holds`, plus a person row's own step.
/// Under protocol 2 an unfinished person step also holds what its note
/// records ([`person_holds`]), with or without its row (#9773).
#[must_use]
pub fn held<'a>(table: &'a StateTable, waiting: &'a [WaitingRow]) -> BTreeSet<&'a str> {
    let mut held = BTreeSet::new();
    for step in table.steps.iter().filter(|step| {
        table.protocol == 2 && step.kind == StepKind::Person && !step.state.is_finished()
    }) {
        // Another person step may hold this one, whatever the table's order.
        let holds = person_holds(&step.note).into_iter().flatten();
        held.extend(holds.filter(|name| *name != step.name));
    }
    for row in waiting {
        held.extend(row.holds.iter().map(String::as_str));
        if row.kind == WaitingKind::Person {
            held.insert(row.reference.as_str());
        }
    }
    held
}

/// Whether every `blocked_by` or `merge_after` item is freed
/// ([`StateTable::freed`]).
fn freed(table: &StateTable, items: &[String]) -> bool {
    items.iter().all(|item| table.freed(item))
}

/// The `blocked_by` items of `step` that are not free, as written.
///
/// Under protocol 2 a plain item naming a skill step under way is also free once
/// every PR of that skill step in `step`'s issue's project merged
/// ([`project_freed`]); protocol 1 frees an item only by
/// [`StateTable::freed`].
#[must_use]
pub fn unfreed_blockers<'a>(table: &StateTable, step: &'a Step) -> Vec<&'a str> {
    step.blocked_by
        .iter()
        .filter(|item| {
            !(table.freed(item) || (table.protocol == 2 && project_freed(table, step, item)))
        })
        .map(String::as_str)
        .collect()
}

/// Why `step` may not merge now: `blocked_by <items>` or `merge_after
/// <items>`, the items not free as written. Protocol 1 checks `merge_after`
/// alone.
#[must_use]
pub fn unmet(table: &StateTable, step: &Step) -> Option<String> {
    if table.protocol == 2 {
        let unfree = unfreed_blockers(table, step);
        if !unfree.is_empty() {
            return Some(format!("blocked_by {}", unfree.join(",")));
        }
    }
    let after: Vec<&str> = step
        .merge_after
        .iter()
        .filter(|item| !table.freed(item))
        .map(String::as_str)
        .collect();
    (!after.is_empty()).then(|| format!("merge_after {}", after.join(",")))
}

/// Whether the plain `blocked_by` item `item` of `step` names a skill step
/// `doing` whose PRs in `step`'s issue's project, at least one, are all
/// `merged` in its `head` cell, which lists each PR's state in `mr` order.
fn project_freed(table: &StateTable, step: &Step, item: &str) -> bool {
    let (name, agreed) = reference_step(item);
    let Some(skill) = table.get(name) else {
        return false;
    };
    if agreed || skill.kind != StepKind::Skill || skill.state != StepState::Doing {
        return false;
    }
    let Some(project) = step.issue.as_deref().and_then(project_of) else {
        return false;
    };
    let mut ours = skill
        .mr
        .iter()
        .enumerate()
        .filter(|(_, pr)| project_of(pr) == Some(project))
        .peekable();
    ours.peek().is_some()
        && ours.all(|(index, _)| {
            skill
                .head
                .get(index)
                .is_some_and(|state| state == PR_MERGED)
        })
}

/// Whether a merged step's note says what the session agent still waits for:
/// `left: ` at its start or right after `; `.
fn note_waits(note: &str) -> bool {
    note.starts_with("left: ") || note.contains("; left: ")
}

/// The project a `Parallel:` line can cap a step in: an issue or reformat
/// step's issue's project. Other kinds, and a step with no issue, are in
/// none.
#[must_use]
pub fn paced_project(step: &Step) -> Option<&str> {
    matches!(step.kind, StepKind::Issue | StepKind::Reformat)
        .then_some(step.issue.as_deref())
        .flatten()
        .and_then(project_of)
}

/// Whether a step counts against its project's cap: `doing`, `review` or
/// `agreed`.
const fn paces(state: StepState) -> bool {
    matches!(
        state,
        StepState::Doing | StepState::Review | StepState::Agreed
    )
}

/// A lender's place in one capped project: whether a step under way uses it,
/// and the `todo` steps there it may go to.
struct Place<'a> {
    project: &'a str,
    used: bool,
    reaches: BTreeSet<&'a str>,
}

/// One pass's pacing (protocol 2, #9163): each capped project's steps under
/// way, and the places the steps under way that wait lend.
struct Pacing<'a> {
    caps: &'a BTreeMap<String, usize>,
    under: BTreeMap<&'a str, usize>,
    places: Vec<Place<'a>>,
}

impl<'a> Pacing<'a> {
    fn new(table: &'a StateTable, caps: &'a BTreeMap<String, usize>) -> Self {
        let mut pacing = Self {
            caps,
            under: BTreeMap::new(),
            places: Vec::new(),
        };
        for step in &table.steps {
            if let Some(project) = pacing.capped(step).filter(|_| paces(step.state)) {
                *pacing.under.entry(project).or_default() += 1;
            }
        }
        for lender in &table.steps {
            if pacing.capped(lender).is_none() || !paces(lender.state) || !waits(table, lender) {
                continue;
            }
            let mut places: BTreeMap<&str, Place<'a>> = BTreeMap::new();
            for reached in walk(table, lender) {
                let Some(project) = pacing.capped(reached) else {
                    continue;
                };
                let place = places.entry(project).or_insert_with(|| Place {
                    project,
                    used: false,
                    reaches: BTreeSet::new(),
                });
                if paces(reached.state) {
                    place.used = true;
                } else {
                    place.reaches.insert(reached.name.as_str());
                }
            }
            pacing.places.extend(places.into_values());
        }
        pacing
    }

    /// The step's project when a `Parallel:` line caps it.
    fn capped(&self, step: &'a Step) -> Option<&'a str> {
        paced_project(step).filter(|project| self.caps.contains_key(*project))
    }

    /// Whether the `todo` step `name` in `project` may start: below the cap,
    /// or on a place lent to it that no step uses yet.
    fn may_start(&self, name: &str, project: &str) -> bool {
        let under = self.under.get(project).copied().unwrap_or_default();
        under < self.caps.get(project).copied().unwrap_or(usize::MAX)
            || self.places.iter().any(|place| {
                place.project == project && !place.used && place.reaches.contains(name)
            })
    }

    /// The step `name` in `project` started: it counts, and uses every place
    /// lent to it there.
    fn started(&mut self, name: &str, project: &'a str) {
        *self.under.entry(project).or_default() += 1;
        for place in &mut self.places {
            if place.project == project && place.reaches.contains(name) {
                place.used = true;
            }
        }
    }
}

/// Whether a step waits: its `blocked_by` is not free, or it is `agreed` and
/// its `merge_after` is not free.
fn waits(table: &StateTable, step: &Step) -> bool {
    !unfreed_blockers(table, step).is_empty()
        || (step.state == StepState::Agreed && !freed(table, &step.merge_after))
}

/// The steps a waiting lender waits for, walking back and skipping steps that
/// are `merged`, `done` or `dropped`: from the lender its `blocked_by`, and its
/// `merge_after` when it is `agreed`; from a plain item `x`, `x` and then
/// `x`'s `blocked_by` and `merge_after`; from `x:agreed`, `x` alone when it is
/// `agreed`, else `x` and then `x`'s `blocked_by`.
fn walk<'a>(table: &'a StateTable, lender: &'a Step) -> Vec<&'a Step> {
    let mut queue: VecDeque<&str> = lender.blocked_by.iter().map(String::as_str).collect();
    if lender.state == StepState::Agreed {
        queue.extend(lender.merge_after.iter().map(String::as_str));
    }
    let mut seen = BTreeSet::new();
    let mut reached: Vec<&Step> = Vec::new();
    while let Some(item) = queue.pop_front() {
        if !seen.insert(item) {
            continue;
        }
        let (name, agreed) = reference_step(item);
        let Some(step) = table.get(name) else {
            continue;
        };
        if step.name == lender.name
            || matches!(
                step.state,
                StepState::Merged | StepState::Done | StepState::Dropped
            )
        {
            continue;
        }
        if !reached.iter().any(|known| known.name == step.name) {
            reached.push(step);
        }
        if agreed && step.state == StepState::Agreed {
            continue;
        }
        queue.extend(step.blocked_by.iter().map(String::as_str));
        if !agreed {
            queue.extend(step.merge_after.iter().map(String::as_str));
        }
    }
    reached
}

/// The steps `held` with those held for a broken session or an unfinished
/// recording, and how many of the latter two the session waits for: a broken
/// session's when no question asks about it (#9777), and every recording,
/// whose own waiting row may be there already (#9790).
fn with_recovering<'a>(
    mut held: BTreeSet<&'a str>,
    inputs: Inputs<'a>,
) -> (BTreeSet<&'a str>, usize) {
    let before = held.len();
    held.extend(inputs.recovering.iter().map(String::as_str));
    let unasked = held.len() - before;
    held.extend(inputs.unfinished.iter().map(String::as_str));
    (held, unasked + inputs.unfinished.len())
}

/// Run the scheduler.
///
/// # Errors
/// Refuses a skill step in a run marked as having none.
pub fn next(inputs: Inputs<'_>) -> Result<Vec<String>, String> {
    let table = inputs.table;
    let v2 = table.protocol == 2;
    let (held, recovering) = with_recovering(held(table, inputs.waiting), inputs);
    let running: BTreeSet<&str> = inputs.running.iter().map(String::as_str).collect();
    let with_agent = table
        .steps
        .iter()
        .filter(|step| running.contains(step.name.as_str()) && holds_agent(step.kind))
        .count();
    let mut slots = inputs.agents.saturating_sub(with_agent);
    let mut pacing = (v2 && !inputs.caps.is_empty()).then(|| Pacing::new(table, inputs.caps));
    let mut room = inputs
        .limit
        .filter(|_| v2)
        .map(|limit| Room::new(table, limit.n, limit.counted, &running));
    let mut drain_held = false;
    let mut lines = Vec::new();
    let mut acted = false;
    if let Some(step) = table
        .steps
        .iter()
        .find(|step| inputs.no_skill_steps && step.kind == StepKind::Skill)
    {
        return Err(format!(
            "step `{}` is a skill step in a run with none",
            step.name
        ));
    }
    let mut order: Vec<usize> = (0..table.steps.len()).collect();
    if v2 {
        order.sort_by_key(|&index| slot_rank(table.steps[index].state));
    }
    for index in order {
        let step = &table.steps[index];
        let name = step.name.as_str();
        if running.contains(name) {
            continue;
        }
        let blockers_free = if v2 {
            unfreed_blockers(table, step).is_empty()
        } else {
            freed(table, &step.blocked_by)
        };
        let mut context = StepContext {
            ready: blockers_free && !held.contains(name),
            held: held.contains(name),
            landable: freed(table, &step.merge_after) && (!v2 || blockers_free),
            protocol: table.protocol,
        };
        let paced = pacing
            .as_ref()
            .and_then(|pacing| pacing.capped(step))
            .filter(|_| step.state == StepState::Todo);
        if let (Some(pacing), Some(project)) = (&pacing, paced) {
            context.ready &= pacing.may_start(name, project);
        }
        let fresh = room.as_ref().is_some_and(|room| room.fresh(step));
        if let Some(room) = room.as_mut().filter(|room| fresh && !room.affords(step)) {
            room.held |= context.ready;
            continue;
        }
        if let Some(line) = action(step, context, inputs.draining, &mut slots) {
            if let (Some(pacing), Some(project)) = (&mut pacing, paced) {
                pacing.started(name, project);
            }
            if let Some(room) = room.as_mut().filter(|_| fresh) {
                room.start(step);
            }
            acted |= if v2 {
                counts(step, &line)
            } else {
                !line.starts_with("close ")
            };
            lines.push((index, line));
        } else {
            drain_held |= inputs.draining && drained(step, context);
        }
    }
    lines.sort_by_key(|&(index, _)| index);
    let mut lines: Vec<String> = lines.into_iter().map(|(_, line)| line).collect();
    for row in inputs.waiting {
        lines.push(waiting_line(row));
    }
    let limited = room.as_ref().and_then(|room| {
        let reached =
            (room.spare() == 0 || room.held) && !drain_held && room.paid_finished() && !room.busy();
        inputs
            .limit
            .filter(|_| reached && recovering == 0)
            .map(|limit| limit.n)
    });
    lines.push(if v2 {
        verdict_v2(inputs, &running, &held, acted, limited, recovering)
    } else {
        verdict(inputs, &running, acted)
    });
    Ok(lines)
}

/// A step's place in protocol 2's pass, so that steps under way take the
/// `AGENTS` slots first: `review`, then `doing`, then the rest. The pass is
/// stable, so each group keeps table order, and its lines print in table order.
/// Pacing and a limit read `todo` steps alone, whose order this keeps.
const fn slot_rank(state: StepState) -> u8 {
    match state {
        StepState::Review => 0,
        StepState::Doing => 1,
        _ => 2,
    }
}

/// Whether a protocol-2 action line is an act: every line but a `close` of a
/// merged step whose note says what it waits for ([`note_waits`]); a skill
/// step's `close` always counts.
fn counts(step: &Step, line: &str) -> bool {
    !line.starts_with("close ")
        || step.kind == StepKind::Skill
        || !(step.state == StepState::Merged && note_waits(&step.note))
}

/// Whether a draining pass gave `step` no line only for the drain: a ready
/// step that would start, a person step aside (its line prints in a drain).
fn drained(step: &Step, context: StepContext) -> bool {
    context.ready
        && step.kind != StepKind::Person
        && matches!(
            step.state,
            StepState::Todo | StepState::Doing | StepState::Review
        )
}

/// Whether a step of this kind holds an agent while it runs.
const fn holds_agent(kind: StepKind) -> bool {
    matches!(kind, StepKind::Issue | StepKind::Skill)
}

#[derive(Clone, Copy)]
struct StepContext {
    ready: bool,
    held: bool,
    landable: bool,
    /// The run's protocol.
    protocol: u8,
}

fn action(step: &Step, context: StepContext, draining: bool, slots: &mut usize) -> Option<String> {
    let name = &step.name;
    match step.state {
        StepState::Agreed if context.landable && !context.held => Some(format!("land {name}")),
        StepState::Merged if !context.held => Some(format!("close {name}")),
        // An earlier session started it and nothing holds it now: the session
        // agent reads its PRs, then closes it or starts its agent again.
        StepState::Doing if context.protocol == 2 && step.kind == StepKind::Skill => {
            (!context.held).then(|| format!("close {name}"))
        }
        StepState::Todo | StepState::Doing | StepState::Review if context.ready => {
            start_line(step, draining, slots)
        }
        _ => None,
    }
}

fn start_line(step: &Step, draining: bool, slots: &mut usize) -> Option<String> {
    let name = &step.name;
    match step.kind {
        StepKind::Person => Some(format!("person {name}")),
        _ if draining => None,
        StepKind::Chore => Some(format!("chore {name}")),
        StepKind::Reformat => Some(format!("reformat {name}")),
        StepKind::Issue | StepKind::Skill => {
            if *slots == 0 {
                return None;
            }
            *slots -= 1;
            Some(if step.state == StepState::Review {
                format!("review {name}")
            } else {
                format!("start {name} {}", step.kind)
            })
        }
    }
}

/// One `waiting <kind> <ref> <holds> <since> <why>` line.
#[must_use]
pub fn waiting_line(row: &WaitingRow) -> String {
    let holds = if row.holds.is_empty() {
        "-".to_owned()
    } else {
        row.holds.join(",")
    };
    let why = if row.why.is_empty() { "-" } else { &row.why };
    format!(
        "waiting {} {} {holds} {} {why}",
        row.kind, row.reference, row.since
    )
}

fn verdict(inputs: Inputs<'_>, running: &BTreeSet<&str>, acted: bool) -> String {
    if inputs.draining {
        return format!("drain {}", running.len());
    }
    if inputs
        .table
        .steps
        .iter()
        .all(|step| step.state.is_finished())
    {
        return "done".to_owned();
    }
    if acted {
        "go".to_owned()
    } else if running.is_empty() {
        "blocked".to_owned()
    } else {
        "wait".to_owned()
    }
}

/// Protocol 2's verdict, in order: `done` or, with a row still open,
/// `blocked`, once every step is finished; then a run limit's `limit <n>`;
/// `drain <n>`; `go` after an act; `wait` while work is under way;
/// `blocked`.
///
/// `limited` is the limit's `n` when the pass found it reached: nothing left
/// of it, or a step held for want of room, every counted step `done`,
/// `dropped` or `merged`, no step held back only by a drain, and no step
/// `doing`, `review` or `agreed` but an uncounted one stranded by the limit.
/// `limit <n>` prints then when the pass did nothing and no agent is under
/// way.
fn verdict_v2(
    inputs: Inputs<'_>,
    running: &BTreeSet<&str>,
    held: &BTreeSet<&str>,
    acted: bool,
    limited: Option<usize>,
    recovering: usize,
) -> String {
    if inputs
        .table
        .steps
        .iter()
        .all(|step| step.state.is_finished())
    {
        return if inputs.waiting.is_empty() {
            "done"
        } else {
            "blocked"
        }
        .to_owned();
    }
    if let Some(n) = limited.filter(|_| !acted && running.is_empty()) {
        return format!("limit {n}");
    }
    let under_way = under_way(inputs, running, held);
    if inputs.draining {
        format!("drain {under_way}")
    } else if acted {
        "go".to_owned()
    } else if under_way + recovering > 0 {
        "wait".to_owned()
    } else {
        "blocked".to_owned()
    }
}

/// The steps whose work must still hand back before the session can end
/// (protocol 2): on the running list, held by no waiting row, and either an
/// issue or skill step `doing` or in `review` whose agent's hand-back is not
/// recorded yet, or a reformat whose script's holder is alive. A chore's
/// command runs inside the session agent's own call.
fn under_way(inputs: Inputs<'_>, running: &BTreeSet<&str>, held: &BTreeSet<&str>) -> usize {
    let listed = |list: &[String], name: &str| list.iter().any(|item| item == name);
    inputs
        .table
        .steps
        .iter()
        .filter(|step| {
            let name = step.name.as_str();
            if !running.contains(name) || held.contains(name) {
                return false;
            }
            match step.kind {
                StepKind::Issue | StepKind::Skill => {
                    matches!(step.state, StepState::Doing | StepState::Review)
                        && !listed(inputs.handed_back, name)
                }
                StepKind::Reformat => listed(inputs.scripted, name),
                StepKind::Chore | StepKind::Person => false,
            }
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::list;

    fn step(name: &str, kind: StepKind, state: StepState, blockers: &str) -> Step {
        let mut step = Step::new(name, kind, Some("o/r#1"));
        step.state = state;
        step.blocked_by = list(blockers);
        step
    }

    fn run(
        table: &StateTable,
        waiting: &[WaitingRow],
        running: &[&str],
        agents: usize,
    ) -> Vec<String> {
        let running: Vec<String> = running.iter().map(|s| (*s).to_owned()).collect();
        next(Inputs {
            recovering: &[],
            unfinished: &[],
            table,
            waiting,
            running: &running,
            agents,
            draining: false,
            no_skill_steps: false,
            handed_back: &[],
            scripted: &[],
            caps: &BTreeMap::new(),
            limit: None,
        })
        .expect("next")
    }

    fn diamond() -> StateTable {
        StateTable::new(vec![
            step("1", StepKind::Issue, StepState::Todo, "-"),
            step("2", StepKind::Issue, StepState::Todo, "1"),
            step("3", StepKind::Issue, StepState::Todo, "1"),
            step("4", StepKind::Issue, StepState::Todo, "2,3"),
        ])
    }

    #[test]
    fn a_diamond_runs_in_dependency_order() {
        let mut table = diamond();
        assert_eq!(run(&table, &[], &[], 12), ["start 1 issue", "go"]);
        assert_eq!(run(&table, &[], &["1"], 12), ["wait"]);
        table.steps[0].state = StepState::Merged;
        assert_eq!(
            run(&table, &[], &[], 12),
            ["close 1", "start 2 issue", "start 3 issue", "go"]
        );
        table.steps[0].state = StepState::Done;
        table.steps[1].state = StepState::Done;
        assert_eq!(run(&table, &[], &["3"], 12), ["wait"]);
        table.steps[2].state = StepState::Done;
        assert_eq!(run(&table, &[], &[], 12), ["start 4 issue", "go"]);
        table.steps[3].state = StepState::Dropped;
        assert_eq!(run(&table, &[], &[], 12), ["done"]);
    }

    #[test]
    fn the_slot_limit_counts_running_agents() {
        let table = StateTable::new(vec![
            step("a", StepKind::Issue, StepState::Doing, "-"),
            step("b", StepKind::Issue, StepState::Todo, "-"),
            step("c", StepKind::Issue, StepState::Review, "-"),
            step("d", StepKind::Chore, StepState::Todo, "-"),
            step("e", StepKind::Reformat, StepState::Todo, "-"),
        ]);
        assert_eq!(
            run(&table, &[], &["a"], 2),
            ["start b issue", "chore d", "reformat e", "go"]
        );
        assert_eq!(
            run(&table, &[], &[], 12),
            [
                "start a issue",
                "start b issue",
                "review c",
                "chore d",
                "reformat e",
                "go"
            ]
        );
        assert_eq!(run(&table, &[], &["d", "e"], 1), ["start a issue", "go"]);
    }

    #[test]
    fn landing_waits_on_merge_after_and_the_waiting_list() {
        let mut table = diamond();
        table.steps[1].state = StepState::Agreed;
        table.steps[1].merge_after = vec!["3".to_owned()];
        table.steps[0].state = StepState::Done;
        let lines = run(&table, &[], &["3"], 12);
        assert_eq!(lines, ["wait"]);
        table.steps[2].state = StepState::Merged;
        assert_eq!(run(&table, &[], &[], 12), ["land 2", "close 3", "go"]);
        let approval = WaitingRow {
            kind: WaitingKind::Approval,
            reference: "o/r#5".to_owned(),
            holds: vec!["2".to_owned(), "3".to_owned()],
            since: "t".to_owned(),
            why: String::new(),
        };
        assert_eq!(
            run(&table, &[approval], &[], 12),
            ["waiting approval o/r#5 2,3 t -", "blocked"]
        );
    }

    #[test]
    fn person_steps_and_drain() {
        let table = StateTable::new(vec![
            step("p1", StepKind::Person, StepState::Todo, "-"),
            step("x", StepKind::Issue, StepState::Todo, "-"),
            step("y", StepKind::Issue, StepState::Agreed, "-"),
        ]);
        let person = WaitingRow {
            kind: WaitingKind::Person,
            reference: "p1".to_owned(),
            holds: Vec::new(),
            since: "t".to_owned(),
            why: "sign".to_owned(),
        };
        assert_eq!(
            run(&table, std::slice::from_ref(&person), &[], 12),
            [
                "start x issue",
                "land y",
                "waiting person p1 - t sign",
                "go"
            ]
        );
        let running = vec!["x".to_owned()];
        let drained = next(Inputs {
            recovering: &[],
            unfinished: &[],
            table: &table,
            waiting: &[],
            running: &running,
            agents: 12,
            draining: true,
            no_skill_steps: false,
            handed_back: &[],
            scripted: &[],
            caps: &BTreeMap::new(),
            limit: None,
        })
        .expect("drain");
        assert_eq!(drained, ["person p1", "land y", "drain 1"]);
    }

    #[test]
    fn a_run_without_skill_steps_fails_on_one() {
        let table = StateTable::new(vec![step("s", StepKind::Skill, StepState::Todo, "-")]);
        let result = next(Inputs {
            recovering: &[],
            unfinished: &[],
            table: &table,
            waiting: &[],
            running: &[],
            agents: 12,
            draining: false,
            no_skill_steps: true,
            handed_back: &[],
            scripted: &[],
            caps: &BTreeMap::new(),
            limit: None,
        });
        assert!(result.is_err());
        assert_eq!(run(&table, &[], &[], 12), ["start s skill", "go"]);

        // Under protocol 2 the refusal still names the first skill step in
        // table order, though a `doing` step comes first in the slot pass.
        let mut table = StateTable::new(vec![
            step("s1", StepKind::Skill, StepState::Todo, "-"),
            step("s2", StepKind::Skill, StepState::Doing, "-"),
        ]);
        table.protocol = 2;
        let result = next(Inputs {
            recovering: &[],
            unfinished: &[],
            table: &table,
            waiting: &[],
            running: &[],
            agents: 12,
            draining: false,
            no_skill_steps: true,
            handed_back: &[],
            scripted: &[],
            caps: &BTreeMap::new(),
            limit: None,
        });
        assert_eq!(
            result,
            Err("step `s1` is a skill step in a run with none".to_owned())
        );
    }

    #[test]
    fn agreed_items_free_on_agreement_and_plain_ones_on_merge() {
        let mut table = StateTable::new(vec![
            step("A", StepKind::Issue, StepState::Review, "-"),
            step("C", StepKind::Issue, StepState::Todo, "A:agreed"),
        ]);
        table.protocol = 2;
        table.validate().expect("valid");
        assert_eq!(run(&table, &[], &["A"], 12), ["wait"]);
        table.steps[0].state = StepState::Agreed;
        assert_eq!(
            run(&table, &[], &["A"], 12),
            ["start C issue", "go"],
            "C starts once A is agreed"
        );

        // C's landing waits for A's agreement, or for A's merge.
        table.steps[1].state = StepState::Agreed;
        table.steps[1].merge_after = vec!["A:agreed".to_owned()];
        assert_eq!(run(&table, &[], &[], 12), ["land A", "land C", "go"]);
        table.steps[1].merge_after = vec!["A".to_owned()];
        assert_eq!(run(&table, &[], &[], 12), ["land A", "go"]);
        table.steps[0].state = StepState::Merged;
        assert_eq!(run(&table, &[], &[], 12), ["close A", "land C", "go"]);

        // A dropped blocker frees nothing.
        table.steps[0].state = StepState::Dropped;
        table.steps[1].state = StepState::Todo;
        table.steps[1].merge_after.clear();
        assert_eq!(run(&table, &[], &[], 12), ["blocked"]);
        table.steps[1].blocked_by = vec!["A".to_owned()];
        assert_eq!(run(&table, &[], &[], 12), ["blocked"]);
    }

    #[test]
    fn an_author_row_keeps_its_step_from_landing() {
        let mut table = StateTable::new(vec![step("s4", StepKind::Issue, StepState::Agreed, "-")]);
        table.protocol = 2;
        let author = WaitingRow {
            kind: WaitingKind::Author,
            reference: "o/r#12".to_owned(),
            holds: vec!["s4".to_owned()],
            since: "t".to_owned(),
            why: String::new(),
        };
        assert_eq!(
            run(&table, &[author], &[], 12),
            ["waiting author o/r#12 s4 t -", "blocked"]
        );
    }

    // ---- Protocol 2 (#9162) ------------------------------------------------

    fn v2(steps: Vec<Step>) -> StateTable {
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        table.validate().expect("valid");
        table
    }

    fn on(mut step: Step, issue: Option<&str>) -> Step {
        step.issue = issue.map(str::to_owned);
        step
    }

    fn row(kind: WaitingKind, reference: &str, holds: &[&str]) -> WaitingRow {
        WaitingRow {
            kind,
            reference: reference.to_owned(),
            holds: holds.iter().map(|s| (*s).to_owned()).collect(),
            since: "t".to_owned(),
            why: "why".to_owned(),
        }
    }

    /// A draining pass with the hand-backs recorded and the live scripts.
    fn drain(
        table: &StateTable,
        waiting: &[WaitingRow],
        running: &[&str],
        handed_back: &[&str],
        scripted: &[&str],
    ) -> Vec<String> {
        let owned =
            |items: &[&str]| -> Vec<String> { items.iter().map(|s| (*s).to_owned()).collect() };
        next(Inputs {
            recovering: &[],
            unfinished: &[],
            table,
            waiting,
            running: &owned(running),
            agents: 12,
            draining: true,
            no_skill_steps: false,
            handed_back: &owned(handed_back),
            scripted: &owned(scripted),
            caps: &BTreeMap::new(),
            limit: None,
        })
        .expect("drain")
    }

    #[test]
    fn steps_under_way_take_short_slots_first() {
        // Item 1: one slot, a `todo` step at row 1 and a ready `review` step
        // at row 3.
        let mut table = v2(vec![
            step("t", StepKind::Issue, StepState::Todo, "-"),
            step("d", StepKind::Chore, StepState::Todo, "-"),
            step("r", StepKind::Issue, StepState::Review, "-"),
        ]);
        assert_eq!(run(&table, &[], &[], 1), ["chore d", "review r", "go"]);
        // Item 3: with enough slots every line prints in table order.
        let all = ["start t issue", "chore d", "review r", "go"];
        assert_eq!(run(&table, &[], &[], 12), all);
        // Item 4: protocol 1 gives the slot in table order, as version 58.
        table.protocol = 1;
        assert_eq!(run(&table, &[], &[], 1), ["start t issue", "chore d", "go"]);
        assert_eq!(run(&table, &[], &[], 12), all);

        // Item 2: two slots, with a `todo`, a `doing` and a `review` step.
        let mut table = v2(vec![
            step("t", StepKind::Issue, StepState::Todo, "-"),
            step("g", StepKind::Issue, StepState::Doing, "-"),
            step("r", StepKind::Issue, StepState::Review, "-"),
        ]);
        assert_eq!(
            run(&table, &[], &[], 2),
            ["start g issue", "review r", "go"]
        );
        assert_eq!(run(&table, &[], &[], 1), ["review r", "go"]);
        let all = ["start t issue", "start g issue", "review r", "go"];
        assert_eq!(run(&table, &[], &[], 12), all);
        table.protocol = 1;
        assert_eq!(
            run(&table, &[], &[], 2),
            ["start t issue", "start g issue", "go"]
        );
        assert_eq!(run(&table, &[], &[], 12), all);

        // A step that is not ready takes no slot, and `todo` steps keep table
        // order among themselves.
        let table = v2(vec![
            step("t1", StepKind::Issue, StepState::Todo, "-"),
            step("x", StepKind::Issue, StepState::Todo, "-"),
            step("r", StepKind::Issue, StepState::Review, "x"),
            step("t2", StepKind::Issue, StepState::Todo, "-"),
        ]);
        assert_eq!(
            run(&table, &[], &[], 2),
            ["start t1 issue", "start x issue", "go"]
        );

        // Within the `review` group and the `doing` group the table's earlier
        // row takes the slot.
        let table = v2(vec![
            step("t", StepKind::Issue, StepState::Todo, "-"),
            step("r1", StepKind::Issue, StepState::Review, "-"),
            step("r2", StepKind::Issue, StepState::Review, "-"),
        ]);
        assert_eq!(run(&table, &[], &[], 1), ["review r1", "go"]);
        let table = v2(vec![
            step("t", StepKind::Issue, StepState::Todo, "-"),
            step("g1", StepKind::Issue, StepState::Doing, "-"),
            step("r", StepKind::Issue, StepState::Review, "-"),
            step("g2", StepKind::Issue, StepState::Doing, "-"),
        ]);
        assert_eq!(
            run(&table, &[], &[], 2),
            ["start g1 issue", "review r", "go"]
        );

        // The table version 58 pins: under protocol 2 `review c` and the
        // `doing` step `a` take the two slots ahead of the `todo` step `b`.
        let mut table = StateTable::new(vec![
            step("a", StepKind::Issue, StepState::Doing, "-"),
            step("b", StepKind::Issue, StepState::Todo, "-"),
            step("c", StepKind::Issue, StepState::Review, "-"),
            step("d", StepKind::Chore, StepState::Todo, "-"),
            step("e", StepKind::Reformat, StepState::Todo, "-"),
        ]);
        table.protocol = 2;
        assert_eq!(
            run(&table, &[], &["a"], 2),
            ["review c", "chore d", "reformat e", "go"]
        );
        assert_eq!(
            run(&table, &[], &["d", "e"], 2),
            ["start a issue", "review c", "go"]
        );
    }

    #[test]
    fn agreed_blockers_start_and_land_once_their_step_is_agreed() {
        let mut s3 = step("s3", StepKind::Issue, StepState::Agreed, "-");
        s3.merge_after = list("s1:agreed");
        let mut table = v2(vec![
            step("s1", StepKind::Issue, StepState::Review, "-"),
            step("s2", StepKind::Issue, StepState::Todo, "s1:agreed"),
            s3,
        ]);
        assert_eq!(run(&table, &[], &["s1"], 12), ["wait"]);
        table.steps[0].state = StepState::Agreed;
        assert_eq!(
            run(&table, &[], &[], 12),
            ["land s1", "start s2 issue", "land s3", "go"]
        );
    }

    #[test]
    fn land_waits_for_blocked_by_as_well_as_merge_after() {
        let mut table = v2(vec![
            step("s4", StepKind::Issue, StepState::Merged, "-"),
            step("s5", StepKind::Issue, StepState::Agreed, "s4"),
        ]);
        assert_eq!(run(&table, &[], &[], 12), ["close s4", "land s5", "go"]);
        table.steps[0].state = StepState::Review;
        assert_eq!(run(&table, &[], &[], 12), ["review s4", "go"]);
        assert_eq!(unfreed_blockers(&table, &table.steps[1]), ["s4"]);
        table.protocol = 1;
        assert_eq!(
            run(&table, &[], &[], 12),
            ["review s4", "land s5", "go"],
            "protocol 1 checks only merge_after"
        );
    }

    #[test]
    fn a_close_waiting_on_its_note_is_no_act() {
        let mut table = v2(vec![
            step("s0", StepKind::Issue, StepState::Done, "-"),
            step("s6", StepKind::Issue, StepState::Merged, "-"),
        ]);
        for (note, verdict) in [
            ("", "go"),
            ("left: the release notes", "blocked"),
            ("fixed x; left: the docs", "blocked"),
            ("left-overs", "go"),
            ("see left: later", "go"),
        ] {
            table.steps[1].note = note.to_owned();
            assert_eq!(run(&table, &[], &[], 12), ["close s6", verdict], "{note}");
        }
        table.steps[1].kind = StepKind::Skill;
        table.steps[1].note = "left: the docs".to_owned();
        assert_eq!(
            run(&table, &[], &[], 12),
            ["close s6", "go"],
            "a skill step's close always counts"
        );
        table.protocol = 1;
        table.steps[1].kind = StepKind::Issue;
        table.steps[1].note.clear();
        assert_eq!(run(&table, &[], &[], 12), ["close s6", "blocked"]);
    }

    #[test]
    fn a_person_line_is_an_act() {
        let table = v2(vec![step("p", StepKind::Person, StepState::Todo, "-")]);
        assert_eq!(run(&table, &[], &[], 12), ["person p", "go"]);
    }

    #[test]
    fn a_skill_step_left_doing_is_closed_not_started_again() {
        let mut table = v2(vec![step("k1", StepKind::Skill, StepState::Doing, "-")]);
        assert_eq!(run(&table, &[], &[], 12), ["close k1", "go"]);
        assert_eq!(run(&table, &[], &["k1"], 12), ["wait"]);
        let question = row(WaitingKind::Question, "q1", &["k1"]);
        assert_eq!(
            run(&table, std::slice::from_ref(&question), &[], 12),
            ["waiting question q1 k1 t why", "blocked"]
        );
        table.protocol = 1;
        assert_eq!(run(&table, &[], &[], 12), ["start k1 skill", "go"]);
    }

    #[test]
    fn done_needs_an_empty_waiting_list() {
        let mut table = v2(vec![
            step("a", StepKind::Issue, StepState::Done, "-"),
            step("b", StepKind::Issue, StepState::Dropped, "-"),
        ]);
        let question = row(WaitingKind::Question, "q1", &[]);
        let open = std::slice::from_ref(&question);
        assert_eq!(
            run(&table, open, &[], 12),
            ["waiting question q1 - t why", "blocked"]
        );
        assert_eq!(run(&table, &[], &[], 12), ["done"]);
        assert_eq!(drain(&table, &[], &[], &[], &[]), ["done"]);
        table.protocol = 1;
        assert_eq!(
            run(&table, open, &[], 12),
            ["waiting question q1 - t why", "done"]
        );
    }

    #[test]
    fn a_drain_counts_only_work_that_must_hand_back() {
        let mut table = v2(vec![
            step("a", StepKind::Issue, StepState::Doing, "-"),
            step("b", StepKind::Issue, StepState::Doing, "-"),
            step("c", StepKind::Reformat, StepState::Doing, "-"),
            step("d", StepKind::Issue, StepState::Review, "-"),
            step("e", StepKind::Chore, StepState::Doing, "-"),
        ]);
        let approval = row(WaitingKind::Approval, "o/r#5", &["b"]);
        let rows = std::slice::from_ref(&approval);
        let held_line = "waiting approval o/r#5 b t why";
        assert_eq!(
            drain(&table, rows, &["a", "b", "c"], &[], &[]),
            [held_line, "drain 1"]
        );
        assert_eq!(
            drain(&table, rows, &["a", "b", "c"], &[], &["c"]),
            [held_line, "drain 2"]
        );
        // A recorded hand-back with no successor, a step taken back into
        // review with no owner on it, and a chore count for nothing.
        assert_eq!(
            drain(&table, rows, &["a", "b", "d", "e"], &["a", "d"], &[]),
            [held_line, "drain 0"]
        );
        assert_eq!(
            run(&table, rows, &["a", "b", "c", "d", "e"], 12),
            [held_line, "wait"]
        );
        table.protocol = 1;
        assert_eq!(
            drain(&table, rows, &["a", "b", "c"], &[], &[]),
            [held_line, "drain 3"],
            "protocol 1 counts the running list"
        );
    }

    /// A skill step `k` under way in two projects, and its dependents.
    fn two_projects(change: char, head: &str) -> StateTable {
        let mut skill = step("k", StepKind::Skill, StepState::Doing, "-");
        skill.mr = list(&format!("acme/widgets{change}40,acme/gadgets{change}41"));
        skill.head = list(head);
        let mut later = on(
            step("m", StepKind::Issue, StepState::Agreed, "-"),
            Some("acme/widgets#9"),
        );
        later.merge_after = list("k");
        v2(vec![
            skill,
            on(
                step("w", StepKind::Issue, StepState::Todo, "k"),
                Some("acme/widgets#7"),
            ),
            on(
                step("g", StepKind::Issue, StepState::Todo, "k"),
                Some("acme/gadgets#8"),
            ),
            on(step("n", StepKind::Issue, StepState::Todo, "k"), None),
            later,
            on(
                step("l", StepKind::Issue, StepState::Agreed, "k"),
                Some("acme/widgets#10"),
            ),
        ])
    }

    #[test]
    fn a_skill_step_under_way_frees_each_project_on_its_own() {
        for change in ['#', '!'] {
            let table = two_projects(change, "merged,open");
            assert_eq!(
                run(&table, &[], &["k"], 12),
                ["start w issue", "land l", "go"],
                "{change}"
            );
            assert_eq!(unfreed_blockers(&table, &table.steps[2]), ["k"]);
            assert_eq!(
                run(&two_projects(change, "merged,-"), &[], &["k"], 12),
                ["start w issue", "land l", "go"]
            );
            assert_eq!(
                run(&two_projects(change, "-"), &[], &["k"], 12),
                ["wait"],
                "nothing read yet"
            );
            assert_eq!(
                run(&two_projects(change, "merged,merged"), &[], &["k"], 12),
                ["start w issue", "start g issue", "land l", "go"]
            );
        }

        // Two PRs in one project, one open: its steps wait.
        let mut table = two_projects('#', "merged,merged");
        table.steps[0].mr = list("acme/widgets#40,acme/widgets#42,acme/gadgets#41");
        table.steps[0].head = list("merged,open,merged");
        table.validate().expect("valid");
        assert_eq!(run(&table, &[], &["k"], 12), ["start g issue", "go"]);

        // An `:agreed` item and a finished skill step free as before.
        table.steps[1].blocked_by = list("k:agreed");
        assert_eq!(run(&table, &[], &["k"], 12), ["start g issue", "go"]);
        table.steps[0].state = StepState::Merged;
        table.steps[0].head.clear();
        assert_eq!(
            run(&table, &[], &["k"], 12),
            [
                "start w issue",
                "start g issue",
                "start n issue",
                "land m",
                "land l",
                "go"
            ]
        );

        // Protocol 1 starts nothing until the whole skill step merged, and
        // lands on `merge_after` alone.
        let mut table = two_projects('#', "-");
        table.protocol = 1;
        table.steps[0].head = list("merged,merged");
        assert_eq!(run(&table, &[], &["k"], 12), ["land l", "go"]);
    }

    // ---- Pacing (#9163) -----------------------------------------------------

    const WIDGETS_1: &[(&str, usize)] = &[("acme/widgets", 1)];

    fn widget(name: &str, number: u32, state: StepState, blockers: &str) -> Step {
        let issue = format!("acme/widgets#{number}");
        on(step(name, StepKind::Issue, state, blockers), Some(&issue))
    }

    fn gadget(name: &str, number: u32, state: StepState, blockers: &str) -> Step {
        let issue = format!("acme/gadgets#{number}");
        on(step(name, StepKind::Issue, state, blockers), Some(&issue))
    }

    fn after(mut step: Step, items: &str) -> Step {
        step.merge_after = list(items);
        step
    }

    /// A pass with the given `Parallel:` caps.
    fn paced(table: &StateTable, running: &[&str], caps: &[(&str, usize)]) -> Vec<String> {
        let running: Vec<String> = running.iter().map(|s| (*s).to_owned()).collect();
        let caps: BTreeMap<String, usize> = caps
            .iter()
            .map(|(project, n)| ((*project).to_owned(), *n))
            .collect();
        next(Inputs {
            recovering: &[],
            unfinished: &[],
            table,
            waiting: &[],
            running: &running,
            agents: 12,
            draining: false,
            no_skill_steps: false,
            handed_back: &[],
            scripted: &[],
            caps: &caps,
            limit: None,
        })
        .expect("next")
    }

    fn walked(table: &StateTable, lender: &str) -> Vec<String> {
        walk(table, table.get(lender).expect("lender"))
            .iter()
            .map(|step| step.name.clone())
            .collect()
    }

    #[test]
    fn a_cap_holds_a_projects_steps_in_table_order() {
        let mut table = v2(vec![
            widget("w1", 1, StepState::Todo, "-"),
            widget("w2", 2, StepState::Todo, "-"),
            on(
                step("w3", StepKind::Reformat, StepState::Todo, "-"),
                Some("acme/widgets#3"),
            ),
            gadget("g1", 4, StepState::Todo, "-"),
            on(step("k", StepKind::Skill, StepState::Todo, "-"), None),
        ]);
        let all = [
            "start w1 issue",
            "start w2 issue",
            "reformat w3",
            "start g1 issue",
            "start k skill",
            "go",
        ];
        assert_eq!(paced(&table, &[], &[]), all, "no line, no change");
        assert_eq!(
            paced(&table, &[], &[("acme/widgets", 2)]),
            [
                "start w1 issue",
                "start w2 issue",
                "start g1 issue",
                "start k skill",
                "go"
            ]
        );
        assert_eq!(
            paced(&table, &[], &[("acme/widgets", 1), ("acme/gadgets", 1)]),
            ["start w1 issue", "start g1 issue", "start k skill", "go"]
        );
        table.steps[0].state = StepState::Doing;
        assert_eq!(
            paced(&table, &["w1"], WIDGETS_1),
            ["start g1 issue", "start k skill", "go"]
        );
        // The slot limit still applies on top of the cap.
        let one_slot = next(Inputs {
            recovering: &[],
            unfinished: &[],
            table: &table,
            waiting: &[],
            running: &[],
            agents: 1,
            draining: false,
            no_skill_steps: false,
            handed_back: &[],
            scripted: &[],
            caps: &BTreeMap::from([("acme/widgets".to_owned(), 1)]),
            limit: None,
        })
        .expect("next");
        assert_eq!(one_slot, ["start w1 issue", "go"]);

        table.protocol = 1;
        assert_eq!(
            paced(&table, &["w1"], WIDGETS_1),
            [
                "start w2 issue",
                "reformat w3",
                "start g1 issue",
                "start k skill",
                "go"
            ],
            "protocol 1 ignores the line"
        );
    }

    #[test]
    fn a_step_under_way_keeps_its_place_until_it_merged() {
        let mut table = v2(vec![
            widget("a", 1, StepState::Doing, "-"),
            widget("b", 2, StepState::Todo, "-"),
        ]);
        assert_eq!(paced(&table, &[], WIDGETS_1), ["start a issue", "go"]);
        assert_eq!(paced(&table, &["a"], WIDGETS_1), ["wait"]);
        table.steps[0].state = StepState::Review;
        assert_eq!(paced(&table, &[], WIDGETS_1), ["review a", "go"]);
        table.steps[0].state = StepState::Agreed;
        assert_eq!(paced(&table, &[], WIDGETS_1), ["land a", "go"]);
        table.steps[0].state = StepState::Merged;
        assert_eq!(
            paced(&table, &[], WIDGETS_1),
            ["close a", "start b issue", "go"]
        );
    }

    #[test]
    fn a_waiting_step_lends_its_place_to_what_it_waits_for() {
        let table = v2(vec![
            after(widget("a", 1, StepState::Agreed, "-"), "b"),
            widget("b", 2, StepState::Todo, "-"),
            widget("u", 3, StepState::Todo, "-"),
        ]);
        assert_eq!(paced(&table, &[], WIDGETS_1), ["start b issue", "go"]);

        let mut table = v2(vec![
            after(widget("a", 1, StepState::Agreed, "-"), "b"),
            widget("b", 2, StepState::Todo, "c"),
            widget("c", 3, StepState::Todo, "-"),
            widget("u", 4, StepState::Todo, "-"),
        ]);
        assert_eq!(paced(&table, &[], WIDGETS_1), ["start c issue", "go"]);
        table.steps[2].state = StepState::Doing;
        assert_eq!(paced(&table, &["c"], WIDGETS_1), ["wait"]);
        table.steps[2].state = StepState::Merged;
        assert_eq!(
            paced(&table, &[], WIDGETS_1),
            ["start b issue", "close c", "go"]
        );
    }

    #[test]
    fn a_lender_lends_one_step_at_a_time() {
        let mut table = v2(vec![
            after(widget("a", 1, StepState::Agreed, "-"), "b1,b2"),
            widget("b1", 2, StepState::Todo, "-"),
            widget("b2", 3, StepState::Todo, "-"),
        ]);
        assert_eq!(paced(&table, &[], WIDGETS_1), ["start b1 issue", "go"]);
        table.steps[1].state = StepState::Doing;
        assert_eq!(paced(&table, &["b1"], WIDGETS_1), ["wait"]);
        table.steps[1].state = StepState::Agreed;
        assert_eq!(paced(&table, &[], WIDGETS_1), ["land b1", "go"]);
        table.steps[1].state = StepState::Merged;
        assert_eq!(
            paced(&table, &[], WIDGETS_1),
            ["close b1", "start b2 issue", "go"]
        );
    }

    #[test]
    fn a_shared_prerequisite_in_another_project_keeps_the_lenders_place() {
        let caps = &[("acme/widgets", 1), ("acme/gadgets", 1)];
        let mut table = v2(vec![
            after(widget("a", 1, StepState::Agreed, "-"), "p"),
            widget("b", 2, StepState::Todo, "p"),
            gadget("p", 3, StepState::Todo, "-"),
            gadget("g", 4, StepState::Doing, "-"),
        ]);
        assert_eq!(
            paced(&table, &["g"], caps),
            ["start p issue", "go"],
            "p starts on a's place in acme/gadgets"
        );
        table.steps[2].state = StepState::Doing;
        assert_eq!(paced(&table, &["g", "p"], caps), ["wait"]);
        table.steps[2].state = StepState::Merged;
        assert_eq!(
            paced(&table, &["g"], caps),
            ["land a", "close p", "go"],
            "one step lands; b waits for it"
        );
        table.steps[0].state = StepState::Merged;
        table.steps[2].state = StepState::Done;
        assert_eq!(
            paced(&table, &["g"], caps),
            ["close a", "start b issue", "go"]
        );
    }

    #[test]
    fn an_agreed_item_stops_the_walk() {
        let mut table = v2(vec![
            after(widget("a", 1, StepState::Agreed, "-"), "y"),
            after(widget("y", 2, StepState::Todo, "-"), "x:agreed"),
            widget("x", 3, StepState::Agreed, "-"),
        ]);
        assert_eq!(walked(&table, "a"), ["y", "x"]);
        assert_eq!(
            paced(&table, &[], WIDGETS_1),
            ["land x", "go"],
            "x uses a's place"
        );
        table.steps[2].state = StepState::Merged;
        assert_eq!(
            paced(&table, &[], WIDGETS_1),
            ["start y issue", "close x", "go"]
        );

        let mut table = v2(vec![
            after(widget("a", 1, StepState::Agreed, "-"), "x:agreed"),
            after(widget("x", 2, StepState::Doing, "-"), "z"),
            widget("z", 3, StepState::Todo, "-"),
        ]);
        assert_eq!(walked(&table, "a"), ["x"], "z is not reached");
        assert_eq!(paced(&table, &["x"], WIDGETS_1), ["wait"]);
        table.steps[1].merge_after.clear();
        table.steps[1].blocked_by = list("z");
        assert_eq!(walked(&table, "a"), ["x", "z"]);
    }

    /// #9773: a person step holds another whatever the table's order, and
    /// never itself.
    #[test]
    fn a_person_step_holds_another_in_either_order() {
        let person = |name: &str, note: &str| {
            let mut step = step(name, StepKind::Person, StepState::Todo, "-");
            note.clone_into(&mut step.note);
            step
        };
        let (a, b) = (person("a", "holds: a,b"), person("b", "holds: x"));
        let x = widget("x", 1, StepState::Todo, "-");
        for steps in [vec![a.clone(), b.clone(), x.clone()], vec![b, a, x]] {
            let table = v2(steps);
            assert_eq!(held(&table, &[]), BTreeSet::from(["b", "x"]));
        }
    }
}
