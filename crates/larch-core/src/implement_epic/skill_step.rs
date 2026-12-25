//! Skill steps (section 3, Skill steps): one agent runs a named skill end to end and
//! hands back what it merged, what waits, what stopped, and what it filed.

use super::found::{FoundKind, found_step};
use super::ops::{RunLists, add_step, remove};
use super::reports::{FollowUp, cell, follow_ups_cell, parse_follow_ups};
use super::table::{
    MovedRow, StateTable, StepKind, StepState, WaitingKind, WaitingRow, project_of,
};

/// Version 58's hand-back keys.
const KEYS_1: [&str; 7] = [
    "step",
    "finished",
    "merged",
    "waiting",
    "stopped",
    "issues",
    "waiting for",
];
/// The optional keys protocol 2 adds.
const KEYS_2: [&str; 2] = ["targets", "follow-ups"];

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
    /// Protocol 2: the number of targets, when given.
    pub targets: Option<u32>,
    /// Protocol 2: the issues filed and why, when given (`none` is empty).
    pub follow_ups: Option<Vec<FollowUp>>,
    /// The keys the hand-back gave.
    pub given: Vec<String>,
}

impl SkillHandback {
    /// The word a record line and an `ahead` line have for it.
    #[must_use]
    pub const fn verdict(&self) -> &'static str {
        if self.finished {
            "finished"
        } else {
            "unfinished"
        }
    }

    /// The hand-back's row of the `### skill steps` hand-back table:
    /// `step agent finished targets merged waiting stopped issues
    /// waiting_for follow_ups`, a key not given as `-`.
    #[must_use]
    pub fn row(&self, agent: &str) -> Vec<String> {
        let list = |key: &str, items: &[String]| {
            if !self.given.iter().any(|given| given == key) {
                "-".to_owned()
            } else if items.is_empty() {
                "none".to_owned()
            } else {
                cell(&items.join(","))
            }
        };
        vec![
            cell(&self.step),
            cell(agent),
            if self.finished { "yes" } else { "no" }.to_owned(),
            self.targets
                .map_or_else(|| "-".to_owned(), |n| n.to_string()),
            list("merged", &self.merged),
            list("waiting", &self.waiting),
            list("stopped", &self.stopped),
            list("issues", &self.issues),
            cell(self.waiting_for.as_deref().unwrap_or("-")),
            self.follow_ups
                .as_deref()
                .map_or_else(|| "-".to_owned(), follow_ups_cell),
        ]
    }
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

/// Parse a skill-step hand-back for `step` by protocol 1's rules.
///
/// # Errors
/// As [`parse_for`].
pub fn parse(text: &str, step: &str) -> Result<SkillHandback, String> {
    parse_for(text, step, 1)
}

