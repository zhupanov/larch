//! Step transitions (section 3, Transitions) and table edits.
//!
//! Every operation works on a copy and keeps it only when the result is a
//! valid table, so a refused change leaves the table as it was. An operation
//! also returns the child-issue status it wants, which the caller writes
//! through the forge: several steps may share one issue, so the status is
//! computed over every step on that issue.

use super::elsewhere;
use super::table::{Review, StateTable, Step, StepKind, StepState, is_sha, list};

/// A step transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Op {
    Start,
    Review,
    Agreed,
    Merged,
    Close,
    AlreadyDone(String),
    /// Protocol 2: done with no PR, for the one-line why its Done-when holds.
    Done(String),
    /// Give a step up: back to `todo` under protocol 1; under protocol 2 it
    /// only leaves the running list, keeping its state and PR (#9208).
    GiveUp,
    Drop,
}

impl Op {
    /// Parse an operation name and its argument.
    ///
    /// # Errors
    /// Names an unknown operation or a missing PR.
    pub fn parse(name: &str, argument: Option<&str>) -> Result<Self, String> {
        Ok(match name {
            "start" => Self::Start,
            "review" => Self::Review,
            "agreed" => Self::Agreed,
            "merged" => Self::Merged,
            "close" => Self::Close,
            "already-done" => Self::AlreadyDone(
                argument
                    .ok_or_else(|| "already-done needs the PR that did it".to_owned())?
                    .to_owned(),
            ),
            "give-up" => Self::GiveUp,
            "drop" => Self::Drop,
            other => return Err(format!("unknown operation `{other}`")),
        })
    }

    /// Parse an operation as a run of `protocol` knows it: `done` is
    /// protocol 2's, and its argument is a why of one line.
    ///
    /// # Errors
    /// Names an unknown operation, a missing PR, or a blank or long why.
    pub fn parse_for(name: &str, argument: Option<&str>, protocol: u8) -> Result<Self, String> {
        if name != "done" || protocol != 2 {
            return Self::parse(name, argument);
        }
        let why = argument.unwrap_or_default();
        if why.trim().is_empty() {
            return Err("done needs a why: where the Done-when holds".to_owned());
        }
        if why.contains(['\n', '\r']) {
            return Err("the why of done is one line".to_owned());
        }
        Ok(Self::Done(why.trim().to_owned()))
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Review => "review",
            Self::Agreed => "agreed",
            Self::Merged => "merged",
            Self::Close => "close",
            Self::AlreadyDone(_) => "already-done",
            Self::Done(_) => "done",
            Self::GiveUp => "give-up",
            Self::Drop => "drop",
        }
    }

    /// Whether the operation finishes the step for the tripwire.
    const fn finishes(&self) -> bool {
        matches!(
            self,
            Self::Agreed
                | Self::Merged
                | Self::Close
                | Self::AlreadyDone(_)
                | Self::Done(_)
                | Self::Drop
        )
    }

    /// Whether the operation closes the step for good.
    const fn closes(&self) -> bool {
        matches!(
            self,
            Self::Close | Self::AlreadyDone(_) | Self::Done(_) | Self::Drop
        )
    }

    /// Whether the operation leaves the child issue's status unchanged.
    const fn keeps_child(&self) -> bool {
        matches!(self, Self::Review | Self::Agreed | Self::Merged)
    }
}

/// A child issue's wanted status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildStatus {
    ToDo,
    InProgress,
    /// Closed as completed.
    Done,
    /// Closed as not planned.
    NotPlanned,
}

impl ChildStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ToDo => "todo",
            Self::InProgress => "in-progress",
            Self::Done => "done",
            Self::NotPlanned => "not-planned",
        }
    }

    #[must_use]
    pub const fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::NotPlanned)
    }
}

/// The run's session lists the operations keep.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RunLists {
    /// Steps this session started or took back under way.
    pub started: Vec<String>,
    /// Steps this session finished.
    pub finished: Vec<String>,
    /// Steps with an agent under way now.
    pub running: Vec<String>,
}

/// Add `name` to `list` once.
pub fn add(list: &mut Vec<String>, name: &str) {
    if !list.iter().any(|item| item == name) {
        list.push(name.to_owned());
    }
}

/// Remove `name` from `list`.
pub fn remove(list: &mut Vec<String>, name: &str) {
    list.retain(|item| item != name);
}

