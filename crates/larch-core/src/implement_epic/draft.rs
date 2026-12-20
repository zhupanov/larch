//! Plan drafting (section 3, Plan drafting): validate the driver's draft state table.
//!
//! Faults refuse the draft; warnings accept it but ask the driver to read the
//! issue and split the step, or say why it holds.

use super::scheduler::paced_project;
use super::table::{StateTable, StepKind, StepState, project_of};
use std::collections::{BTreeMap, BTreeSet};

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
///
/// Under protocol 2 a done or dropped step is exempt from the chore faults:
/// an epic worked by hand may have finished it under another kind.
#[must_use]
pub fn check(
    table: &StateTable,
    chore_issues: &BTreeSet<String>,
    no_skill_steps: bool,
    has_state_block: bool,
    protocol: u8,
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
        let exempt = protocol == 2 && step.state.is_finished();
        match (step.kind, on_chore) {
            _ if exempt => {}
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

/// The run-directory file of the epic's `Parallel:` lines (protocol 2,
/// #9163): `start-run` and `draft` write it, and `next` reads it.
pub const PARALLEL_TSV: &str = "parallel.tsv";

/// One `Parallel:` line of the epic's body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParallelLine {
    /// At most `n` of `project`'s steps under way at once.
    Cap { project: String, n: usize },
    /// A line that opens with the label but holds no project and number, as
    /// written, trimmed.
    Malformed(String),
}

/// The `Parallel:` line `line` is, or `None` when it does not open with the
/// label.
#[must_use]
pub fn parallel_line(line: &str) -> Option<ParallelLine> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let (paired, pending, rest) = parallel_label(line)?;
    let cap = if paired {
        parallel_value(rest, pending)
    } else {
        None
    };
    Some(cap.map_or_else(
        || ParallelLine::Malformed(line.trim().to_owned()),
        |(project, n)| ParallelLine::Cap { project, n },
    ))
}

/// Every `Parallel:` line of `body`, in order.
#[must_use]
pub fn parallel_lines(body: &str) -> Vec<ParallelLine> {
    body.lines().filter_map(parallel_line).collect()
}

/// After the label: whether every `**` of the label pairs, whether a `**`
/// opened before the word still waits for its close at the line's end, and
/// the rest of the line.
fn parallel_label(line: &str) -> Option<(bool, bool, &str)> {
    let text = line.trim_start_matches([' ', '\t']);
    let text = match text.as_bytes() {
        [b'-' | b'*' | b'+', next, ..] if next.is_ascii_whitespace() => text[1..].trim_start(),
        _ => text,
    };
    let (opened, text) = text
        .strip_prefix("**")
        .map_or((false, text), |rest| (true, rest));
    if !text.get(..8)?.eq_ignore_ascii_case("parallel") {
        return None;
    }
    let text = &text[8..];
    let (closed, rest) = if let Some(rest) = text.strip_prefix(":**") {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix("**:") {
        (true, rest)
    } else {
        (false, text.strip_prefix(':')?)
    };
    Some((opened || !closed, opened && !closed, rest))
}

/// The project and number after the label. `pending` says a `**` opened
/// before the label closes at the line's end.
fn parallel_value(rest: &str, pending: bool) -> Option<(String, usize)> {
    let mut value = rest.trim();
    let mut took_dot = false;
    let wrapped = pending || value.starts_with("**");
    if wrapped {
        if !pending {
            value = &value[2..];
        }
        (value, took_dot) = close_bold(value)?;
    }
    let value = value.trim();
    let value = if took_dot {
        value
    } else {
        value.strip_suffix('.').unwrap_or(value)
    };
    let mut words = value.split_whitespace();
    let (Some(project), Some(n), None) = (words.next(), words.next(), words.next()) else {
        return None;
    };
    let project = project
        .strip_prefix('`')
        .and_then(|inner| inner.strip_suffix('`'))
        .unwrap_or(project);
    if !is_project_path(project) || !is_count(n) {
        return None;
    }
    Some((project.to_owned(), n.parse().unwrap_or(usize::MAX)))
}

/// `value` without its closing `**` and the one `.` just before or after it,
/// and whether a `.` was taken.
fn close_bold(value: &str) -> Option<(&str, bool)> {
    if let Some(inner) = value.strip_suffix("**.") {
        return Some((inner, true));
    }
    let inner = value.strip_suffix("**")?;
    Some(
        inner
            .strip_suffix('.')
            .map_or((inner, false), |inner| (inner, true)),
    )
}

/// `^[A-Za-z0-9][A-Za-z0-9._-]*(/[A-Za-z0-9._-]+)+$`.
fn is_project_path(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut parts = text.split('/');
    let first = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    first.starts_with(|c: char| c.is_ascii_alphanumeric())
        && first.chars().all(allowed)
        && !rest.is_empty()
        && rest
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(allowed))
}