/// Parse a skill-step hand-back for `step` under `protocol`.
///
/// Protocol 2 also takes the optional `targets: <n>` and
/// `follow-ups: <issue>=<kind>[,...] | none`; protocol 1 refuses them as
/// unknown keys, as version 58 did.
///
/// # Errors
/// Names a missing, duplicate, unknown, or malformed key.
pub fn parse_for(text: &str, step: &str, protocol: u8) -> Result<SkillHandback, String> {
    let mut fields = std::collections::BTreeMap::new();
    for (key, value) in super::handback::key_value_lines(text)? {
        if !(KEYS_1.contains(&key) || (protocol == 2 && KEYS_2.contains(&key))) {
            return Err(format!("unknown key `{key}`"));
        }
        if fields.insert(key.to_owned(), value.to_owned()).is_some() {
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
        targets: get("targets")
            .map(|value| {
                value
                    .parse::<u32>()
                    .map_err(|_| format!("`targets` is not a whole number: `{value}`"))
            })
            .transpose()?,
        follow_ups: get("follow-ups").map(parse_follow_ups).transpose()?,
        given: fields.keys().cloned().collect(),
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

/// Record a skill hand-back by protocol 1's rules, taking its word for what
/// merged. Returns the `next` line.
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
    record_with(table, (lists, waiting), moved, handback, None, now)
}

/// Record a skill hand-back by protocol 2's rules. Returns the `next` line.
///
/// `states` holds the state the forge gave for each PR of `merged` then
/// `waiting` (`merged`, `open`, `closed`, or `-` for one that could not be
/// read). The step's `head` takes them; each PR `open` or `-` gets an approval row; `next` is `wait` while
/// any is, and `close` once every PR is merged or closed. A step that waits
/// stays `doing`, so the scheduler frees each project as its PRs merge.
///
/// # Errors
/// Refuses a step that is no skill step, states that do not match the PRs,
/// or a change that breaks the table.
pub fn record_read(
    table: &mut StateTable,
    lists: &mut RunLists,
    waiting: &mut Vec<WaitingRow>,
    moved: &[MovedRow],
    handback: &SkillHandback,
    states: &[String],
    now: &str,
) -> Result<String, String> {
    record_with(table, (lists, waiting), moved, handback, Some(states), now)
}

fn record_with(
    table: &mut StateTable,
    (lists, waiting): (&mut RunLists, &mut Vec<WaitingRow>),
    moved: &[MovedRow],
    handback: &SkillHandback,
    states: Option<&[String]>,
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
    let open: Vec<String> = match states {
        None => {
            step.head.clear();
            handback.waiting.clone()
        }
        Some(states) => {
            if states.len() != step.mr.len() {
                return Err(format!("{} states for {} PRs", states.len(), step.mr.len()));
            }
            step.head = states.to_vec();
            step.mr
                .iter()
                .zip(states)
                .filter(|(_, state)| *state == "open" || *state == "-")
                .map(|(pr, _)| pr.clone())
                .collect()
        }
    };
    let next = if handback.stopped.is_empty() {
        if open.is_empty() {
            step.state = StepState::Merged;
            "close"
        } else {
            if states.is_none() {
                step.state = StepState::Merged;
            }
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
    for pr in &open {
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
        StateTable::new(vec![skill, later])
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

    #[test]
    fn protocol_two_takes_the_optional_fields_and_protocol_one_refuses_them() {
        let with = format!(
            "{FINISHED}targets: 3\nfollow-ups: o/app#30=release-note,o/lib#31=flaky-test\n"
        );
        let handback = parse_for(&with, "rel", 2).expect("valid");
        assert_eq!(handback.targets, Some(3));
        let follow_ups = handback.follow_ups.as_deref().expect("given");
        assert_eq!(follow_ups.len(), 2);
        assert_eq!(follow_ups[1].to_string(), "o/lib#31=flaky-test");
        assert_eq!(
            handback.row("rel skill 2"),
            [
                "rel",
                "rel skill 2",
                "yes",
                "3",
                "o/lib#1",
                "o/app#2",
                "none",
                "o/app#30",
                "-",
                "o/app#30=release-note,o/lib#31=flaky-test"
            ]
        );
        let none = parse_for(&format!("{FINISHED}follow-ups: none\n"), "rel", 2).expect("none");
        assert_eq!(none.follow_ups, Some(Vec::new()));
        let plain = parse_for(FINISHED, "rel", 2).expect("no optional field");
        assert_eq!((plain.targets, plain.follow_ups.clone()), (None, None));
        assert_eq!(plain.row("rel skill")[3], "-");
        assert_eq!(plain.row("rel skill")[9], "-");
        let unfinished = parse_for("step: rel\nfinished: no\nwaiting for: lane | 3\n", "rel", 2)
            .expect("unfinished");
        assert_eq!(
            unfinished.row("rel skill"),
            [
                "rel",
                "rel skill",
                "no",
                "-",
                "-",
                "-",
                "-",
                "-",
                "lane / 3",
                "-"
            ]
        );
        for bad in [
            "follow-ups: o/app#30\n",
            "follow-ups: o/app#30=Release\n",
            "follow-ups: nope=fix\n",
            "follow-ups: o/app#30=fix,\n",
            "follow-ups: \n",
            "targets: three\n",
            "targets: -1\n",
            "color: x\n",
        ] {
            assert!(
                parse_for(&format!("{FINISHED}{bad}"), "rel", 2).is_err(),
                "{bad}"
            );
        }
        for key in ["targets: 3\n", "follow-ups: none\n"] {
            assert_eq!(
                parse(&format!("{FINISHED}{key}"), "rel"),
                Err(format!(
                    "unknown key `{}`",
                    key.split(':').next().unwrap_or_default()
                ))
            );
        }
    }

    fn states(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn protocol_two_takes_the_forges_states() {
        // The hand-back calls o/lib#1 merged, but the forge has it open.
        let handback = parse_for(FINISHED, "rel", 2).expect("valid");
        let mut table = table();
        table.protocol = 2;
        let mut lists = RunLists::default();
        let mut waiting = Vec::new();
        let next = record_read(
            &mut table,
            &mut lists,
            &mut waiting,
            &[],
            &handback,
            &states(&["open", "merged"]),
            "t",
        )
        .expect("record");
        assert_eq!(next, "next wait");
        let rel = table.get("rel").expect("rel");
        assert_eq!(rel.mr, ["o/lib#1", "o/app#2"]);
        assert_eq!(rel.head, ["open", "merged"]);
        assert_eq!(
            rel.state,
            StepState::Doing,
            "it frees each project as it merges"
        );
        let approvals: Vec<&str> = waiting
            .iter()
            .filter(|row| row.kind == WaitingKind::Approval)
            .map(|row| row.reference.as_str())
            .collect();
        assert_eq!(approvals, ["o/lib#1"]);

        // Every PR merged or closed: close.
        let mut table = self::table();
        table.protocol = 2;
        let mut waiting = Vec::new();
        let next = record_read(
            &mut table,
            &mut lists,
            &mut waiting,
            &[],
            &handback,
            &states(&["merged", "closed"]),
            "t",
        )
        .expect("record");
        assert_eq!(next, "next close");
        assert_eq!(table.get("rel").expect("rel").state, StepState::Merged);
        assert!(waiting.iter().all(|row| row.kind != WaitingKind::Approval));

        // A PR that could not be read is open.
        let mut table = self::table();
        table.protocol = 2;
        let mut waiting = Vec::new();
        let next = record_read(
            &mut table,
            &mut lists,
            &mut waiting,
            &[],
            &handback,
            &states(&["merged", "-"]),
            "t",
        )
        .expect("record");
        assert_eq!(next, "next wait");
        assert_eq!(table.get("rel").expect("rel").head, ["merged", "-"]);
        assert_eq!(waiting[0].reference, "o/app#2");
        assert_eq!(waiting[0].holds, ["rel", "9"]);

        // Stopped and finish are unchanged; the states must match the PRs.
        let stopped =
            parse_for(&FINISHED.replace("stopped: none", "stopped: x"), "rel", 2).expect("p");
        let mut table = self::table();
        table.protocol = 2;
        assert_eq!(
            record_read(
                &mut table,
                &mut lists,
                &mut Vec::new(),
                &[],
                &stopped,
                &states(&["merged", "merged"]),
                "t"
            )
            .as_deref(),
            Ok("next stopped")
        );
        assert!(
            record_read(
                &mut table,
                &mut lists,
                &mut Vec::new(),
                &[],
                &handback,
                &states(&["merged"]),
                "t"
            )
            .is_err()
        );
    }
}