/// What an operation asks of the forge.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Effect {
    /// The child issue and its wanted status, when the status may change.
    pub child: Option<(String, ChildStatus)>,
    /// `kept <issue> <steps>` when the issue stays open for other steps.
    pub kept: Option<String>,
}

/// The wanted status of `issue` over every step that shares it: closed only
/// with the last of them, In progress once any has begun or has a PR, To do
/// while none has.
#[must_use]
pub fn shared_status(table: &StateTable, issue: &str) -> ChildStatus {
    let steps = table.sharing(issue);
    if !steps.is_empty() && steps.iter().all(|step| step.state.is_finished()) {
        if steps.iter().any(|step| step.state == StepState::Done) {
            return ChildStatus::Done;
        }
        return ChildStatus::NotPlanned;
    }
    if steps
        .iter()
        .any(|step| step.state != StepState::Todo || !step.mr.is_empty())
    {
        ChildStatus::InProgress
    } else {
        ChildStatus::ToDo
    }
}

/// Move one step's state, refusing a move its state does not allow.
///
/// # Errors
/// Names the refused move.
pub fn transition(step: &mut Step, op: &Op) -> Result<(), String> {
    use StepState::{Agreed, Doing, Done, Dropped, Merged, Review as InReview, Todo};
    let from = step.state;
    let side_step = matches!(
        step.kind,
        StepKind::Skill | StepKind::Person | StepKind::Chore
    );
    let to = match (op, from) {
        (Op::Start, Todo | Doing) => Doing,
        (Op::Review, Doing | InReview | Agreed) => InReview,
        (Op::Agreed, InReview) if !step.mr.is_empty() && !step.head.is_empty() => Agreed,
        (Op::Agreed, InReview) => return Err(format!("`{}` has no PR or head", step.name)),
        (Op::Merged, Agreed) => Merged,
        (Op::Done(_), _) if step.issue.is_none() => {
            return Err(format!(
                "`{}` has no issue: `close` is for steps without one",
                step.name
            ));
        }
        (Op::Done(_), _) if !step.mr.is_empty() => {
            return Err(format!(
                "`{}` has a PR of its own: it closes by `close` once that merges",
                step.name
            ));
        }
        // A retry of `done` finds the step done already.
        (Op::Close, Merged | Agreed) | (Op::Done(_), Todo | Doing | Done) => Done,
        (Op::Close, Todo | Doing) if side_step => Done,
        (Op::AlreadyDone(_), Todo | Doing) if step.mr.is_empty() => Done,
        (Op::AlreadyDone(_), Todo | Doing) => {
            return Err(format!("`{}` has a PR of its own", step.name));
        }
        // Version 58's give-up; protocol 2's is in `apply`.
        (Op::GiveUp, Doing | InReview) => Todo,
        (Op::Drop, state) if state != Done => Dropped,
        _ => return Err(format!("`{}` cannot {} from {from}", step.name, op.name())),
    };
    if from == Agreed && to == InReview {
        step.review = Review::None;
    }
    if to == Agreed {
        step.review = Review::Agreed;
    }
    step.state = to;
    Ok(())
}

/// Apply one operation to the table and the session lists.
///
/// # Errors
/// Refuses an unknown step or a move its state does not allow; nothing changes.
pub fn apply(
    table: &mut StateTable,
    lists: &mut RunLists,
    name: &str,
    op: &Op,
) -> Result<Effect, String> {
    let mut copy = table.clone();
    let protocol = copy.protocol;
    if protocol == 2 && *op == Op::Close {
        // A split's issue stays open until every part has merged (#9165).
        let left = super::split::unmerged_parts(&copy, name);
        if !left.is_empty() {
            return Err(format!(
                "close refused: parts {} not merged",
                left.join(",")
            ));
        }
    }
    let step = copy.get_mut(name)?;
    if protocol == 2 && *op == Op::GiveUp {
        // An early end gives up every step left on the running list (#9208).
        // The step keeps its state, PR, branch and round and only leaves the
        // running list, a `doing` step with no PR recorded too: its owner may
        // have opened one, so its next owner looks for it, and a late owner's
        // hand-back still records; a skill agent that ran may have left its
        // skill running. [`give_up`] sends a skill step whose agent was never
        // called back to `todo`.
        if !matches!(
            step.state,
            StepState::Doing | StepState::Review | StepState::Agreed
        ) {
            return Err(format!(
                "`{}` cannot give-up from {}",
                step.name, step.state
            ));
        }
    } else {
        transition(step, op)?;
    }
    if protocol == 2 && *op == Op::Start && step.kind == StepKind::Skill {
        // PR states an earlier attempt read are not confirmed by this one, and
        // a stale `merged` would free its dependents too early.
        step.head.clear();
    }
    copy.validate()?;
    *table = copy;
    match op {
        Op::Start | Op::Review => {
            add(&mut lists.started, name);
            remove(&mut lists.finished, name);
        }
        Op::GiveUp => remove(&mut lists.running, name),
        _ => {}
    }
    if op.finishes() {
        add(&mut lists.finished, name);
    }
    if op.closes() {
        remove(&mut lists.running, name);
    }
    Ok(child_effect(table, name, op))
}

