//! A split at a step's start (#9165): the owner's `split.md` and
//! `part-<i>.md`, their checks, `split.tsv`, the parts' steps, the
//! dependents widened to every part, and the step's note.
//!
//! Everything here is pure: `split-start` reads the files and the forge, and
//! checks the whole split with [`plan`] before it posts or files anything.

use super::forge::{Issue, Parent};
use super::is_token;
use super::table::{
    AGREED_SUFFIX, StateTable, Step, StepKind, StepState, project_of, reference_parts,
};
use crate::{DONE_PREFIX, IMPLEMENTING_PREFIX};

/// The header of a step directory's `split.tsv`.
pub const ROWS_HEADER: &str = "part\tissue\tstep";

/// One part of a split, as `split.md` gives it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Part {
    /// 1, 2, ... in the file's order.
    pub number: u32,
    pub title: String,
    /// The earlier parts it needs, each once.
    pub needs: Vec<u32>,
    /// Its `- ` Done-when lines, the marker removed.
    pub done_when: Vec<String>,
}

/// One row of `split.tsv`: a part filed, its issue, and its step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub part: u32,
    pub issue: String,
    pub step: String,
}

/// A part while `split.md` is read: its `needs:` lines are counted.
struct Draft {
    part: Part,
    needs: Vec<String>,
}

/// Read `split.md`.
///
/// It holds one `## <n>. <title>` heading per part, numbered 1, 2, ... in
/// order, each with exactly one `needs:` line (`-` or earlier part numbers,
/// comma-separated) and at least one `- ` Done-when line. Text before the
/// first heading is not read.
///
/// # Errors
/// Names the first fault.
pub fn parse(text: &str) -> Result<Vec<Part>, String> {
    let mut drafts: Vec<Draft> = Vec::new();
    for line in text.lines().map(|line| line.trim_end_matches('\r')) {
        if let Some(heading) = line.strip_prefix("## ") {
            let number = u32::try_from(drafts.len() + 1).map_err(|_| "too many parts")?;
            let title = heading
                .split_once(". ")
                .filter(|(given, _)| given.trim() == number.to_string())
                .map(|(_, title)| title.trim())
                .ok_or_else(|| {
                    format!(
                        "the part headings are not numbered 1, 2, ... in order: `## {heading}` stands where `## {number}. <title>` does"
                    )
                })?;
            check_title(number, title)?;
            drafts.push(Draft {
                part: Part {
                    number,
                    title: title.to_owned(),
                    needs: Vec::new(),
                    done_when: Vec::new(),
                },
                needs: Vec::new(),
            });
            continue;
        }
        let Some(draft) = drafts.last_mut() else {
            continue;
        };
        if let Some(needs) = line.strip_prefix("needs:") {
            draft.needs.push(needs.trim().to_owned());
        } else if let Some(item) = line.strip_prefix("- ")
            && !item.trim().is_empty()
        {
            draft.part.done_when.push(item.trim().to_owned());
        }
    }
    match drafts.len() {
        0 => return Err("split.md has no part headings (`## <n>. <title>`)".to_owned()),
        1 => return Err("split.md has 1 part; a split has 2 or more".to_owned()),
        _ => {}
    }
    drafts.into_iter().map(finish).collect()
}

/// Check a part's `needs:` line and Done-when lines.
fn finish(draft: Draft) -> Result<Part, String> {
    let Draft { mut part, needs } = draft;
    let number = part.number;
    let needs = match needs.as_slice() {
        [] => return Err(format!("part {number} has no `needs:` line")),
        [one] => one,
        more => {
            return Err(format!(
                "part {number} has {} `needs:` lines; it takes one",
                more.len()
            ));
        }
    };
    if needs != "-" {
        if number == 1 {
            return Err(format!("part 1 needs `{needs}`; part 1 needs nothing"));
        }
        for entry in needs.split(',').map(str::trim) {
            let need = entry
                .parse::<u32>()
                .ok()
                .filter(|need| *need > 0)
                .ok_or_else(|| format!("part {number} needs `{entry}`, which is no part number"))?;
            if need == number {
                return Err(format!("part {number} needs itself"));
            }
            if need > number {
                return Err(format!(
                    "part {number} needs part {need}, which comes after it"
                ));
            }
            if !part.needs.contains(&need) {
                part.needs.push(need);
            }
        }
    }
    if part.done_when.is_empty() {
        return Err(format!("part {number} has no `- ` Done-when line"));
    }
    Ok(part)
}

