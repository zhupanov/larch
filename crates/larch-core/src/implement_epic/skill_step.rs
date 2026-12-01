//! Skill steps (section 12): one agent runs a named skill end to end and
//! hands back what it merged, what waits, what stopped, and what it filed.

use super::found::{FoundKind, found_step};
use super::ops::{RunLists, add_step, remove};
use super::table::{
    MovedRow, StateTable, StepKind, StepState, WaitingKind, WaitingRow, project_of,
};

/// A validated skill hand-back.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkillHandback {
    pub step: String,
    pub finished: bool,
    pub merged: Vec<String>,
    pub waiting: Vec<String>,
    pub stopped: Vec<String>,
    pub issues: Vec<String>,
    pub waiting_for: Option<String>,
}

fn items(value: &str) -> Vec<String> {
    if value == "none" || value == "-" || value.is_empty() {
        return Vec::new();
    }
    value
        .split(',')
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// Parse a skill-step hand-back for `step`.
///
/// # Errors
/// Names a missing, duplicate, or malformed key.
pub fn parse(text: &str, step: &str) -> Result<SkillHandback, String> {
    let mut fields = std::collections::BTreeMap::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| format!("`{line}` is not `key: value`"))?;
        let key = key.trim();
        if ![
            "step",
            "finished",
            "merged",
            "waiting",
            "stopped",
            "issues",
            "waiting for",
        ]
        .contains(&key)
        {
            return Err(format!("unknown key `{key}`"));
        }
        if fields
            .insert(key.to_owned(), value.trim().to_owned())
            .is_some()
        {
            return Err(format!("duplicate key `{key}`"));
        }
    }
    let get = |key: &str| fields.get(key).map(String::as_str);
    if get("step") != Some(step) {
        return Err(format!("the hand-back is not for step `{step}`"));
    }
    let finished = match get("finished") {
        Some("yes") => true,
        Some("no") => false,
        _ => return Err("finished must be yes or no".to_owned()),
    };
    let required: &[&str] = if finished {
        &["merged", "waiting", "stopped", "issues"]
    } else {
        &["waiting for"]
    };
    if let Some(missing) = required.iter().find(|key| get(key).is_none()) {
        return Err(format!("missing key `{missing}`"));
    }
    let handback = SkillHandback {
        step: step.to_owned(),
        finished,
        merged: items(get("merged").unwrap_or("none")),
        waiting: items(get("waiting").unwrap_or("none")),
        stopped: items(get("stopped").unwrap_or("none")),
        issues: items(get("issues").unwrap_or("none")),
        waiting_for: get("waiting for").map(str::to_owned),
    };
    if let Some(bad) = handback
        .merged
        .iter()
        .chain(&handback.waiting)
        .find(|pr| !super::table::is_change_ref(pr))
    {
        return Err(format!("`{bad}` is no PR"));
    }
    if let Some(bad) = handback
        .issues
        .iter()
        .find(|issue| !super::table::is_issue_ref(issue))
    {
        return Err(format!("`{bad}` is no issue"));
    }
    Ok(handback)
}

/// Record a skill hand-back. Returns the `next` line.
///
/// # Errors
/// Refuses a step that is no skill step, or a change that breaks the table.
pub fn record(
    table: &mut StateTable,
    lists: &mut RunLists,
    waiting: &mut Vec<WaitingRow>,
    moved: &[MovedRow],
    handback: &SkillHandback,
    now: &str,
) -> Result<String, String> {
    let mut copy = table.clone();
    let mut copy_waiting = waiting.clone();
    let name = handback.step.as_str();
    let step = copy.get_mut(name)?;
    if step.kind != StepKind::Skill {
        return Err(format!("`{name}` is no skill step"));
    }
    remove(&mut lists.running, name);
    if !handback.finished {
        *table = copy;
        return Ok("next finish".to_owned());
    }
    step.mr = handback
        .merged
        .iter()
        .chain(&handback.waiting)
        .cloned()
        .collect();
    step.head.clear();
    let next = if handback.stopped.is_empty() {
        step.state = StepState::Merged;
        if handback.waiting.is_empty() {
            "close"
        } else {
            "wait"
        }
    } else {
        add_row(
            &mut copy_waiting,
            WaitingKind::Question,
            "q",
            &[name],
            &format!("skill stopped: {}", handback.stopped.join(", ")),
            now,
        );
        "stopped"
    };
    for pr in &handback.waiting {
        let mut holds = vec![name.to_owned()];
        holds.extend(later_steps(&copy, name, pr));
        add_row(
            &mut copy_waiting,
            WaitingKind::Approval,
            pr,
            &holds.iter().map(String::as_str).collect::<Vec<_>>(),
            "skill PR waits",
            now,
        );
    }
    for issue in &handback.issues {
        if moved.iter().any(|row| &row.issue == issue) || !copy.sharing(issue).is_empty() {
            continue;
        }
        let person = found_step(FoundKind::Person, issue, &copy)?;
        add_row(
            &mut copy_waiting,
            WaitingKind::Person,
            &person.name,
            &[],
            &format!("filed by skill step {name}"),
            now,
        );
        add_step(&mut copy, person, true)?;
    }
    copy.validate()?;
    *table = copy;
    *waiting = copy_waiting;
    Ok(format!("next {next}"))
}