/// Protocol 2's `give-up` (#9208), told whether any skill agent of the step
/// was given its Agent call (`called`, which only the caller's files show).
///
/// A skill step `doing` with no PR recorded whose agent was never called goes
/// back to `todo`, so the next session's `next` starts it again: no late-owner
/// path covers a skill agent. Any other step is given up as [`apply`] does,
/// keeping its state: a skill step whose agent ran stays `doing`, since the
/// skill it started may still be running, and a finish agent goes on with it.
///
/// # Errors
/// Refuses as [`apply`] does; nothing changes.
pub fn give_up(
    table: &mut StateTable,
    lists: &mut RunLists,
    name: &str,
    called: bool,
) -> Result<Effect, String> {
    let uncalled = table.protocol == 2
        && !called
        && table.get(name).is_some_and(|step| {
            step.kind == StepKind::Skill && step.state == StepState::Doing && step.mr.is_empty()
        });
    let effect = apply(table, lists, name, &Op::GiveUp)?;
    if !uncalled {
        return Ok(effect);
    }
    table.get_mut(name)?.state = StepState::Todo;
    Ok(child_effect(table, name, &Op::GiveUp))
}

fn child_effect(table: &StateTable, name: &str, op: &Op) -> Effect {
    let Some(issue) = table.get(name).and_then(|step| step.issue.clone()) else {
        return Effect::default();
    };
    if op.keeps_child() {
        return Effect::default();
    }
    let status = shared_status(table, &issue);
    let others: Vec<&str> = table
        .sharing(&issue)
        .iter()
        .filter(|step| step.name != name && !step.state.is_finished())
        .map(|step| step.name.as_str())
        .collect();
    let kept =
        (op.closes() && !others.is_empty()).then(|| format!("kept {issue} {}", others.join(",")));
    Effect {
        child: Some((issue, status)),
        kept,
    }
}

/// Add a step: at the end, or as row 1 with `first`.
///
/// # Errors
/// Refuses a step that would break the table.
pub fn add_step(table: &mut StateTable, step: Step, first: bool) -> Result<(), String> {
    let mut copy = table.clone();
    if first {
        copy.steps.insert(0, step);
    } else {
        copy.steps.push(step);
    }
    copy.validate()?;
    *table = copy;
    Ok(())
}

/// Set one column of a step. The state moves only through [`apply`]; an
/// agreed step's PRs and heads are immutable; the first review's counts never
/// go down without `force`.
///
/// # Errors
/// Refuses the change and leaves the table as it was.
pub fn set_field(
    table: &mut StateTable,
    name: &str,
    column: &str,
    value: &str,
    force: bool,
) -> Result<(), String> {
    let protocol = table.protocol;
    let mut copy = table.clone();
    let step = copy.get_mut(name)?;
    let frozen = matches!(
        step.state,
        StepState::Agreed | StepState::Merged | StepState::Done
    );
    let number = || {
        value
            .parse::<u32>()
            .map_err(|_| format!("{column} `{value}` is not a count"))
    };
    match column {
        "kind" => step.kind = StepKind::parse(value).ok_or("unknown kind")?,
        "issue" => step.issue = (value != "-").then(|| value.to_owned()),
        "blocked_by" => step.blocked_by = list(value),
        "merge_after" => step.merge_after = list(value),
        "mr" | "head" if frozen => {
            return Err(format!(
                "`{name}` is {}: take it back to review first",
                step.state
            ));
        }
        "mr" => step.mr = list(value),
        "head" => step.head = list(value),
        "review" => step.review = Review::parse(value).ok_or("unknown review")?,
        "note" => {
            let text = if value == "-" { "" } else { value };
            step.note = elsewhere::rewritten(&step.note, text);
        }
        "blocking" | "other" => {
            let number = number()?;
            let current = if column == "blocking" {
                &mut step.blocking
            } else {
                &mut step.other
            };
            if number < *current && !force {
                return Err(format!("{column} would go down from {current}: pass -f"));
            }
            *current = number;
        }
        "rounds" => step.rounds = number()?,
        "capped" => step.capped = number()?,
        "red_after" => step.red_after = number()?,
        "decided_alone" if protocol == 2 => step.decided_alone = Some(number()?),
        _ => return Err(format!("column `{column}` cannot be set")),
    }
    copy.validate()?;
    *table = copy;
    Ok(())
}