/// A title is one line with no tab and no `|`, and not blank.
fn check_title(number: u32, title: &str) -> Result<(), String> {
    if title.is_empty() {
        return Err(format!("part {number} has no title"));
    }
    if title.contains(['\t', '|', '\n', '\r']) {
        return Err(format!(
            "part {number}'s title holds a tab or a `|`: it must fit one line with neither"
        ));
    }
    Ok(())
}

/// The first line `part-<part>.md` must have, its estimate and size left
/// open: `Part <i> of #<n>, split at its start (over the plan's size: `.
fn first_line_start(part: u32, number: u64) -> String {
    format!("Part {part} of #{number}, split at its start (over the plan's size: ")
}

/// Check `part-<part>.md` of a split of issue number `number`: not blank,
/// and its first line `Part <i> of #<n>, split at its start (over the plan's
/// size: <estimate> against <size>)`.
///
/// # Errors
/// Names the file and what it lacks.
pub fn check_body(part: u32, number: u64, body: &str) -> Result<(), String> {
    if body.trim().is_empty() {
        return Err(format!("part-{part}.md is empty"));
    }
    let first = body.lines().next().unwrap_or("").trim_end_matches('\r');
    let start = first_line_start(part, number);
    let sized = first
        .strip_prefix(&start)
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|rest| rest.split_once(" against "))
        .is_some_and(|(estimate, size)| !estimate.trim().is_empty() && !size.trim().is_empty());
    if !sized {
        return Err(format!(
            "part-{part}.md's first line is not `{start}<estimate> against <size>)`"
        ));
    }
    if body.lines().any(|line| PartMarker::parse(line).is_some()) {
        return Err(format!(
            "part-{part}.md holds a split's marker line, which `split-start` alone writes"
        ));
    }
    Ok(())
}

/// The part and the issue number a body's first line names, in the form
/// [`check_body`] asks for.
fn first_line_names(body: &str) -> Option<(u32, u64)> {
    let first = body.lines().next()?.trim_end_matches('\r');
    let (part, rest) = first.strip_prefix("Part ")?.split_once(" of #")?;
    let (number, _) = rest.split_once(", split at its start (over the plan's size: ")?;
    Some((part.parse().ok()?, number.parse().ok()?))
}

/// The step name of part `part` of a split of `step`: `<step>-p<part>`.
#[must_use]
pub fn part_step(step: &str, part: u32) -> String {
    format!("{step}-p{part}")
}

/// Whether `name` is the step name of a part a split of `step` files: the
/// first part is `step` itself.
#[must_use]
pub fn is_part_step(step: &str, name: &str) -> bool {
    name.rsplit_once("-p")
        .and_then(|(_, part)| part.parse().ok())
        .is_some_and(|part| part > 1 && part_step(step, part) == name)
}

/// The hidden marker line under the split's comment on the step's issue.
#[must_use]
pub fn split_marker(step: &str) -> String {
    format!("<!-- implement-epic:split:{step} -->")
}

/// The identity of one part of a split: the epic, the split step and its
/// issue, and the part's number. Two epics may share all but the epic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PartId<'a> {
    pub epic: &'a str,
    /// The split step's issue.
    pub source: &'a str,
    pub step: &'a str,
    pub part: u32,
}

