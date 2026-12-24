//! What a run finds (section 3, What a run finds): filed issues and anomalies.
//!
//! Filed issues become steps at once, and anomalies are logged as `A<n>.`
//! entries. Under protocol 2 a filing also says what it is against, takes
//! labels, blockers, a merge order and a step name, and its found row
//! records the date.

use super::is_token;
use super::ops::add_step;
use super::table::{FoundRow, StateTable, Step, StepKind, reference_parts, reference_step};
use super::waiting::person_holds;
use std::collections::BTreeSet;

/// What `--against` says for a filing against no merged step: a bug of none,
/// work the run left, a part of a split, or what was there before the run.
pub const AGAINST_NONE: &str = "none";

/// The kind of a filed issue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FoundKind {
    /// A bug: an `issue` step named `b<n>`, labeled `bug`.
    Bug,
    /// Work left undone or a finding left for later: an `issue` step `w<n>`.
    Work,
    /// Only a person can act: a `person` step `p<n>` on the waiting list.
    Person,
}

impl FoundKind {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "bug" => Some(Self::Bug),
            "work" => Some(Self::Work),
            "person" => Some(Self::Person),
            _ => None,
        }
    }

    const fn letter(self) -> char {
        match self {
            Self::Bug => 'b',
            Self::Work => 'w',
            Self::Person => 'p',
        }
    }
}

/// The step of `holds` that a person step blocked by `blocked_by` waits for.
///
/// It is named there, or waited for in turn by what is: with that step held
/// until the person step ends, neither could go on. A freed item keeps
/// nothing waiting.
#[must_use]
pub fn held_blocker(table: &StateTable, blocked_by: &[String], holds: &[String]) -> Option<String> {
    let mut queue: Vec<&str> = blocked_by.iter().map(String::as_str).collect();
    let mut seen = BTreeSet::new();
    while let Some(item) = queue.pop() {
        if table.freed(item) || !seen.insert(item) {
            continue;
        }
        let (name, agreed) = reference_step(item);
        if holds.iter().any(|held| held == name) {
            return Some(name.to_owned());
        }
        let Some(step) = table.get(name) else {
            continue;
        };
        queue.extend(step.blocked_by.iter().map(String::as_str));
        if !agreed {
            queue.extend(step.merge_after.iter().map(String::as_str));
        }
        let holders = table.steps.iter().filter(|person| {
            person.kind == StepKind::Person
                && !person.state.is_finished()
                && person_holds(&person.note).is_some_and(|held| held.contains(&name))
        });
        queue.extend(holders.map(|person| person.name.as_str()));
    }
    None
}

/// The step name for a filed issue: `b<n>`, `w<n>`, or `p<n>`, with `-2`,
/// `-3`, ... on a clash.
///
/// # Errors
/// Refuses an issue reference without a number.
pub fn step_name(kind: FoundKind, issue: &str, table: &StateTable) -> Result<String, String> {
    let (_, number) =
        reference_parts(issue, '#').ok_or_else(|| format!("`{issue}` is no issue"))?;
    free_name(&format!("{}{number}", kind.letter()), table)
}

/// `base`, or `base-2`, `base-3`, ... when it clashes with a step.
fn free_name(base: &str, table: &StateTable) -> Result<String, String> {
    if table.get(base).is_none() {
        return Ok(base.to_owned());
    }
    (2_u32..=10_000)
        .map(|suffix| format!("{base}-{suffix}"))
        .find(|name| table.get(name).is_none())
        .ok_or_else(|| "no free step name".to_owned())
}

/// The step a filed issue becomes. It is inserted first by the caller.
///
/// # Errors
/// As [`step_name`].
pub fn found_step(kind: FoundKind, issue: &str, table: &StateTable) -> Result<Step, String> {
    let name = step_name(kind, issue, table)?;
    let step_kind = if kind == FoundKind::Person {
        StepKind::Person
    } else {
        StepKind::Issue
    };
    Ok(Step::new(&name, step_kind, Some(issue)))
}

/// What a protocol-2 filing adds to the table besides its issue.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NewStep {
    /// `--name`; `None` names it `b<n>`, `w<n>` or `p<n>`.
    pub name: Option<String>,
    pub blocked_by: Vec<String>,
    pub merge_after: Vec<String>,
}

/// Refuse a value that would break a table cell or an output line: a tab,
/// a `|` or a line break.
///
/// # Errors
/// Names the option.
pub fn check_cell(option: &str, text: &str) -> Result<(), String> {
    if text.contains(['\t', '|', '\n', '\r']) {
        return Err(format!("`--{option}` holds a tab, a `|` or a line break"));
    }
    Ok(())
}