/// `^[1-9][0-9]*$`.
fn is_count(text: &str) -> bool {
    text.starts_with(|c: char| matches!(c, '1'..='9')) && text.chars().all(|c| c.is_ascii_digit())
}

/// The fault, or mid-run warning, of a malformed `Parallel:` line.
#[must_use]
pub fn malformed_parallel(line: &str) -> String {
    format!(
        "\"{line}\" is no line Parallel: <project> <n>, a project's path and a number of its steps under way at once, 1 or more"
    )
}

/// The fault, or mid-run warning, of a project given on two lines.
#[must_use]
pub fn parallel_twice(project: &str) -> String {
    format!("{project} given twice")
}

/// Check the epic's `Parallel:` lines against the draft (protocol 2).
///
/// A malformed line and a project given twice are faults. A project no issue
/// or reformat step of the draft is in (dropped steps don't count) is a
/// warning.
#[must_use]
pub fn check_parallel(body: &str, table: &StateTable) -> DraftCheck {
    let mut check = DraftCheck::default();
    let projects: BTreeSet<&str> = table
        .steps
        .iter()
        .filter(|step| step.state != StepState::Dropped)
        .filter_map(paced_project)
        .collect();
    let mut seen = BTreeSet::new();
    let mut twice = BTreeSet::new();
    for line in parallel_lines(body) {
        match line {
            ParallelLine::Malformed(text) => check.faults.push(malformed_parallel(&text)),
            ParallelLine::Cap { project, .. } => {
                if seen.contains(&project) {
                    if twice.insert(project.clone()) {
                        check.faults.push(parallel_twice(&project));
                    }
                    continue;
                }
                if !projects.contains(project.as_str()) {
                    check.warnings.push(format!(
                        "parallel: {project} is the project of no issue or reformat step of the draft, so its line caps nothing until a step has an issue there"
                    ));
                }
                seen.insert(project);
            }
        }
    }
    check
}

/// `parallel.tsv` for `body`: each `Parallel:` line in order, a well-formed
/// one as `project<TAB>n`, a malformed one as the line itself with its tabs
/// as spaces, so `next` can name it.
#[must_use]
pub fn render_parallel(body: &str) -> String {
    parallel_lines(body)
        .into_iter()
        .map(|line| match line {
            ParallelLine::Cap { project, n } => format!("{project}\t{n}\n"),
            ParallelLine::Malformed(text) => format!("{}\n", text.replace('\t', " ")),
        })
        .collect()
}