impl PartId<'_> {
    /// The hidden marker line under the body of the part's issue.
    #[must_use]
    pub fn marker(&self) -> String {
        let Self {
            epic,
            source,
            step,
            part,
        } = self;
        format!("<!-- implement-epic:split:{step}:part-{part} of {source} in {epic} -->")
    }

    /// Whose part `body` says it is.
    #[must_use]
    pub fn judge(&self, body: &str) -> Claim {
        let number = reference_parts(self.source, '#').map(|(_, number)| number);
        let names = first_line_names(body);
        let first_line = names.is_some() && names == number.map(|number| (self.part, number));
        let (mut ours, mut old, mut other) = (false, false, false);
        for marker in body.lines().filter_map(PartMarker::parse) {
            let same = marker.step == self.step && marker.part == self.part;
            if let Some((source, epic)) = marker.home {
                // Both forges take a path in any case.
                let here = same
                    && source.eq_ignore_ascii_case(self.source)
                    && epic.eq_ignore_ascii_case(self.epic);
                ours |= here;
                other |= !here;
            } else {
                old |= same;
                other |= !same;
            }
        }
        match (ours, other) {
            (true, true) => Claim::Unclear("its marker lines name more than one part"),
            (true, false) if first_line => Claim::Ours,
            (true, false) => {
                Claim::Unclear("its marker names this part and its first line does not")
            }
            (false, true) if old && first_line => {
                Claim::Unclear("its marker lines name more than one part")
            }
            (false, false) if old && first_line => Claim::Old,
            (false, false) if old && names.is_none() => {
                Claim::Unclear("its marker names no epic and its first line names no part")
            }
            (false, false) if first_line => {
                Claim::Unclear("its first line names this part and it has no marker")
            }
            (false, _) => Claim::Other,
        }
    }
}

/// Whose part an issue's body says it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// This split's, unless it is another epic's child: its marker and its
    /// first line name this part.
    Ours,
    /// Its first line names this part, and its marker, written before the
    /// marker named the epic, this step and part: [`old_part`] settles it.
    Old,
    /// It may be this part, and the body cannot settle it: why.
    Unclear(&'static str),
    /// Another part's, or no part's.
    Other,
}

/// Settle a [`Claim::Old`] by the parents of the part's issue and of the
/// split step's issue: why it cannot be this epic's for certain, else `None`.
#[must_use]
pub const fn old_part(part: Parent, source: Parent) -> Option<&'static str> {
    match (part, source) {
        (Parent::This, _) | (Parent::None, Parent::This) => None,
        (Parent::Other, _) => Some("its marker names no epic, and it is another epic's child"),
        (Parent::None, _) => Some(
            "its marker names no epic, and neither it nor the split's issue is this epic's child",
        ),
    }
}

/// Whether `issue` is of `project`, by the reference the forge gave it.
#[must_use]
pub fn in_project(issue: &Issue, project: &str) -> bool {
    project_of(&issue.reference).is_some_and(|actual| actual.eq_ignore_ascii_case(project))
}

/// One marker line of a part's issue.
struct PartMarker<'a> {
    step: &'a str,
    part: u32,
    /// The split step's issue and the epic; `None` in a marker written
    /// before it named them (#9793).
    home: Option<(&'a str, &'a str)>,
}

impl<'a> PartMarker<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        // [`marked`] trims a body's end, so a marker with spaces after it counts.
        let text = line
            .trim_end()
            .strip_prefix("<!-- implement-epic:split:")?
            .strip_suffix(" -->")?;
        let (step, rest) = text.split_once(":part-")?;
        let (part, home) = match rest.split_once(" of ") {
            Some((part, home)) => (part, Some(home.split_once(" in ")?)),
            None => (rest, None),
        };
        Some(Self {
            step,
            part: part.parse().ok()?,
            home,
        })
    }
}

/// `text` with `marker` as its own last line.
#[must_use]
pub fn marked(text: &str, marker: &str) -> String {
    format!("{}\n{marker}\n", text.trim_end())
}

/// An issue's title without the status prefix GitHub's binding writes.
#[must_use]
pub fn bare_title(title: &str) -> &str {
    title
        .strip_prefix(IMPLEMENTING_PREFIX)
        .or_else(|| title.strip_prefix(DONE_PREFIX))
        .unwrap_or(title)
}

/// The note's mark of a split posted on `issue`.
#[must_use]
pub fn note_mark(issue: &str) -> String {
    format!("split: part 1 of the split posted on {issue}")
}

/// The step's note after the split.
///
/// It is `<note>; split: part 1 of the split posted on <issue>; parts
/// <steps>; left: parts <steps>`, without the leading `<note>; ` for an
/// empty note. A note that already holds the mark is kept as it is.
#[must_use]
pub fn split_note(note: &str, issue: &str, parts: &[String]) -> String {
    let mark = note_mark(issue);
    if note.contains(&mark) {
        return note.to_owned();
    }
    let parts = parts.join(",");
    let added = format!("{mark}; parts {parts}; left: parts {parts}");
    if note.is_empty() || note == "-" {
        added
    } else {
        format!("{note}; {added}")
    }
}

