//! The scheduler (section 7): a pure function of the run's state. It calls no
//! API and prints action lines in table order, one `waiting` line per waiting
//! row, then a verdict.

use super::table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow};
use std::collections::BTreeSet;

/// Everything the scheduler reads.
#[derive(Clone, Copy, Debug)]
pub struct Inputs<'a> {
    pub table: &'a StateTable,
    pub waiting: &'a [WaitingRow],
    /// Steps with an agent or a scripted command under way.
    pub running: &'a [String],
    /// The `AGENTS` limit.
    pub agents: usize,
    pub draining: bool,
    /// The run was marked as having no skill steps.
    pub no_skill_steps: bool,
}

/// The steps the waiting list holds: each row's `holds`, plus a person row's
/// own step.
#[must_use]
pub fn held(waiting: &[WaitingRow]) -> BTreeSet<&str> {
    let mut held = BTreeSet::new();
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

/// Run the scheduler.
///
/// # Errors
/// Refuses a skill step in a run marked as having none.
pub fn next(inputs: Inputs<'_>) -> Result<Vec<String>, String> {
    let table = inputs.table;
    let held = held(inputs.waiting);
    let running: BTreeSet<&str> = inputs.running.iter().map(String::as_str).collect();
    let with_agent = table
        .steps
        .iter()
        .filter(|step| running.contains(step.name.as_str()) && holds_agent(step.kind))
        .count();
    let mut slots = inputs.agents.saturating_sub(with_agent);
    let mut lines = Vec::new();
    let mut acted = false;
    for step in &table.steps {
        if inputs.no_skill_steps && step.kind == StepKind::Skill {
            return Err(format!(
                "step `{}` is a skill step in a run with none",
                step.name
            ));
        }
        let name = step.name.as_str();
        if running.contains(name) {
            continue;
        }
        let context = StepContext {
            ready: freed(table, &step.blocked_by) && !held.contains(name),
            held: held.contains(name),
            landable: freed(table, &step.merge_after),
        };
        if let Some(line) = action(step, context, inputs.draining, &mut slots) {
            acted |= !line.starts_with("close ");
            lines.push(line);
        }
    }
    for row in inputs.waiting {
        lines.push(waiting_line(row));
    }
    lines.push(verdict(inputs, &running, acted));
    Ok(lines)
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
}

fn action(step: &Step, context: StepContext, draining: bool, slots: &mut usize) -> Option<String> {
    let name = &step.name;
    match step.state {
        StepState::Agreed if context.landable && !context.held => Some(format!("land {name}")),
        StepState::Merged if !context.held => Some(format!("close {name}")),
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
            table,
            waiting,
            running: &running,
            agents,
            draining: false,
            no_skill_steps: false,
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
            table: &table,
            waiting: &[],
            running: &running,
            agents: 12,
            draining: true,
            no_skill_steps: false,
        })
        .expect("drain");
        assert_eq!(drained, ["person p1", "land y", "drain 1"]);
    }

    #[test]
    fn a_run_without_skill_steps_fails_on_one() {
        let table = StateTable::new(vec![step("s", StepKind::Skill, StepState::Todo, "-")]);
        let result = next(Inputs {
            table: &table,
            waiting: &[],
            running: &[],
            agents: 12,
            draining: false,
            no_skill_steps: true,
        });
        assert!(result.is_err());
        assert_eq!(run(&table, &[], &[], 12), ["start s skill", "go"]);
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
}