/// The steps after `step` in the PR's repo that it blocks.
fn later_steps(table: &StateTable, step: &str, pr: &str) -> Vec<String> {
    let repo = project_of(pr);
    table
        .steps
        .iter()
        .filter(|other| other.blocked_by.iter().any(|blocker| blocker == step))
        .filter(|other| other.issue.as_deref().and_then(project_of) == repo)
        .map(|other| other.name.clone())
        .collect()
}

fn add_row(
    rows: &mut Vec<WaitingRow>,
    kind: WaitingKind,
    reference: &str,
    holds: &[&str],
    why: &str,
    now: &str,
) {
    let holds: Vec<String> = holds.iter().map(|item| (*item).to_owned()).collect();
    let given = 0;
    let _ = super::waiting::add(rows, kind, reference, &holds, why, now, given);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::Step;

    fn table() -> StateTable {
        let mut skill = Step::new("rel", StepKind::Skill, None);
        skill.state = StepState::Doing;
        skill.note = "skill: release".to_owned();
        let mut later = Step::new("9", StepKind::Issue, Some("o/app#9"));
        later.blocked_by = vec!["rel".to_owned()];
        StateTable {
            steps: vec![skill, later],
        }
    }

    const FINISHED: &str = "step: rel\nfinished: yes\nmerged: o/lib#1\nwaiting: o/app#2\nstopped: none\nissues: o/app#30\n";

    #[test]
    fn a_finished_skill_records_prs_waits_and_person_steps() {
        let handback = parse(FINISHED, "rel").expect("valid");
        let mut table = table();
        let mut lists = RunLists {
            running: vec!["rel".to_owned()],
            ..RunLists::default()
        };
        let mut waiting = Vec::new();
        let next =
            record(&mut table, &mut lists, &mut waiting, &[], &handback, "t").expect("record");
        assert_eq!(next, "next wait");
        assert_eq!(table.get("rel").expect("rel").mr, ["o/lib#1", "o/app#2"]);
        assert_eq!(table.get("rel").expect("rel").state, StepState::Merged);
        assert_eq!(table.steps[0].name, "p30");
        assert_eq!(waiting.len(), 2);
        assert_eq!(waiting[0].holds, ["rel", "9"]);
        assert_eq!(waiting[1].reference, "p30");
        assert_eq!(lists.running.len(), 0);
    }

    #[test]
    fn stopped_unfinished_and_moved() {
        let mut table = table();
        let mut lists = RunLists::default();
        let mut waiting = Vec::new();
        let stopped = parse(
            &FINISHED.replace("stopped: none", "stopped: tag push"),
            "rel",
        )
        .expect("valid");
        let moved = vec![MovedRow {
            issue: "o/app#30".to_owned(),
            to: None,
        }];
        let next =
            record(&mut table, &mut lists, &mut waiting, &moved, &stopped, "t").expect("record");
        assert_eq!(next, "next stopped");
        assert_eq!(waiting[0].reference, "q1");
        assert_eq!(table.steps.len(), 2, "a moved issue adds no step");
        let unfinished =
            parse("step: rel\nfinished: no\nwaiting for: lane 3\n", "rel").expect("valid");
        assert_eq!(
            record(&mut table, &mut lists, &mut waiting, &[], &unfinished, "t").as_deref(),
            Ok("next finish")
        );
        let done = parse(
            &FINISHED
                .replace("waiting: o/app#2", "waiting: none")
                .replace("issues: o/app#30", "issues: none"),
            "rel",
        )
        .expect("valid");
        let mut table = self::table();
        assert_eq!(
            record(&mut table, &mut lists, &mut waiting, &[], &done, "t").as_deref(),
            Ok("next close")
        );
        assert!(
            record(
                &mut table,
                &mut lists,
                &mut waiting,
                &[],
                &parse(&FINISHED.replace("rel", "9"), "9").expect("p"),
                "t"
            )
            .is_err()
        );
    }

    #[test]
    fn malformed_hand_backs_are_refused() {
        for text in [
            "step: rel\n",
            "step: other\nfinished: no\nwaiting for: x\n",
            "step: rel\nfinished: maybe\n",
            "step: rel\nfinished: no\n",
            "step: rel\nfinished: yes\nmerged: none\n",
            "step: rel\nstep: rel\n",
            "step: rel\ncolor: x\n",
            "nonsense\n",
            &FINISHED.replace("o/lib#1", "nope"),
            &FINISHED.replace("o/app#30", "nope"),
        ] {
            assert!(parse(text, "rel").is_err(), "{text}");
        }
    }
}
