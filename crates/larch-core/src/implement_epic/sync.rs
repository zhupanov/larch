//! Child issue sync (section 3, Child issue sync): the pure plan of what to repair, adopt,
//! and report. The CLI carries it out through the forge.

use super::forge::{Closer, FailureKind, Issue, Resolution};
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
    /// How it was closed, or `Completed` while open with a Done status.
    pub resolution: Option<Resolution>,
}

impl From<&Issue> for Child {
    fn from(issue: &Issue) -> Self {
        Self {
            issue: issue.reference.clone(),
            open: issue.open,
            status: issue.status,
            resolution: issue.resolution,
        }
    }
}

/// The question a sync asks about `issue`, which a person or a push closed
/// while `step` was in `state`.
#[must_use]
pub fn closed_early_question(issue: &str, step: &str, state: StepState) -> String {
    format!(
        "{issue} was closed by a person or a push while step {step} is {state}: reopen it, close the step, or drop it?"
    )
}

/// Under protocol 2, whether a closed issue is its step's own close.
///
/// Such an issue is left closed with no comment, status change, or
/// question: the step is `merged`, or a merged change closed it (`closer`)
/// and that change is one of the step's PRs (`own_change`) or the step's
/// owner or a landing of it is under way (`under_way`). A person's or a
/// push's close of an unmerged step is still a question.
#[must_use]
pub fn left_closed(
    state: StepState,
    closer: Option<&Closer>,
    own_change: bool,
    under_way: bool,
) -> bool {
    state == StepState::Merged
        || (matches!(closer, Some(Closer::Change(_))) && (own_change || under_way))
}

/// The sync's line for an issue [`left_closed`] leaves closed: `closer` is
/// the change that closed it, `-` when none did.
#[must_use]
pub fn left_closed_line(step: &str, issue: &str, closer: &str, state: StepState) -> String {
    format!("differs {step} {issue} closed by {closer}, step is {state}: left closed")
}

/// Whether `why` is the question [`closed_early_question`] asks about
/// `issue` and `step`, in any state.
#[must_use]
pub fn is_closed_early_question(why: &str, issue: &str, step: &str) -> bool {
    why.strip_prefix(&format!(
        "{issue} was closed by a person or a push while step {step} is "
    ))
    .and_then(|rest| rest.strip_suffix(": reopen it, close the step, or drop it?"))
    .is_some_and(|state| StepState::parse(state).is_some())
}

/// Why the forge will not make an issue a child of the epic, so the run
/// records it once and never tries the add again (#9356).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotChild {
    /// The epic is at the forge's limit of children.
    ChildLimit,
    /// The issue already has another parent.
    OtherParent,
}

impl NotChild {
    /// The refusal of `kind` this is, if any.
    #[must_use]
    pub const fn of(kind: FailureKind) -> Option<Self> {
        match kind {
            FailureKind::ChildLimit => Some(Self::ChildLimit),
            FailureKind::OtherParent => Some(Self::OtherParent),
            _ => None,
        }
    }

    /// The words the sync's lines give it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChildLimit => "child limit",
            Self::OtherParent => "another parent",
        }
    }

    const fn reason(self) -> &'static str {
        match self {
            Self::ChildLimit => "the epic is at the forge's limit of children",
            Self::OtherParent => "the issue already has another parent",
        }
    }
}

/// The comment a sync posts once on the epic for an issue the forge will
/// not make a child (`why`): a found issue (`found`) or a plan's. The
/// marker line comes first.
#[must_use]
pub fn unadopted_comment(issue: &str, why: NotChild, found: bool) -> String {
    let what = if found {
        "Filed during this run"
    } else {
        "In the plan"
    };
    format!(
        "{}\n{what} and not a child: {}. {issue}",
        unadopted_marker(issue),
        why.reason()
    )
}

/// The hidden marker line of [`unadopted_comment`].
#[must_use]
pub fn unadopted_marker(issue: &str) -> String {
    format!("<!-- implement-epic:unadopted:{issue} -->")
}

