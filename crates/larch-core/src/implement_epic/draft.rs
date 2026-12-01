//! Plan drafting (section 6): validate the driver's draft state table.
//!
//! Faults refuse the draft; warnings accept it but ask the driver to read the
//! issue and split the step, or say why it holds.

use super::table::{StateTable, StepKind, project_of};
use std::collections::BTreeSet;

/// Whether the plan text declares no skill steps: a `Skill steps: none` line,
/// in any case, possibly bold or a list item.
#[must_use]
pub fn declares_no_skill_steps(plan: &str) -> bool {
    plan.lines().any(|line| {
        let line = line
            .trim()
            .trim_start_matches(['-', '*', '+', ' '])
            .replace("**", "")
            .replace("__", "")
            .to_ascii_lowercase();
        let line = line.trim();
        line == "skill steps: none" || line == "skill steps: none."
    })
}

/// The draft's verdict.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DraftCheck {
    pub faults: Vec<String>,
    pub warnings: Vec<String>,
}

/// Every issue or PR reference in free text.
#[must_use]
pub fn references_in(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '`'))
        .map(|word| word.trim_end_matches(['.', ':']))
        .filter(|word| super::table::is_change_ref(word))
        .map(str::to_owned)
        .collect()
}

/// Validate a draft. `chore_issues` are the epic's children marked as chores.
#[must_use]
pub fn check(
    table: &StateTable,
    chore_issues: &BTreeSet<String>,
    no_skill_steps: bool,
    has_state_block: bool,
) -> DraftCheck {
    let mut check = DraftCheck::default();
    if has_state_block {
        check
            .faults
            .push("the epic already has a state block".to_owned());
    }
    if let Err(fault) = table.validate() {
        check.faults.push(fault);
    }
    let repos: BTreeSet<&str> = table
        .steps
        .iter()
        .filter_map(|step| step.issue.as_deref().and_then(project_of))
        .collect();
    for step in &table.steps {
        let name = &step.name;
        let on_chore = step
            .issue
            .as_ref()
            .is_some_and(|issue| chore_issues.contains(issue));
        match (step.kind, on_chore) {
            (StepKind::Chore, false) => check
                .faults
                .push(format!("chore step `{name}` is on an unmarked issue")),
            (kind, true) if kind != StepKind::Chore => {
                check.faults.push(format!(
                    "step `{name}` is no chore but its issue is marked one"
                ));
            }
            _ => {}
        }
        if no_skill_steps && step.kind == StepKind::Skill {
            check.faults.push(format!(
                "skill step `{name}` in a run marked as having none"
            ));
        }
        let own = step.issue.as_deref().and_then(project_of);
        if step.kind == StepKind::Issue
            && let Some(own) = own
            && let Some(pr) = step.mr.iter().find(|pr| project_of(pr) != Some(own))
        {
            check.warnings.push(format!(
                "step `{name}`: {pr} is in another repo than its issue"
            ));
        }
        let named = references_in(&step.note);
        if let Some(other) = named
            .iter()
            .find(|item| own.is_some() && project_of(item) != own)
        {
            check.warnings.push(format!(
                "step `{name}`: the note names {other} of another repo"
            ));
        }
        let named_repos = repos
            .iter()
            .filter(|repo| {
                step.note.contains(&format!("{repo}#"))
                    || step.note.contains(&format!("{repo}!"))
                    || mentions(&step.note, repo)
            })
            .count();
        if named_repos >= 2 {
            check.warnings.push(format!(
                "step `{name}`: the note names {named_repos} of the table's repos"
            ));
        }
    }
    check
}

fn mentions(note: &str, repo: &str) -> bool {
    note.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '`'))
        .any(|word| word.trim_end_matches(['.', ':']) == repo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::Step;

    fn step(name: &str, kind: StepKind, issue: &str) -> Step {
        Step::new(name, kind, Some(issue))
    }

    #[test]
    fn skill_steps_none_reads_in_any_form() {
        for line in [
            "Skill steps: none",
            "**Skill steps: none**",
            "- skill STEPS: None",
            "* __Skill steps: none__.",
        ] {
            assert!(
                declares_no_skill_steps(&format!("Plan\n{line}\n")),
                "{line}"
            );
        }
        assert!(!declares_no_skill_steps("Skill steps: release"));
    }

    #[test]
    fn faults_refuse_the_draft() {
        let chores: BTreeSet<String> = ["o/r#5".to_owned()].into();
        let mut table = StateTable {
            steps: vec![
                step("1", StepKind::Issue, "o/r#1"),
                step("2", StepKind::Chore, "o/r#2"),
                step("3", StepKind::Issue, "o/r#5"),
                step("4", StepKind::Skill, "o/r#6"),
            ],
        };
        table.steps[0].blocked_by = vec!["9".to_owned()];
        let verdict = check(&table, &chores, true, true);
        assert_eq!(verdict.faults.len(), 5, "{verdict:?}");
        let clean = StateTable {
            steps: vec![
                step("1", StepKind::Issue, "o/r#1"),
                step("c", StepKind::Chore, "o/r#5"),
            ],
        };
        assert_eq!(check(&clean, &chores, false, false), DraftCheck::default());
    }

    #[test]
    fn cross_repo_steps_warn() {
        let mut table = StateTable {
            steps: vec![
                step("1", StepKind::Issue, "o/r#1"),
                step("2", StepKind::Issue, "o/s#2"),
            ],
        };
        table.steps[0].mr = vec!["o/s#7".to_owned()];
        table.steps[1].note = "also fix o/r#9 in o/r and o/s".to_owned();
        let verdict = check(&table, &BTreeSet::new(), false, false);
        assert_eq!(verdict.faults.len(), 0);
        assert_eq!(verdict.warnings.len(), 3, "{verdict:?}");
        assert_eq!(references_in("see o/r#9, g/p!3."), ["o/r#9", "g/p!3"]);
    }
}