/// The part steps a note's split names: the list after `; parts ` that
/// follows `split: part 1 of the split posted on `.
#[must_use]
pub fn noted_parts(note: &str) -> Option<Vec<String>> {
    let (_, after) = note.split_once("split: part 1 of the split posted on ")?;
    let (_, list) = after.split_once("; parts ")?;
    let list = list.split(';').next().unwrap_or("").trim();
    Some(
        list.split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// The part steps of `name`'s split that are neither merged, done nor
/// dropped, a part the table lacks among them; none for a step whose note
/// names no split.
#[must_use]
pub fn unmerged_parts(table: &StateTable, name: &str) -> Vec<String> {
    let Some(parts) = table.get(name).and_then(|step| noted_parts(&step.note)) else {
        return Vec::new();
    };
    parts
        .into_iter()
        .filter(|part| {
            !table.get(part).is_some_and(|step| {
                matches!(
                    step.state,
                    StepState::Merged | StepState::Done | StepState::Dropped
                )
            })
        })
        .collect()
}

/// Read `split.tsv`; an empty or missing file has no rows.
///
/// # Errors
/// Refuses another header or a malformed row.
pub fn parse_rows(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    match lines.next() {
        None => return Ok(Vec::new()),
        Some(header) if header == ROWS_HEADER => {}
        Some(_) => {
            return Err(format!(
                "split.tsv's header is not `{}`",
                ROWS_HEADER.replace('\t', " ")
            ));
        }
    }
    lines
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            match cells.as_slice() {
                [part, issue, step] => Ok(Row {
                    part: part
                        .parse()
                        .map_err(|_| format!("split.tsv: `{part}` is no part number"))?,
                    issue: (*issue).to_owned(),
                    step: (*step).to_owned(),
                }),
                _ => Err(format!("split.tsv: `{line}` is not `part issue step`")),
            }
        })
        .collect()
}

/// Render `split.tsv`.
#[must_use]
pub fn render_rows(rows: &[Row]) -> String {
    rows.iter().fold(format!("{ROWS_HEADER}\n"), |text, row| {
        format!("{text}{}\t{}\t{}\n", row.part, row.issue, row.step)
    })
}

/// What the checks of a split settled: the step's issue and the part steps,
/// part 2 first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub issue: String,
    pub parts: Vec<String>,
}

/// Check the whole split before anything is written.
///
/// It checks the step, its parts' bodies, the part step names against the
/// table and `split.tsv`, and the table every change would leave. `bodies`
/// holds `part-<i>.md` for parts 2 up, `None` for a missing file.
///
/// # Errors
/// Names the first fault.
pub fn plan(
    table: &StateTable,
    name: &str,
    parts: &[Part],
    bodies: &[Option<String>],
    rows: &[Row],
) -> Result<Plan, String> {
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    if step.kind != StepKind::Issue {
        return Err(format!(
            "step {name} is a {} step, not an issue step",
            step.kind
        ));
    }
    let issue = step
        .issue
        .clone()
        .ok_or_else(|| format!("step {name} has no issue"))?;
    if !matches!(step.state, StepState::Doing | StepState::Review) || !step.mr.is_empty() {
        return Err(format!(
            "step {name} is {} with {} PR: a split starts in doing or review with no PR",
            step.state,
            if step.mr.is_empty() { "no" } else { "a" }
        ));
    }
    let (_, number) =
        reference_parts(&issue, '#').ok_or_else(|| format!("`{issue}` is no issue"))?;
    for part in parts.iter().skip(1) {
        let body = bodies
            .get(part.number as usize - 2)
            .and_then(Option::as_deref)
            .ok_or_else(|| format!("part-{}.md is missing or empty", part.number))?;
        check_body(part.number, number, body)?;
    }
    let names: Vec<String> = parts
        .iter()
        .skip(1)
        .map(|part| part_step(name, part.number))
        .collect();
    if step.note.contains(&note_mark(&issue)) && noted_parts(&step.note).as_ref() != Some(&names) {
        return Err(format!(
            "step {name}'s note names parts {}, but split.md gives parts {}",
            noted_parts(&step.note).unwrap_or_default().join(","),
            names.join(",")
        ));
    }
    for (part, part_name) in parts.iter().skip(1).zip(&names) {
        if !is_token(part_name) {
            return Err(format!(
                "part {}'s step name `{part_name}` is no step name",
                part.number
            ));
        }
        let row = rows.iter().find(|row| row.part == part.number);
        if let Some(row) = row
            && row.step != *part_name
        {
            return Err(format!(
                "split.tsv names step `{}` for part {}, not `{part_name}`",
                row.step, part.number
            ));
        }
        if let Some(taken) = table.get(part_name)
            && row.is_none_or(|row| taken.issue.as_deref() != Some(row.issue.as_str()))
        {
            return Err(format!(
                "part {}'s step name `{part_name}` is taken by a step that is not this split's part",
                part.number
            ));
        }
    }
    if let Some(row) = rows
        .iter()
        .find(|row| row.part < 2 || row.part as usize > parts.len())
    {
        return Err(format!(
            "split.tsv lists part {}, which split.md lacks",
            row.part
        ));
    }
    let issues: Vec<Option<String>> = parts
        .iter()
        .skip(1)
        .map(|part| {
            rows.iter()
                .find(|row| row.part == part.number)
                .map(|row| row.issue.clone())
        })
        .collect();
    let mut copy = table.clone();
    change_table(&mut copy, name, parts, &issues)?;
    Ok(Plan {
        issue,
        parts: names,
    })
}