/// The caps `parallel.tsv` gives `next`, and its warnings: a malformed line
/// caps nothing, and a project given twice takes its smaller number.
#[must_use]
pub fn read_parallel(text: &str) -> (BTreeMap<String, usize>, Vec<String>) {
    let mut caps: BTreeMap<String, usize> = BTreeMap::new();
    let mut warnings = Vec::new();
    let mut twice = BTreeSet::new();
    for row in text.lines().filter(|row| !row.trim().is_empty()) {
        let cap = row
            .split_once('\t')
            .filter(|(project, n)| is_project_path(project) && is_count(n));
        let Some((project, n)) = cap else {
            warnings.push(malformed_parallel(row.trim()));
            continue;
        };
        let n = n.parse().unwrap_or(usize::MAX);
        if let Some(cap) = caps.get_mut(project) {
            *cap = (*cap).min(n);
            if twice.insert(project.to_owned()) {
                warnings.push(parallel_twice(project));
            }
        } else {
            caps.insert(project.to_owned(), n);
        }
    }
    (caps, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::{Step, StepState};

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
        let mut table = StateTable::new(vec![
            step("1", StepKind::Issue, "o/r#1"),
            step("2", StepKind::Chore, "o/r#2"),
            step("3", StepKind::Issue, "o/r#5"),
            step("4", StepKind::Skill, "o/r#6"),
        ]);
        table.steps[0].blocked_by = vec!["9".to_owned()];
        let verdict = check(&table, &chores, true, true, 1);
        assert_eq!(verdict.faults.len(), 5, "{verdict:?}");
        let clean = StateTable::new(vec![
            step("1", StepKind::Issue, "o/r#1"),
            step("c", StepKind::Chore, "o/r#5"),
        ]);
        assert_eq!(
            check(&clean, &chores, false, false, 1),
            DraftCheck::default()
        );
    }

    #[test]
    fn protocol_two_exempts_finished_steps_from_chore_faults() {
        let chores: BTreeSet<String> = ["o/r#5".to_owned()].into();
        let draft = |state: StepState| {
            let mut table = StateTable::new(vec![
                step("1", StepKind::Issue, "o/r#5"),
                step("2", StepKind::Chore, "o/r#6"),
            ]);
            for step in &mut table.steps {
                step.state = state;
            }
            table
        };
        for (state, protocol, faults) in [
            (StepState::Done, 2, 0),
            (StepState::Dropped, 2, 0),
            (StepState::Todo, 2, 2),
            (StepState::Done, 1, 2),
            (StepState::Dropped, 1, 2),
            (StepState::Todo, 1, 2),
        ] {
            let verdict = check(&draft(state), &chores, false, false, protocol);
            assert_eq!(
                verdict.faults.len(),
                faults,
                "{state:?} {protocol}: {verdict:?}"
            );
        }
    }

    #[test]
    fn cross_repo_steps_warn() {
        let mut table = StateTable::new(vec![
            step("1", StepKind::Issue, "o/r#1"),
            step("2", StepKind::Issue, "o/s#2"),
        ]);
        table.steps[0].mr = vec!["o/s#7".to_owned()];
        table.steps[1].note = "also fix o/r#9 in o/r and o/s".to_owned();
        let verdict = check(&table, &BTreeSet::new(), false, false, 1);
        assert_eq!(verdict.faults.len(), 0);
        assert_eq!(verdict.warnings.len(), 3, "{verdict:?}");
        assert_eq!(references_in("see o/r#9, g/p!3."), ["o/r#9", "g/p!3"]);
    }

    fn cap(project: &str, n: usize) -> ParallelLine {
        ParallelLine::Cap {
            project: project.to_owned(),
            n,
        }
    }

    #[test]
    fn parallel_lines_read_in_every_form() {
        for line in [
            "Parallel: acme/widgets 2",
            "- **Parallel:** `acme/widgets` 2.",
            "**Parallel: acme/widgets 2**",
            "Parallel: **acme/widgets 2**.",
            "**Parallel:** **acme/widgets 2**",
            "- **Parallel**: **`acme/widgets` 2.**",
            "* parallel: acme/widgets 2",
            "\t+ PARALLEL: acme/widgets 2\r",
            "**Parallel: acme/widgets 2.**",
        ] {
            assert_eq!(parallel_line(line), Some(cap("acme/widgets", 2)), "{line}");
        }
        assert_eq!(
            parallel_line("Parallel: acme/tools/widgets 12"),
            Some(cap("acme/tools/widgets", 12))
        );
        for line in [
            "Parallel steps: one at a time",
            "In parallel: acme/widgets 0",
            "Parallels: acme/widgets 2",
            "Para",
            "",
        ] {
            assert_eq!(parallel_line(line), None, "{line}");
        }
    }

    #[test]
    fn malformed_parallel_lines_are_named() {
        for line in [
            "Parallel: acme/widgets",
            "Parallel: acme/widgets 0",
            "Parallel: acme/widgets two",
            "Parallel: widgets 2",
            "Parallel: acme/widgets 2 steps",
            "**Parallel:** none",
            "Parallel: acme/widgets 1*2",
            "Parallel: `acme/widgets 2`",
            "Parallel: acme/widgets 2**",
            "**Parallel: acme/widgets 2",
            "**Parallel:** **acme/widgets 2..**",
            "Parallel:** acme/widgets 2",
            "Parallel: acme/widgets 02",
            "Parallel: -acme/widgets 2",
            "Parallel: acme//widgets 2",
        ] {
            assert_eq!(
                parallel_line(&format!("  {line}  ")),
                Some(ParallelLine::Malformed(line.to_owned())),
                "{line}"
            );
        }
        assert_eq!(
            malformed_parallel("Parallel: widgets 2"),
            "\"Parallel: widgets 2\" is no line Parallel: <project> <n>, a project's path and a number of its steps under way at once, 1 or more"
        );
    }

    #[test]
    fn the_draft_checks_its_parallel_lines() {
        let table = StateTable::new(vec![
            step("1", StepKind::Issue, "acme/widgets#1"),
            step("2", StepKind::Reformat, "acme/gadgets#2"),
            step("3", StepKind::Skill, "acme/skills#3"),
        ]);
        let verdict = check_parallel(
            "Plan.\nParallel: acme/widgets 1\n- Parallel: acme/widgets 2\nParallel: acme/widgets 3\nParallel: acme/gadgets 1*2\n",
            &table,
        );
        assert_eq!(
            verdict.faults,
            [
                parallel_twice("acme/widgets"),
                malformed_parallel("Parallel: acme/gadgets 1*2")
            ]
        );
        assert_eq!(verdict.faults[0], "acme/widgets given twice");
        assert_eq!(verdict.warnings, Vec::<String>::new());

        let verdict = check_parallel(
            "Parallel: acme/other 1\nParallel: acme/skills 1\nParallel: acme/gadgets 1\n",
            &table,
        );
        assert_eq!(verdict.faults, Vec::<String>::new());
        assert_eq!(
            verdict.warnings,
            [
                "parallel: acme/other is the project of no issue or reformat step of the draft, so its line caps nothing until a step has an issue there",
                "parallel: acme/skills is the project of no issue or reformat step of the draft, so its line caps nothing until a step has an issue there",
            ]
        );

        let mut dropped = table;
        dropped.steps[1].state = StepState::Dropped;
        let verdict = check_parallel("Parallel: acme/gadgets 1\n", &dropped);
        assert_eq!(verdict.warnings.len(), 1, "a dropped step doesn't count");
    }

    #[test]
    fn saved_parallel_lines_read_back_mid_run() {
        let body = "Parallel: acme/widgets 3\nParallel: acme/gadgets 1*2\n- Parallel: acme/widgets 1\nnothing\n";
        let saved = render_parallel(body);
        assert_eq!(
            saved,
            "acme/widgets\t3\nParallel: acme/gadgets 1*2\nacme/widgets\t1\n"
        );
        let (caps, warnings) = read_parallel(&saved);
        assert_eq!(caps, BTreeMap::from([("acme/widgets".to_owned(), 1)]));
        assert_eq!(
            warnings,
            [
                malformed_parallel("Parallel: acme/gadgets 1*2"),
                parallel_twice("acme/widgets")
            ]
        );
        assert_eq!(read_parallel(""), (BTreeMap::new(), Vec::new()));
        assert_eq!(render_parallel("No lines.\n"), "");
    }
}
