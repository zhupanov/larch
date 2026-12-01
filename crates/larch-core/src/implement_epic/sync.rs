//! Child issue sync (section 18): the pure plan of what to repair, adopt,
//! and report. The CLI carries it out through the forge.

use super::ops::{ChildStatus, shared_status};
use super::table::{FoundRow, MovedRow, StateTable, StepState};
use std::collections::BTreeSet;

/// A child as the forge reports it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Child {
    pub issue: String,
    pub open: bool,
    /// The child's status: To do, In progress, or closed; `None` is any other
    /// open status (such as an open `[DONE]` title).
    pub status: Option<ChildStatus>,
}

/// What the sync should do and report.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    /// `(step, issue, wanted)` for open children whose status differs.
    pub repairs: Vec<(String, String, ChildStatus)>,
    /// `(step, issue, state)` for closed children whose step is not finished.
    pub closed_early: Vec<(String, String, StepState)>,
    /// Plan and found issues that are no child yet.
    pub adopt: Vec<String>,
    /// Open children no step works, with their status word.
    pub nostep: Vec<(String, String)>,
    pub children: Counts,
}

/// The `children` line's counts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub count: usize,
    pub done: usize,
    pub in_progress: usize,
    pub to_do: usize,
    pub other: usize,
    pub no_step: usize,
}

impl Counts {
    #[must_use]
    pub fn line(self) -> String {
        format!(
            "children {} {} {} {} {} {}",
            self.count, self.done, self.in_progress, self.to_do, self.other, self.no_step
        )
    }
}

const fn word(status: Option<ChildStatus>, open: bool) -> &'static str {
    match (open, status) {
        (false, _) => "closed",
        (true, Some(status)) => status.as_str(),
        (true, None) => "other",
    }
}

/// Plan the sync.
#[must_use]
pub fn plan(
    table: &StateTable,
    children: &[Child],
    found: &[FoundRow],
    moved: &[MovedRow],
) -> Plan {
    let mut plan = Plan::default();
    let moved: BTreeSet<&str> = moved.iter().map(|row| row.issue.as_str()).collect();
    for child in children {
        let steps = table.sharing(&child.issue);
        tally(&mut plan.children, child, steps.is_empty());
        let Some(first) = steps.first() else {
            if child.open && !moved.contains(child.issue.as_str()) {
                plan.nostep.push((
                    child.issue.clone(),
                    word(child.status, child.open).to_owned(),
                ));
            }
            continue;
        };
        let wanted = shared_status(table, &child.issue);
        if !child.open {
            if let Some(step) = steps.iter().find(|step| !step.state.is_finished()) {
                plan.closed_early
                    .push((step.name.clone(), child.issue.clone(), step.state));
            }
        } else if child.status != Some(wanted) {
            plan.repairs
                .push((first.name.clone(), child.issue.clone(), wanted));
        }
    }
    let known: BTreeSet<&str> = children.iter().map(|child| child.issue.as_str()).collect();
    let mut wanted: Vec<&str> = table
        .steps
        .iter()
        .filter_map(|step| step.issue.as_deref())
        .collect();
    wanted.extend(found.iter().map(|row| row.issue.as_str()));
    for issue in wanted {
        if !known.contains(issue)
            && !moved.contains(issue)
            && !plan.adopt.iter().any(|item| item == issue)
        {
            plan.adopt.push(issue.to_owned());
        }
    }
    plan
}

const fn tally(counts: &mut Counts, child: &Child, no_step: bool) {
    counts.count += 1;
    match (child.open, child.status) {
        (false, _) => counts.done += 1,
        (true, Some(ChildStatus::InProgress)) => counts.in_progress += 1,
        (true, Some(ChildStatus::ToDo)) => counts.to_do += 1,
        (true, _) => counts.other += 1,
    }
    if child.open && no_step {
        counts.no_step += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::{Step, StepKind};

    fn child(issue: &str, open: bool, status: Option<ChildStatus>) -> Child {
        Child {
            issue: issue.to_owned(),
            open,
            status,
        }
    }

    #[test]
    fn the_sync_plans_repairs_adoptions_and_reports() {
        let mut doing = Step::new("1", StepKind::Issue, Some("o/r#1"));
        doing.state = StepState::Doing;
        let todo = Step::new("2", StepKind::Issue, Some("o/r#2"));
        let mut early = Step::new("3", StepKind::Issue, Some("o/r#3"));
        early.state = StepState::Merged;
        let mut done = Step::new("4", StepKind::Issue, Some("o/r#4"));
        done.state = StepState::Done;
        let unadopted = Step::new("5", StepKind::Issue, Some("o/r#5"));
        let table = StateTable {
            steps: vec![doing, todo, early, done, unadopted],
        };
        let children = vec![
            child("o/r#1", true, Some(ChildStatus::ToDo)),
            child("o/r#2", true, Some(ChildStatus::ToDo)),
            child("o/r#3", false, Some(ChildStatus::Done)),
            child("o/r#4", true, None),
            child("o/r#8", true, Some(ChildStatus::InProgress)),
            child("o/r#9", true, None),
        ];
        let found = vec![FoundRow {
            issue: "o/r#7".to_owned(),
            step: "1".to_owned(),
            bug_of: None,
        }];
        let moved = vec![MovedRow {
            issue: "o/r#9".to_owned(),
            to: None,
        }];
        let plan = plan(&table, &children, &found, &moved);
        assert_eq!(
            plan.repairs,
            [
                ("1".to_owned(), "o/r#1".to_owned(), ChildStatus::InProgress),
                ("4".to_owned(), "o/r#4".to_owned(), ChildStatus::Done),
            ]
        );
        assert_eq!(
            plan.closed_early,
            [("3".to_owned(), "o/r#3".to_owned(), StepState::Merged)]
        );
        assert_eq!(plan.adopt, ["o/r#5", "o/r#7"]);
        assert_eq!(
            plan.nostep,
            [("o/r#8".to_owned(), "in-progress".to_owned())]
        );
        assert_eq!(plan.children.line(), "children 6 1 1 2 2 2");
    }
}