/// Check `--against`: required, and `none` or a step of the table.
///
/// # Errors
/// Refuses a missing or malformed value, or a step the table lacks.
pub fn check_against(against: Option<&str>, table: &StateTable) -> Result<String, String> {
    let against = against.ok_or(
        "`--against` is required under protocol 2: the merged step this is a bug of, or `none`",
    )?;
    if against == AGAINST_NONE {
        return Ok(against.to_owned());
    }
    if !is_token(against) {
        return Err(format!(
            "`--against` `{against}` is neither `none` nor a step name"
        ));
    }
    if table.get(against).is_none() {
        return Err(format!("`--against` names `{against}`, which is no step"));
    }
    Ok(against.to_owned())
}

/// Check the new step before anything is filed.
///
/// Each `--blocked-by` and `--merge-after` item, `:agreed` removed, is a
/// step; a `--name` is a step name; and the table takes the step first, as
/// every change is checked. A `--name` that is already a step is the
/// caller's to judge (a retry).
///
/// # Errors
/// Names the first fault.
pub fn check_new_step(kind: FoundKind, new: &NewStep, table: &StateTable) -> Result<(), String> {
    for (option, items) in [
        ("blocked-by", &new.blocked_by),
        ("merge-after", &new.merge_after),
    ] {
        for item in items {
            if table.get(reference_step(item).0).is_none() {
                return Err(format!("`--{option}` names `{item}`, which is no step"));
            }
        }
    }
    let name = match &new.name {
        Some(name) if !is_token(name) => {
            return Err(format!("`--name` `{name}` is no step name"));
        }
        Some(name) if table.get(name).is_some() => return Ok(()),
        Some(name) => name.clone(),
        None => free_name("new", table)?,
    };
    add_step(&mut table.clone(), new_step(kind, None, &name, new), true)
}

/// The step a protocol-2 filing of `issue` adds, named `name`, todo.
#[must_use]
pub fn new_step(kind: FoundKind, issue: Option<&str>, name: &str, new: &NewStep) -> Step {
    let step_kind = if kind == FoundKind::Person {
        StepKind::Person
    } else {
        StepKind::Issue
    };
    let mut step = Step::new(name, step_kind, issue);
    step.blocked_by.clone_from(&new.blocked_by);
    step.merge_after.clone_from(&new.merge_after);
    step
}

/// The labels of a new issue: `bug` once for a bug, then `given` in order.
#[must_use]
pub fn labels_for(kind: FoundKind, given: &[String]) -> Vec<String> {
    let mut labels = Vec::new();
    if kind == FoundKind::Bug {
        labels.push("bug".to_owned());
    }
    for label in given {
        if !labels.contains(label) {
            labels.push(label.clone());
        }
    }
    labels
}

/// The found row of a protocol-2 filing on `date` (`YYYY-MM-DD`), its
/// `adopt` at `-`.
#[must_use]
pub fn filed_row(issue: &str, found_in: &str, against: &str, date: &str) -> FoundRow {
    let mut row = FoundRow::new(issue, found_in, Some(against));
    row.filed = Some(date.to_owned());
    row
}

/// The next anomaly number in an `anomalies.md`.
#[must_use]
pub fn next_anomaly(text: &str) -> u32 {
    text.lines()
        .filter_map(|line| {
            line.strip_prefix('A')?
                .split_once('.')?
                .0
                .parse::<u32>()
                .ok()
        })
        .max()
        .map_or(1, |largest| largest + 1)
}