/// The issue an [`unadopted_comment`]'s `body` marks, and why it is no
/// child; `None` for a body with no marker line.
#[must_use]
pub fn unadopted_mark(body: &str) -> Option<(String, NotChild)> {
    let issue = body.lines().find_map(|line| {
        line.strip_prefix("<!-- implement-epic:unadopted:")
            .and_then(|rest| rest.strip_suffix(" -->"))
            .filter(|issue| !issue.is_empty())
    })?;
    let why = if body.contains(NotChild::OtherParent.reason()) {
        NotChild::OtherParent
    } else {
        NotChild::ChildLimit
    };
    Some((issue.to_owned(), why))
}

impl Child {
    /// Done for protocol 2's count: closed as completed (or with no close
    /// described), or open with a Done status.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.resolution
            .map_or(!self.open, |resolution| resolution == Resolution::Completed)
    }

    /// An open child's status word: `done`, `todo`, `in-progress`, or `other`.
    #[must_use]
    pub fn open_word(&self) -> &'static str {
        if self.is_done() {
            "done"
        } else {
            word(self.status, self.open)
        }
    }
}

/// What the sync should do and report.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    /// `(step, issue, wanted)` for open children whose status differs.
    pub repairs: Vec<(String, String, ChildStatus)>,
    /// `(step, issue, state)` for closed children whose step is not finished.
    /// Under protocol 2 the CLI leaves those [`left_closed`] names closed.
    pub closed_early: Vec<(String, String, StepState)>,
    /// Plan and found issues that are no child yet.
    pub adopt: Vec<String>,
    /// Found issues the forge refused as children for its child limit, which
    /// are not tried again.
    pub unadopted: Vec<String>,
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

/// Plan the sync. A protocol-2 table counts each child by its status and
/// how it was closed, and counts closed children no step works.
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
        if table.protocol == 2 {
            tally_v2(&mut plan.children, child, steps.is_empty());
        } else {
            tally(&mut plan.children, child, steps.is_empty());
        }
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
    // A found issue marked at the child limit is never tried again, though
    // the step `found` added works it too.
    let limited: BTreeSet<&str> = found
        .iter()
        .filter(|row| row.child_limit)
        .map(|row| row.issue.as_str())
        .collect();
    let mut wanted: Vec<&str> = table
        .steps
        .iter()
        .filter_map(|step| step.issue.as_deref())
        .filter(|issue| !limited.contains(issue))
        .collect();
    for row in found {
        if !row.child_limit {
            wanted.push(&row.issue);
        } else if !known.contains(row.issue.as_str()) && !moved.contains(row.issue.as_str()) {
            plan.unadopted.push(row.issue.clone());
        }
    }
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