/// Make every table change of the split.
///
/// It adds each part's step that the table lacks first (as `add --first`),
/// widens every dependent of `name` to the parts, and writes the note.
/// `issues` holds parts 2 up's issues, `None` while one is unfiled. Returns
/// one `dependent <dependent> <column> <added steps>` line per changed
/// column.
///
/// # Errors
/// Refuses a change that breaks the table; the table is then unchanged.
pub fn change_table(
    table: &mut StateTable,
    name: &str,
    parts: &[Part],
    issues: &[Option<String>],
) -> Result<Vec<String>, String> {
    let mut copy = table.clone();
    let step = copy
        .get(name)
        .ok_or_else(|| format!("no step `{name}`"))?
        .clone();
    let names: Vec<String> = parts
        .iter()
        .skip(1)
        .map(|part| part_step(name, part.number))
        .collect();
    for (part, issue) in parts.iter().skip(1).zip(issues) {
        let part_name = part_step(name, part.number);
        if copy.get(&part_name).is_some() {
            continue;
        }
        let mut added = Step::new(&part_name, StepKind::Issue, issue.as_deref());
        added.blocked_by = part
            .needs
            .iter()
            .map(|need| {
                if *need == 1 {
                    name.to_owned()
                } else {
                    part_step(name, *need)
                }
            })
            .collect();
        added.merge_after.clone_from(&step.merge_after);
        copy.steps.insert(0, added);
    }
    let lines = widen(&mut copy, name, &names);
    let issue = step.issue.clone().unwrap_or_default();
    let noted = split_note(&step.note, &issue, &names);
    copy.get_mut(name)?.note = noted;
    copy.validate()?;
    *table = copy;
    Ok(lines)
}

/// Add every part to each column of a dependent that names `name` or
/// `name:agreed`, in the same form, once; parts are no dependents.
fn widen(table: &mut StateTable, name: &str, parts: &[String]) -> Vec<String> {
    let plain = name.to_owned();
    let agreed = format!("{name}{AGREED_SUFFIX}");
    let mut lines = Vec::new();
    for dependent in &mut table.steps {
        if dependent.name == name || parts.contains(&dependent.name) {
            continue;
        }
        for (column, items) in [
            ("blocked_by", &mut dependent.blocked_by),
            ("merge_after", &mut dependent.merge_after),
        ] {
            let suffix = if items.contains(&agreed) {
                AGREED_SUFFIX
            } else if items.contains(&plain) {
                ""
            } else {
                continue;
            };
            let mut added = Vec::new();
            for part in parts {
                let item = format!("{part}{suffix}");
                if !items.contains(&item) {
                    items.push(item.clone());
                    added.push(item);
                }
            }
            if !added.is_empty() {
                lines.push(format!(
                    "dependent {} {column} {}",
                    dependent.name,
                    added.join(",")
                ));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests;