/// One anomaly entry: what, where, what was done instead, and how it was filed.
#[must_use]
pub fn anomaly_entry(number: u32, what: &str, place: &str, instead: &str, filed: &str) -> String {
    let one = super::table::one_line;
    format!(
        "A{number}. {}\nWhere: {}\nInstead: {}\nFiled as: {}\n",
        one(what),
        one(place),
        one(instead),
        one(filed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_clash_into_suffixes() {
        let mut table = StateTable::default();
        assert_eq!(
            step_name(FoundKind::Bug, "o/r#42", &table).as_deref(),
            Ok("b42")
        );
        table.steps.push(Step::new("b42", StepKind::Issue, None));
        table.steps.push(Step::new("b42-2", StepKind::Issue, None));
        assert_eq!(
            step_name(FoundKind::Bug, "o/s#42", &table).as_deref(),
            Ok("b42-3")
        );
        let person = found_step(FoundKind::Person, "o/r#7", &table).expect("step");
        assert_eq!(
            (person.name.as_str(), person.kind),
            ("p7", StepKind::Person)
        );
        let work = found_step(FoundKind::Work, "o/r#8", &table).expect("step");
        assert_eq!((work.name.as_str(), work.kind), ("w8", StepKind::Issue));
        assert!(step_name(FoundKind::Work, "nope", &table).is_err());
        assert_eq!(FoundKind::parse("bug"), Some(FoundKind::Bug));
        assert_eq!(FoundKind::parse("x"), None);
    }

    fn two(steps: &[&str]) -> StateTable {
        let mut table = StateTable::new(
            steps
                .iter()
                .map(|name| Step::new(name, StepKind::Issue, None))
                .collect(),
        );
        table.protocol = 2;
        table
    }

    #[test]
    fn protocol_two_checks_its_arguments() {
        let table = two(&["s1", "s2", "new"]);
        assert!(check_cell("title", "A leak").is_ok());
        for bad in ["a\tb", "a|b", "a\nb", "a\rb"] {
            assert_eq!(
                check_cell("title", bad),
                Err("`--title` holds a tab, a `|` or a line break".to_owned())
            );
        }
        assert!(check_against(None, &table).is_err());
        assert_eq!(check_against(Some("none"), &table).as_deref(), Ok("none"));
        assert_eq!(check_against(Some("s1"), &table).as_deref(), Ok("s1"));
        assert_eq!(
            check_against(Some("s9"), &table),
            Err("`--against` names `s9`, which is no step".to_owned())
        );
        assert!(check_against(Some(""), &table).is_err());

        let new = |name: Option<&str>, blocked: &[&str], after: &[&str]| NewStep {
            name: name.map(str::to_owned),
            blocked_by: blocked.iter().map(|item| (*item).to_owned()).collect(),
            merge_after: after.iter().map(|item| (*item).to_owned()).collect(),
        };
        assert!(
            check_new_step(FoundKind::Bug, &new(None, &["s1"], &["s2:agreed"]), &table).is_ok()
        );
        assert!(check_new_step(FoundKind::Bug, &new(Some("x"), &[], &[]), &table).is_ok());
        // A name that is a step is the caller's to judge as a retry.
        assert!(check_new_step(FoundKind::Bug, &new(Some("s1"), &[], &[]), &table).is_ok());
        assert_eq!(
            check_new_step(FoundKind::Bug, &new(Some("a b"), &[], &[]), &table),
            Err("`--name` `a b` is no step name".to_owned())
        );
        assert_eq!(
            check_new_step(FoundKind::Bug, &new(None, &["s9:agreed"], &[]), &table),
            Err("`--blocked-by` names `s9:agreed`, which is no step".to_owned())
        );
        // The placeholder name clashes into a suffix, as found names do.
        assert_eq!(
            check_new_step(FoundKind::Work, &new(None, &["s1", "s1:agreed"], &[]), &table),
            Err("step `new-2` is blocked by both `s1` and `s1:agreed`; the plain one already implies the other".to_owned())
        );

        assert_eq!(labels_for(FoundKind::Bug, &[]), ["bug"]);
        assert_eq!(
            labels_for(
                FoundKind::Bug,
                &["sec".to_owned(), "bug".to_owned(), "ui".to_owned()]
            ),
            ["bug", "sec", "ui"]
        );
        assert_eq!(labels_for(FoundKind::Work, &["ui".to_owned()]), ["ui"]);

        let step = new_step(
            FoundKind::Person,
            Some("o/r#9"),
            "p9",
            &new(None, &["s1"], &["s2:agreed"]),
        );
        assert_eq!(
            (step.kind, step.blocked_by.as_slice()),
            (StepKind::Person, ["s1".to_owned()].as_slice())
        );
        let row = filed_row("o/r#9", "-", "none", "2026-12-15");
        assert_eq!(
            (
                row.found_in.as_str(),
                row.against.as_deref(),
                row.filed.as_deref(),
                row.child_limit
            ),
            ("-", Some("none"), Some("2026-12-15"), false)
        );
    }

    #[test]
    fn anomalies_number_in_order() {
        assert_eq!(next_anomaly(""), 1);
        let entry = anomaly_entry(
            1,
            "helper\tfailed",
            "checkpoint",
            "retried",
            "- no SKILL_BUGS_REPO",
        );
        assert!(entry.starts_with("A1. helper failed\n"));
        assert!(entry.ends_with("Filed as: - no SKILL_BUGS_REPO\n"));
        assert_eq!(next_anomaly(&format!("{entry}\nA7. x\n")), 8);
    }
}