/// Record a landing's last heads: each PR's head is replaced only when the
/// caller proved it makes the same change.
///
/// # Errors
/// Refuses a head that is no SHA or a PR the step does not have.
pub fn write_heads(step: &mut Step, heads: &[(String, String)]) -> Result<(), String> {
    for (pr, head) in heads {
        if !is_sha(head) {
            return Err(format!("`{head}` is no commit SHA"));
        }
        let index = step
            .mr
            .iter()
            .position(|item| item == pr)
            .ok_or_else(|| format!("`{pr}` is not a PR of `{}`", step.name))?;
        if step.head.len() == step.mr.len() {
            step.head[index].clone_from(head);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> StateTable {
        let mut a = Step::new("a", StepKind::Issue, Some("o/r#1"));
        a.mr = vec!["o/r#10".to_owned()];
        a.head = vec!["abcdef1".to_owned()];
        let b = Step::new("b", StepKind::Issue, Some("o/r#1"));
        let c = Step::new("c", StepKind::Person, Some("o/r#2"));
        StateTable::new(vec![a, b, c])
    }

    #[test]
    fn every_transition_moves_as_the_table_says() {
        let mut table = table();
        let mut lists = RunLists::default();
        let effect = apply(&mut table, &mut lists, "a", &Op::Start).expect("start");
        assert_eq!(
            effect.child,
            Some(("o/r#1".to_owned(), ChildStatus::InProgress))
        );
        assert_eq!(lists.started, ["a"]);
        assert_eq!(
            lists.running.len(),
            0,
            "an agent start, not the operation, makes a step running"
        );
        apply(&mut table, &mut lists, "a", &Op::Review).expect("review");
        assert_eq!(
            apply(&mut table, &mut lists, "a", &Op::Agreed),
            Ok(Effect::default())
        );
        assert_eq!(table.get("a").expect("a").review, Review::Agreed);
        assert_eq!(lists.finished, ["a"]);
        apply(&mut table, &mut lists, "a", &Op::Review).expect("back to review");
        assert_eq!(table.get("a").expect("a").review, Review::None);
        assert!(
            lists.finished.is_empty(),
            "a step taken back leaves finished"
        );
        apply(&mut table, &mut lists, "a", &Op::Agreed).expect("agreed");
        apply(&mut table, &mut lists, "a", &Op::Merged).expect("merged");
        let effect = apply(&mut table, &mut lists, "a", &Op::Close).expect("close");
        assert_eq!(effect.kept.as_deref(), Some("kept o/r#1 b"));
        assert_eq!(
            effect.child,
            Some(("o/r#1".to_owned(), ChildStatus::InProgress))
        );
        assert_eq!(lists.running.len(), 0);
        let effect = apply(&mut table, &mut lists, "b", &Op::Drop).expect("drop");
        assert_eq!(effect.child, Some(("o/r#1".to_owned(), ChildStatus::Done)));
        assert_eq!(effect.kept, None);
    }

    #[test]
    fn refused_moves_change_nothing() {
        let mut table = table();
        let mut lists = RunLists::default();
        let before = table.clone();
        assert!(apply(&mut table, &mut lists, "b", &Op::Merged).is_err());
        assert!(apply(&mut table, &mut lists, "b", &Op::Close).is_err());
        assert!(apply(&mut table, &mut lists, "zz", &Op::Start).is_err());
        apply(&mut table, &mut lists, "b", &Op::Start).expect("start");
        apply(&mut table, &mut lists, "b", &Op::Review).expect("review");
        assert!(
            apply(&mut table, &mut lists, "b", &Op::Agreed)
                .unwrap_err()
                .contains("no PR")
        );
        let mut fresh = before.clone();
        assert!(
            apply(
                &mut fresh,
                &mut lists,
                "a",
                &Op::AlreadyDone("o/r#3".into())
            )
            .is_err()
        );
        assert_eq!(fresh, before);
    }

    #[test]
    fn side_steps_close_from_todo_and_give_up_keeps_a_pr_in_progress() {
        let mut table = table();
        let mut lists = RunLists::default();
        let effect = apply(&mut table, &mut lists, "c", &Op::Close).expect("person close");
        assert_eq!(effect.child, Some(("o/r#2".to_owned(), ChildStatus::Done)));
        apply(&mut table, &mut lists, "a", &Op::Start).expect("start");
        let effect = apply(&mut table, &mut lists, "a", &Op::GiveUp).expect("give up");
        assert_eq!(
            effect.child,
            Some(("o/r#1".to_owned(), ChildStatus::InProgress))
        );
        assert_eq!(lists.running.len(), 0);
        let mut solo = StateTable::new(vec![Step::new("x", StepKind::Issue, Some("o/r#4"))]);
        apply(&mut solo, &mut lists, "x", &Op::Start).expect("start");
        let effect = apply(&mut solo, &mut lists, "x", &Op::GiveUp).expect("give up");
        assert_eq!(effect.child, Some(("o/r#4".to_owned(), ChildStatus::ToDo)));
        let effect = apply(&mut solo, &mut lists, "x", &Op::AlreadyDone("o/r#9".into()));
        assert_eq!(
            effect.expect("done").child,
            Some(("o/r#4".into(), ChildStatus::Done))
        );
        let effect = apply(&mut table, &mut lists, "b", &Op::Drop).expect("drop");
        assert_eq!(effect.kept.as_deref(), Some("kept o/r#1 a"));
        assert_eq!(ChildStatus::NotPlanned.as_str(), "not-planned");
    }

    #[test]
    fn give_up_under_protocol_1_is_version_58s() {
        let mut lists = RunLists::default();
        // Protocol 1 gives up as version 58 did: a step `doing` with a PR
        // and one in review go back to `todo`, and an agreed one is refused.
        let mut v1 = StateTable::new(vec![
            Step::new("p", StepKind::Issue, Some("o/r#6")),
            Step::new("r", StepKind::Issue, Some("o/r#5")),
        ]);
        assert_eq!(v1.protocol, 1);
        apply(&mut v1, &mut lists, "p", &Op::Start).expect("start");
        v1.get_mut("p").expect("p").mr = vec!["o/r#7".to_owned()];
        lists.running = vec!["p".to_owned()];
        let effect = apply(&mut v1, &mut lists, "p", &Op::GiveUp).expect("give up");
        assert_eq!(v1.get("p").expect("p").state, StepState::Todo);
        assert_eq!(lists.running.len(), 0);
        assert_eq!(
            effect.child,
            Some(("o/r#6".to_owned(), ChildStatus::InProgress))
        );
        apply(&mut v1, &mut lists, "r", &Op::Start).expect("start");
        apply(&mut v1, &mut lists, "r", &Op::Review).expect("review");
        apply(&mut v1, &mut lists, "r", &Op::GiveUp).expect("give up");
        assert_eq!(v1.get("r").expect("r").state, StepState::Todo);
        apply(&mut v1, &mut lists, "p", &Op::Start).expect("start");
        v1.get_mut("p").expect("p").head =
            vec!["0123456789abcdef0123456789abcdef01234567".to_owned()];
        apply(&mut v1, &mut lists, "p", &Op::Review).expect("review");
        apply(&mut v1, &mut lists, "p", &Op::Agreed).expect("agreed");
        let before = v1.clone();
        assert_eq!(
            apply(&mut v1, &mut lists, "p", &Op::GiveUp),
            Err("`p` cannot give-up from agreed".to_owned())
        );
        assert_eq!(v1, before);
    }

    #[test]
    fn give_up_under_protocol_2_keeps_every_state() {
        let mut lists = RunLists::default();
        // Protocol 2 keeps every state, off the running list (#9208): a step
        // in review stays in review, one `doing` stays `doing` with or
        // without a PR recorded, an agreed one stays agreed, and a `todo`
        // one is refused.
        let mut v2 = StateTable::new(vec![
            Step::new("p", StepKind::Issue, Some("o/r#6")),
            Step::new("r", StepKind::Issue, Some("o/r#5")),
            Step::new("n", StepKind::Issue, Some("o/r#8")),
        ]);
        v2.protocol = 2;
        apply(&mut v2, &mut lists, "r", &Op::Start).expect("start");
        apply(&mut v2, &mut lists, "r", &Op::Review).expect("review");
        lists.running = vec!["r".to_owned()];
        let effect = apply(&mut v2, &mut lists, "r", &Op::GiveUp).expect("give up");
        assert_eq!(v2.get("r").expect("r").state, StepState::Review);
        assert_eq!(lists.running.len(), 0);
        assert_eq!(
            effect.child,
            Some(("o/r#5".to_owned(), ChildStatus::InProgress))
        );
        apply(&mut v2, &mut lists, "p", &Op::Start).expect("start");
        v2.get_mut("p").expect("p").mr = vec!["o/r#7".to_owned()];
        lists.running = vec!["p".to_owned()];
        let effect = apply(&mut v2, &mut lists, "p", &Op::GiveUp).expect("give up");
        assert_eq!(v2.get("p").expect("p").state, StepState::Doing);
        assert_eq!(v2.get("p").expect("p").mr, ["o/r#7"]);
        assert_eq!(lists.running.len(), 0);
        assert_eq!(
            effect.child,
            Some(("o/r#6".to_owned(), ChildStatus::InProgress))
        );
        let before = v2.clone();
        assert_eq!(
            apply(&mut v2, &mut lists, "n", &Op::GiveUp),
            Err("`n` cannot give-up from todo".to_owned())
        );
        assert_eq!(v2, before);
        apply(&mut v2, &mut lists, "n", &Op::Start).expect("start");
        lists.running = vec!["n".to_owned()];
        let effect = apply(&mut v2, &mut lists, "n", &Op::GiveUp).expect("give up");
        assert_eq!(v2.get("n").expect("n").state, StepState::Doing);
        assert_eq!(v2.get("n").expect("n").mr, Vec::<String>::new());
        assert_eq!(lists.running.len(), 0);
        assert_eq!(
            effect.child,
            Some(("o/r#8".to_owned(), ChildStatus::InProgress))
        );
        v2.get_mut("p").expect("p").head =
            vec!["0123456789abcdef0123456789abcdef01234567".to_owned()];
        apply(&mut v2, &mut lists, "p", &Op::Review).expect("review");
        apply(&mut v2, &mut lists, "p", &Op::Agreed).expect("agreed");
        apply(&mut v2, &mut lists, "p", &Op::GiveUp).expect("give up");
        assert_eq!(v2.get("p").expect("p").state, StepState::Agreed);
    }

    #[test]
    fn give_up_sends_a_skill_step_back_to_todo_only_when_no_agent_of_it_was_called() {
        let mut lists = RunLists::default();
        // Finding 29 of #9391's review: a skill step given up before its
        // first agent's Agent call goes back to `todo`. Finding 30: one whose
        // agent was called keeps `doing` with no PR recorded, as does one
        // with a PR recorded, and `apply` alone keeps every state.
        let mut v2 = StateTable::new(vec![
            Step::new("k", StepKind::Skill, Some("o/r#3")),
            Step::new("j", StepKind::Skill, Some("o/r#5")),
            Step::new("m", StepKind::Skill, Some("o/r#4")),
        ]);
        v2.protocol = 2;
        apply(&mut v2, &mut lists, "k", &Op::Start).expect("start");
        lists.running = vec!["k".to_owned()];
        let effect = give_up(&mut v2, &mut lists, "k", false).expect("give up");
        assert_eq!(v2.get("k").expect("k").state, StepState::Todo);
        assert_eq!(lists.running.len(), 0);
        assert_eq!(effect.child, Some(("o/r#3".to_owned(), ChildStatus::ToDo)));
        apply(&mut v2, &mut lists, "j", &Op::Start).expect("start");
        lists.running = vec!["j".to_owned()];
        let effect = give_up(&mut v2, &mut lists, "j", true).expect("give up");
        assert_eq!(v2.get("j").expect("j").state, StepState::Doing);
        assert_eq!(lists.running.len(), 0);
        assert_eq!(
            effect.child,
            Some(("o/r#5".to_owned(), ChildStatus::InProgress))
        );
        lists.running = vec!["j".to_owned()];
        apply(&mut v2, &mut lists, "j", &Op::GiveUp).expect("give up");
        assert_eq!(v2.get("j").expect("j").state, StepState::Doing);
        apply(&mut v2, &mut lists, "m", &Op::Start).expect("start");
        v2.get_mut("m").expect("m").mr = vec!["o/r#40".to_owned()];
        lists.running = vec!["m".to_owned()];
        give_up(&mut v2, &mut lists, "m", false).expect("give up");
        assert_eq!(v2.get("m").expect("m").state, StepState::Doing);
        assert_eq!(v2.get("m").expect("m").mr, ["o/r#40"]);
    }

    #[test]
    fn a_skill_steps_start_forgets_its_pr_states_under_protocol_two_only() {
        let mut skill = Step::new("k", StepKind::Skill, Some("o/r#3"));
        skill.state = StepState::Doing;
        skill.mr = list("acme/widgets#40,acme/gadgets#41");
        skill.head = list("merged,open");
        let mut issue = Step::new("s", StepKind::Issue, Some("o/r#4"));
        issue.mr = list("o/r#10");
        issue.head = list("abcdef1");
        let mut table = StateTable::new(vec![skill, issue]);
        table.protocol = 2;
        let mut lists = RunLists::default();
        apply(&mut table, &mut lists, "k", &Op::Start).expect("start");
        apply(&mut table, &mut lists, "s", &Op::Start).expect("start");
        let k = table.get("k").expect("k");
        assert_eq!(k.head, Vec::<String>::new());
        assert_eq!(k.mr, ["acme/widgets#40", "acme/gadgets#41"]);
        assert_eq!(
            table.get("s").expect("s").head,
            ["abcdef1"],
            "an issue step keeps its head"
        );

        // Protocol 1 keeps a skill step's head as it is.
        table.protocol = 1;
        table.get_mut("k").expect("k").head = list("abcdef1,1234567");
        apply(&mut table, &mut lists, "k", &Op::Start).expect("start");
        assert_eq!(table.get("k").expect("k").head, ["abcdef1", "1234567"]);
    }

    #[test]
    fn done_closes_a_step_with_an_issue_and_no_pr_under_protocol_two_only() {
        assert_eq!(
            Op::parse_for("done", Some("answered on the issue"), 1),
            Err("unknown operation `done`".to_owned())
        );
        let done = Op::parse_for("done", Some(" answered on the issue "), 2).expect("done");
        assert_eq!(done, Op::Done("answered on the issue".to_owned()));
        assert_eq!(done.name(), "done");
        for why in [None, Some(" "), Some("a\nb")] {
            assert!(Op::parse_for("done", why, 2).is_err(), "{why:?}");
        }
        assert_eq!(Op::parse_for("start", None, 2).expect("start"), Op::Start);
        let mut table = table();
        let mut lists = RunLists::default();
        let before = table.clone();
        assert_eq!(
            apply(&mut table, &mut lists, "a", &done),
            Err("`a` has a PR of its own: it closes by `close` once that merges".to_owned())
        );
        let mut solo = StateTable::new(vec![
            Step::new("x", StepKind::Issue, Some("o/r#4")),
            Step::new("y", StepKind::Issue, None),
        ]);
        assert_eq!(
            apply(&mut solo, &mut lists, "y", &done),
            Err("`y` has no issue: `close` is for steps without one".to_owned())
        );
        assert_eq!(table, before);
        let effect = apply(&mut table, &mut lists, "b", &done).expect("shared");
        assert_eq!(effect.kept.as_deref(), Some("kept o/r#1 a"));
        assert_eq!(
            effect.child,
            Some(("o/r#1".to_owned(), ChildStatus::InProgress))
        );
        let effect = apply(&mut solo, &mut lists, "x", &done).expect("done");
        assert_eq!(effect.child, Some(("o/r#4".to_owned(), ChildStatus::Done)));
        assert_eq!(effect.kept, None);
        assert_eq!(solo.get("x").expect("x").state, StepState::Done);
        assert_eq!(lists.finished, ["b", "x"]);
        apply(&mut solo, &mut lists, "x", &done).expect("a retry finds it done");
    }

    #[test]
    fn op_names_parse() {
        for name in [
            "start", "review", "agreed", "merged", "close", "give-up", "drop",
        ] {
            assert_eq!(Op::parse(name, None).expect(name).name(), name);
        }
        assert_eq!(
            Op::parse("already-done", Some("o/r#1")),
            Ok(Op::AlreadyDone("o/r#1".to_owned()))
        );
        assert!(Op::parse("already-done", None).is_err());
        assert!(Op::parse("bogus", None).is_err());
    }

    #[test]
    fn fields_set_with_guards() {
        let mut table = table();
        set_field(&mut table, "b", "blocked_by", "a", false).expect("blocked_by");
        assert!(
            set_field(&mut table, "a", "blocked_by", "b", false).is_err(),
            "cycle"
        );
        set_field(&mut table, "b", "blocking", "3", false).expect("blocking");
        assert!(set_field(&mut table, "b", "blocking", "1", false).is_err());
        set_field(&mut table, "b", "blocking", "1", true).expect("forced");
        set_field(&mut table, "b", "note", "commits kept", false).expect("note");
        set_field(&mut table, "b", "note", "-", false).expect("clear note");
        assert_eq!(table.get("b").expect("b").note, "");
        // A merge at another head is no text of the session's to drop or settle.
        let entry = "merged elsewhere o/r#3 jjj ccc not hhh";
        table.get_mut("b").expect("b").note = format!("{entry} differs");
        for (value, note) in [
            ("-", format!("{entry} differs")),
            (
                &*format!("x; {entry} settled q1"),
                format!("x; {entry} differs"),
            ),
        ] {
            set_field(&mut table, "b", "note", value, false).expect("note");
            assert_eq!(table.get("b").expect("b").note, note);
        }
        assert!(set_field(&mut table, "b", "state", "done", false).is_err());
        assert!(set_field(&mut table, "b", "rounds", "x", false).is_err());
        table.get_mut("a").expect("a").state = StepState::Agreed;
        assert!(set_field(&mut table, "a", "head", "abcdef2", false).is_err());
        for (column, value) in [
            ("kind", "chore"),
            ("issue", "-"),
            ("merge_after", "-"),
            ("mr", "o/r#4"),
            ("head", "abcdef9"),
            ("review", "disputed"),
            ("other", "2"),
            ("rounds", "1"),
            ("capped", "1"),
            ("red_after", "1"),
        ] {
            set_field(&mut table, "b", column, value, false).expect(column);
        }
    }

    #[test]
    fn heads_are_written_per_pr() {
        let mut step = table().steps.remove(0);
        write_heads(&mut step, &[("o/r#10".to_owned(), "1234567".to_owned())]).expect("head");
        assert_eq!(step.head, ["1234567"]);
        assert!(write_heads(&mut step, &[("o/r#11".to_owned(), "1234567".to_owned())]).is_err());
        assert!(write_heads(&mut step, &[("o/r#10".to_owned(), "zz".to_owned())]).is_err());
        let mut table = table();
        add_step(&mut table, Step::new("f", StepKind::Issue, None), true).expect("first");
        assert_eq!(table.steps[0].name, "f");
        assert!(add_step(&mut table, Step::new("f", StepKind::Issue, None), false).is_err());
    }

    #[test]
    fn decided_alone_is_set_as_a_count_under_protocol_two_only() {
        let mut table = table();
        assert_eq!(
            set_field(&mut table, "a", "decided_alone", "2", false),
            Err("column `decided_alone` cannot be set".to_owned())
        );
        table.protocol = 2;
        set_field(&mut table, "a", "decided_alone", "2", false).expect("a count");
        assert_eq!(table.get("a").expect("a").decided_alone, Some(2));
        let before = table.clone();
        for value in ["-", "x"] {
            assert_eq!(
                set_field(&mut table, "a", "decided_alone", value, false),
                Err(format!("decided_alone `{value}` is not a count"))
            );
        }
        assert_eq!(
            set_field(&mut table, "b", "merge_after", "c:merged", false),
            Err(
                "step `b` merges after `c:merged`, which is neither a step nor `<step>:agreed`"
                    .to_owned()
            )
        );
        set_field(&mut table, "b", "blocked_by", "a:agreed", false).expect("agreed blocker");
        assert!(set_field(&mut table, "a", "blocked_by", "b:agreed", false).is_err());
        assert_eq!(table.get("a").expect("a").blocked_by, Vec::<String>::new());
        table.get_mut("b").expect("b").blocked_by.clear();
        assert_eq!(table, before, "a refused change leaves the table as it was");
    }
}