fn tally_v2(counts: &mut Counts, child: &Child, no_step: bool) {
    counts.count += 1;
    match (child.is_done(), child.open, child.status) {
        (true, ..) => counts.done += 1,
        (false, true, Some(ChildStatus::InProgress)) => counts.in_progress += 1,
        (false, true, Some(ChildStatus::ToDo)) => counts.to_do += 1,
        _ => counts.other += 1,
    }
    if no_step {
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
            resolution: None,
        }
    }

    fn closed(issue: &str, resolution: Resolution) -> Child {
        Child {
            resolution: Some(resolution),
            ..child(issue, false, None)
        }
    }

    #[test]
    fn protocol_two_counts_each_child_by_its_status_and_close() {
        let mut steps = Vec::new();
        for (name, number, state) in [
            ("1", 1, StepState::Merged),
            ("2", 2, StepState::Dropped),
            ("3", 3, StepState::Dropped),
            ("4", 4, StepState::Doing),
            ("5", 5, StepState::Todo),
        ] {
            let mut step = Step::new(name, StepKind::Issue, Some(&format!("o/r#{number}")));
            step.state = state;
            steps.push(step);
        }
        let children = vec![
            closed("o/r#1", Resolution::Completed),
            closed("o/r#2", Resolution::NotPlanned),
            closed("o/r#3", Resolution::Duplicate),
            child("o/r#4", true, Some(ChildStatus::InProgress)),
            child("o/r#5", true, Some(ChildStatus::ToDo)),
            closed("o/r#6", Resolution::Completed),
        ];
        let mut table = StateTable::new(steps);
        assert_eq!(
            plan(&table, &children, &[], &[]).children.line(),
            "children 6 4 1 1 0 0",
            "protocol 1 counts every closed child done and no closed no-step child"
        );
        table.protocol = 2;
        assert_eq!(
            plan(&table, &children, &[], &[]).children.line(),
            "children 6 2 1 1 2 1"
        );
        let open_done = Child {
            resolution: Some(Resolution::Completed),
            ..child("o/r#7", true, None)
        };
        assert_eq!(open_done.open_word(), "done");
        let unknown = child("o/r#8", false, None);
        assert!(unknown.is_done(), "a closed child with no close described");
        assert_eq!(
            plan(&table, &[open_done, unknown], &[], &[])
                .children
                .line(),
            "children 2 2 0 0 0 2"
        );
    }

    #[test]
    fn only_an_unmerged_steps_early_close_is_repaired() {
        let change = Closer::Change("o/r#50".to_owned());
        let person = Closer::Other(Some("alice".to_owned()));
        for closer in [None, Some(&change), Some(&person)] {
            assert!(left_closed(StepState::Merged, closer, false, false));
        }
        assert!(left_closed(StepState::Agreed, Some(&change), true, false));
        assert!(left_closed(StepState::Doing, Some(&change), false, true));
        assert!(!left_closed(StepState::Doing, Some(&change), false, false));
        assert!(!left_closed(StepState::Doing, Some(&person), true, true));
        assert!(!left_closed(StepState::Review, None, false, true));
        assert_eq!(
            left_closed_line("s1", "o/r#1", "o/r#50", StepState::Doing),
            "differs s1 o/r#1 closed by o/r#50, step is doing: left closed"
        );
    }

    #[test]
    fn a_found_issue_at_the_child_limit_is_not_retried() {
        // `b7` is the step `found` added for `o/r#7`.
        let mut table = StateTable::new(vec![
            Step::new("b7", StepKind::Issue, Some("o/r#7")),
            Step::new("1", StepKind::Issue, Some("o/r#1")),
        ]);
        table.protocol = 2;
        let mut limited = FoundRow::new("o/r#7", "1", None);
        limited.child_limit = true;
        let found = vec![limited, FoundRow::new("o/r#8", "1", None)];
        let plan = plan(&table, &[], &found, &[]);
        assert_eq!(plan.adopt, ["o/r#1", "o/r#8"]);
        assert_eq!(plan.unadopted, ["o/r#7"]);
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
        let table = StateTable::new(vec![doing, todo, early, done, unadopted]);
        let children = vec![
            child("o/r#1", true, Some(ChildStatus::ToDo)),
            child("o/r#2", true, Some(ChildStatus::ToDo)),
            child("o/r#3", false, Some(ChildStatus::Done)),
            child("o/r#4", true, None),
            child("o/r#8", true, Some(ChildStatus::InProgress)),
            child("o/r#9", true, None),
        ];
        let found = vec![FoundRow::new("o/r#7", "1", None)];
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

    #[test]
    fn an_unadopted_comment_names_its_issue_and_why() {
        for (why, found) in [
            (NotChild::ChildLimit, true),
            (NotChild::ChildLimit, false),
            (NotChild::OtherParent, false),
        ] {
            let body = unadopted_comment("o/r#7", why, found);
            assert_eq!(
                body.lines().next(),
                Some(unadopted_marker("o/r#7").as_str())
            );
            assert_eq!(unadopted_mark(&body), Some(("o/r#7".to_owned(), why)));
        }
        assert_eq!(
            unadopted_comment("o/r#7", NotChild::ChildLimit, true),
            "<!-- implement-epic:unadopted:o/r#7 -->\nFiled during this run and not a child: the epic is at the forge's limit of children. o/r#7"
        );
        assert_eq!(unadopted_mark("no marker here"), None);
        assert_eq!(
            NotChild::of(FailureKind::OtherParent),
            Some(NotChild::OtherParent)
        );
        assert_eq!(NotChild::of(FailureKind::Rejected), None);
    }
}
