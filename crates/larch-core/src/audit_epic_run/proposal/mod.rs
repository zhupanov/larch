//! The check of an audit's proposal (#9235): `larch audit-epic-run check`.
//!
//! The model writes the proposal from
//! `skills/audit-epic-run/references/proposal-template.md`. This checks its
//! headings, each change's six bullets, every figure it quotes against
//! `figures.tsv`, the sessions each change rests on against its scope, and
//! its answer to each anomaly. It doesn't work the arithmetic out: the panel
//! reads the sums.
//!
//! * [`markdown`]: what a reader sees of the file.
//! * [`cells`]: the cell index, and the quotes looked up in it.

mod cells;
mod markdown;

use super::read::{EVIDENCE_FILE, costs::cell, evidence::EVIDENCE_HEADER};
use crate::implement_epic::skill_paths::{SKILL_PATHS, is_under};
use cells::{Cells, Quote};
use markdown::{Line, blocks, leading_span, visible};
use std::collections::{BTreeMap, BTreeSet};

/// The `Scope` of a change that rests on one session.
const SINGLE_SESSION: &str = "single session";
/// The `Scope` of a change that rests on two or more sessions.
const TREND: &str = "trend";

/// The proposal's level-2 headings, in order.
pub const HEADINGS: [&str; 7] = [
    "What the runs show",
    CHANGES,
    ANOMALIES,
    "What the audit couldn't see",
    "What the figures can't tell",
    "What not to change",
    "For the next run",
];
const CHANGES: &str = "Proposed changes";
const ANOMALIES: &str = "The anomalies";

/// The bullets of every change.
pub const BULLETS: [&str; 6] = [TEXT, FIGURES, SAVED, QUALITY, TELL, SCOPE];
const TEXT: &str = "The skill's text";
const FIGURES: &str = "The figures it rests on";
const SAVED: &str = "What it would have saved";
const QUALITY: &str = "What it would cost in quality";
const TELL: &str = "How to tell, in the next run";
const SCOPE: &str = "Scope";

/// The line of a heading with nothing to say.
pub const NONE: &str = "None.";

/// What *The anomalies* says when no session recorded an anomalies comment.
pub const UNKNOWN_ANOMALIES: &str = "The drivers' anomalies are unknown.";

/// What a proposal may change: `/implement-epic`'s own paths and the audit's.
pub const CHANGE_PATHS: [&str; 8] = {
    let [skill, rules, commands, contract] = SKILL_PATHS;
    [
        skill,
        rules,
        commands,
        contract,
        "skills/audit-epic-run/",
        "crates/larch-core/src/audit_epic_run/",
        "crates/larch-cli/src/audit_epic_run_commands.rs",
        "docs/audit-epic-run.md",
    ]
};

/// What a proposal is checked against.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Known {
    /// The audited epic, as `run.tsv` names it.
    epic: String,
    /// Each citable evidence id and its session, if it has one.
    evidence: BTreeMap<String, Option<String>>,
    cells: Cells,
}

impl Known {
    /// Read `evidence.tsv`'s, `figures.tsv`'s and `figures.md`'s texts, the
    /// last one empty when there is none. `rounds` are the ids of the round
    /// files `rounds` copied.
    ///
    /// # Errors
    /// Refuses a text with another header, or a row not of its columns.
    pub fn read(
        epic: &str,
        evidence: &str,
        figures: &str,
        page: &str,
        rounds: BTreeSet<String>,
    ) -> Result<Self, String> {
        let listed = cells::rows(evidence, EVIDENCE_HEADER, EVIDENCE_FILE)?;
        Ok(Self {
            epic: epic.to_owned(),
            evidence: rounds
                .into_iter()
                .map(|id| (id, None))
                .chain(listed.iter().map(|row| {
                    let session = Some(cell(row, "session")).filter(|key| *key != "-");
                    (cell(row, "id").to_owned(), session.map(str::to_owned))
                }))
                .collect(),
            cells: Cells::parse(figures, page)?,
        })
    }

    /// Whether a session recorded an anomalies comment.
    fn has_anomalies_comment(&self) -> bool {
        self.evidence.keys().any(|id| id.starts_with("anomalies:"))
    }
}

/// The lines under a heading, or a change's bullet.
#[derive(Clone, Debug, Default)]
struct Part {
    name: String,
    /// Whether it is an item of a list.
    item: bool,
    lines: Vec<Line>,
}

impl Part {
    /// Whether it holds more than headings and blank lines.
    fn says_something(&self) -> bool {
        self.lines
            .iter()
            .any(|line| !line.is_blank() && line.heading().is_none())
    }

    fn says_none(&self) -> bool {
        self.lines
            .iter()
            .any(|line| !line.fenced && line.text.trim() == NONE)
    }

    /// Its text outside code fences, on one line.
    fn text(&self) -> String {
        blocks(&self.lines).join(" ")
    }
}

/// The proposal's sections, and the faults of its headings.
fn sections(lines: Vec<Line>, epic: &str) -> (Vec<Part>, Vec<String>) {
    let title = format!("What the runs of `{epic}` say to change in the skills");
    let mut faults = Vec::new();
    let mut titled = false;
    // What stands before the first section is one without a name.
    let mut sections = vec![Part::default()];
    for line in lines {
        match line.heading() {
            Some((1, name)) => {
                if titled || name != title || sections.len() > 1 {
                    faults.push(format!(
                        "`# {name}` is not the title: the file starts with `# {title}`"
                    ));
                }
                titled = true;
            }
            Some((2, name)) => sections.push(Part {
                name: name.to_owned(),
                ..Part::default()
            }),
            _ => sections
                .last_mut()
                .expect("the part before the first section")
                .lines
                .push(line),
        }
    }
    if !titled {
        faults.push(format!("no title: the file starts with `# {title}`"));
    }
    for name in HEADINGS {
        if !sections.iter().any(|section| section.name == name) {
            faults.push(format!("no `## {name}` heading"));
        }
    }
    let mut seen = BTreeSet::new();
    let mut last = 0;
    for section in &sections[1..] {
        let name = &section.name;
        let Some(place) = HEADINGS.iter().position(|own| own == name) else {
            faults.push(format!("`## {name}` is no heading of the template"));
            continue;
        };
        if !seen.insert(place) {
            faults.push(format!("`## {name}` stands twice"));
        } else if place < last {
            faults.push(format!(
                "`## {name}` is out of order: it goes before `## {}`",
                HEADINGS[last]
            ));
        } else {
            last = place;
        }
        if !section.says_something() && (name != CHANGES || changes(section).len() == 1) {
            faults.push(format!(
                "`## {name}` is empty: write `{NONE}` when there is nothing to say"
            ));
        }
    }
    (sections, faults)
}

/// The parts of a section that its level-3 headings start, after the part
/// before the first.
fn changes(section: &Part) -> Vec<Part> {
    let mut parts = vec![Part::default()];
    for line in &section.lines {
        if let Some((3, name)) = line.heading() {
            parts.push(Part {
                name: name.to_owned(),
                ..Part::default()
            });
        } else if let Some(part) = parts.last_mut() {
            part.lines.push(line.clone());
        }
    }
    parts
}

/// The number of a heading `<n>. <text>`.
fn change_number(heading: &str) -> Option<usize> {
    let (number, text) = heading.split_once(". ")?;
    let digits = number.bytes().all(|byte| byte.is_ascii_digit()) && !number.starts_with('0');
    (digits && !text.trim().is_empty())
        .then(|| number.parse().ok())
        .flatten()
}

/// The items of the outermost lists in `lines`, each named by its bold label
/// when it has one, and what stands outside them, in a part with no name.
fn bullets(lines: &[Line]) -> Vec<Part> {
    let mut parts = vec![Part::default()];
    let mut after_blank = false;
    for line in lines {
        let mut line = line.clone();
        if let Some(text) = line.bullet() {
            let (name, text) = text
                .strip_prefix("**")
                .and_then(|text| text.split_once("**:"))
                .unwrap_or(("", text));
            let name = name.to_owned();
            let text = text.to_owned();
            line.text = text;
            parts.push(Part {
                name,
                item: true,
                lines: Vec::new(),
            });
        } else if line.heading().is_some()
            || (after_blank && !line.is_blank() && !line.text.starts_with([' ', '\t']))
        {
            // A line at the margin after a blank one is a paragraph after the
            // list.
            parts.push(Part::default());
        }
        after_blank = line.is_blank();
        if let Some(part) = parts.last_mut() {
            part.lines.push(line);
        }
    }
    parts
}

/// What the sources of a change rest on, and which of them name nothing.
fn sources(text: &str, known: &Known) -> (BTreeSet<String>, Vec<String>) {
    let mut sessions = BTreeSet::new();
    let mut faults = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let Some((held, after)) = leading_span(rest) else {
            let end = rest.find(',').unwrap_or(rest.len());
            faults.push(format!(
                "`{}` is no source: want an evidence id in backticks, or `<value>` (<table>; <row>; <column>)",
                rest[..end].trim()
            ));
            rest = rest[end..].trim_start_matches(',').trim();
            continue;
        };
        let (quote, after) = known.cells.look_up(held, after, true);
        match quote {
            Quote::Cell(own) => sessions.extend(own),
            Quote::Fault(why, own) => {
                faults.push(why);
                sessions.extend(own);
            }
            Quote::Prose => match known.evidence.get(held) {
                Some(session) => sessions.extend(session.clone()),
                None => faults.push(format!("`{held}` is not in the evidence")),
            },
        }
        let after = after.trim_start();
        // Other text there is reported in the next turn, as no source.
        if leading_span(after).is_some() {
            faults.push(format!(
                "no comma stands between `{held}` and the source after it"
            ));
        }
        rest = after
            .strip_prefix(',')
            .or_else(|| after.strip_prefix('.').filter(|end| end.is_empty()))
            .unwrap_or(after)
            .trim();
    }
    (sessions, faults)
}

/// The faults of one change's text.
fn change_faults(change: &Part, known: &Known) -> Vec<String> {
    let mut faults = Vec::new();
    let parts = bullets(&change.lines);
    let mut own: BTreeMap<&str, &Part> = BTreeMap::new();
    for name in BULLETS {
        let mut named = parts.iter().filter(|part| part.name == name);
        match named.next() {
            None => faults.push(format!("has no `- **{name}**:` bullet")),
            Some(part) if !part.says_something() => {
                faults.push(format!("`{name}` is empty"));
            }
            Some(part) => {
                own.insert(name, part);
            }
        }
        if named.next().is_some() {
            faults.push(format!("has `- **{name}**:` twice"));
        }
    }
    if let Some(text) = own.get(TEXT)
        && !names_path(&text.text(), &CHANGE_PATHS)
    {
        faults.push(format!(
            "`{TEXT}` names no path under {}",
            CHANGE_PATHS.join(", ")
        ));
    }
    let mut sessions = None;
    for part in &parts {
        if part.name == FIGURES {
            let (rests, wrong) = sources(&part.text(), known);
            faults.extend(wrong);
            sessions = sessions.or(Some(rests));
            continue;
        }
        let saving = part.name == SAVED;
        let mut count = 0;
        for block in blocks(&part.lines) {
            let (wrong, quoted) = known.cells.quoted(&block, saving);
            faults.extend(wrong);
            count += quoted;
        }
        if saving && count == 0 && part.says_something() {
            faults.push(format!("`{SAVED}` quotes no figure"));
        }
    }
    let count = sessions.map_or(0, |sessions| sessions.len());
    if own.contains_key(FIGURES) && count == 0 {
        faults.push("cites no session".to_owned());
    }
    if let Some(scope) = own.get(SCOPE).map(|scope| scope.text()) {
        let wanted = if count == 1 { SINGLE_SESSION } else { TREND };
        if count > 0 && scope != wanted {
            faults.push(format!(
                "rests on {count} session{}, so its scope is `{wanted}`, not `{scope}`",
                if count == 1 { "" } else { "s" }
            ));
        } else if ![SINGLE_SESSION, TREND].contains(&scope.as_str()) {
            faults.push(format!(
                "has the scope `{scope}`: want `{SINGLE_SESSION}` or `{TREND}`"
            ));
        }
    }
    faults
}

/// The faults of *Proposed changes*, and its changes' numbers.
fn check_changes(section: &Part, known: &Known) -> (Vec<usize>, Vec<String>) {
    let mut faults = Vec::new();
    let mut numbers = Vec::new();
    let parts = changes(section);
    for (index, change) in parts.iter().enumerate().skip(1) {
        let number = change_number(&change.name);
        if number != Some(index) {
            faults.push(format!(
                "`### {}` is out of turn: want `### {index}. <the change, in a line>`",
                change.name
            ));
        }
        numbers.push(number.unwrap_or(index));
        faults.extend(
            change_faults(change, known)
                .into_iter()
                .map(|fault| format!("change {index}: {fault}")),
        );
    }
    let none = section.says_none();
    if none && !numbers.is_empty() {
        faults.push(format!("`## {CHANGES}` says `{NONE}` and has changes"));
    } else if !none && numbers.is_empty() && section.says_something() {
        faults.push(format!(
            "`## {CHANGES}` has no `### 1.` change and no `{NONE}`"
        ));
    }
    (numbers, faults)
}

/// The anomaly a bullet answers, as its table's row, and the answer.
fn answer(text: &str) -> Option<(String, &str)> {
    let (session, rest) = leading_span(text)?;
    let (anomaly, rest) = leading_span(rest.trim_start())?;
    Some((
        format!("{session} / {anomaly}"),
        rest.strip_prefix(':')?.trim(),
    ))
}

/// The change an answer `proposed here (<n>.): <why>` names, and the why.
fn proposed(answer: &str) -> Option<(&str, &str)> {
    answer
        .strip_prefix("proposed here (")?
        .split_once(".):")
        .filter(|(number, _)| number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The faults of *The anomalies*, `changes` being the proposal's numbers.
fn check_anomalies(section: &Part, changes: &[usize], known: &Known) -> Vec<String> {
    let mut faults = Vec::new();
    let states: BTreeMap<&str, &str> = known.cells.anomalies().collect();
    let mut answered: BTreeMap<String, usize> = BTreeMap::new();
    let items = bullets(&section.lines);
    for item in items.iter().filter(|part| part.item) {
        let text = item.text();
        let malformed = || {
            format!(
                "`{text}` is no answer: want `<session>` `A<n>`: and then `fixed already: <why>`, `proposed here (<n>.): <why>` or `left: <why>`"
            )
        };
        let Some((row, given)) = answer(&text) else {
            faults.push(malformed());
            continue;
        };
        *answered.entry(row.clone()).or_default() += 1;
        let state = states.get(row.as_str());
        if state.is_none() {
            faults.push(format!("`{row}` is answered and is no row of Anomalies"));
        }
        let why = if let Some(why) = given.strip_prefix("fixed already:") {
            if let Some(state) = state.filter(|state| **state != "closed") {
                faults.push(format!(
                    "`{row}` is `fixed already`, but its issue's state is `{state}`"
                ));
            }
            Some(why)
        } else if let Some((number, why)) = proposed(given) {
            if !number
                .parse()
                .is_ok_and(|number: usize| changes.contains(&number))
            {
                faults.push(format!(
                    "`{row}` is `proposed here ({number}.)`, which is no change of the proposal"
                ));
            }
            Some(why)
        } else {
            given.strip_prefix("left:")
        };
        if why.is_none_or(|why| why.trim().is_empty()) {
            faults.push(malformed());
        }
    }
    for (row, count) in &answered {
        if *count > 1 {
            faults.push(format!("`{row}` is answered {count} times"));
        }
    }
    for row in states.keys() {
        if !answered.contains_key(*row) {
            faults.push(format!("`{row}` has no answer"));
        }
    }
    if section.says_none() && !states.is_empty() {
        faults.push(format!(
            "`## {ANOMALIES}` says `{NONE}`, but Anomalies has {} rows",
            states.len()
        ));
    }
    if states.is_empty()
        && !known.has_anomalies_comment()
        && !section.text().contains(UNKNOWN_ANOMALIES)
    {
        faults.push(format!(
            "`## {ANOMALIES}` must say `{UNKNOWN_ANOMALIES}`: no session recorded an anomalies comment"
        ));
    }
    faults
}

/// Check the text of a proposal.
///
/// # Errors
/// Lists every fault found, one per entry.
pub fn check(text: &str, known: &Known) -> Result<usize, Vec<String>> {
    let (sections, mut faults) = sections(visible(text), &known.epic);
    let named = |name: &str| sections.iter().position(|section| section.name == name);
    let mut numbers = Vec::new();
    if let Some(at) = named(CHANGES) {
        let (own, wrong) = check_changes(&sections[at], known);
        numbers = own;
        faults.extend(wrong);
    }
    if let Some(at) = named(ANOMALIES) {
        faults.extend(check_anomalies(&sections[at], &numbers, known));
    }
    for (at, section) in sections.iter().enumerate() {
        // A change's own figures are checked with it.
        let part = if Some(at) == named(CHANGES) {
            let mut parts = changes(section);
            let titles = parts.split_off(1).into_iter().map(|change| Line {
                text: format!("### {}", change.name),
                fenced: false,
            });
            let mut intro = parts.remove(0);
            intro.lines.extend(titles);
            intro
        } else {
            section.clone()
        };
        for block in blocks(&part.lines) {
            faults.extend(known.cells.quoted(&block, false).0);
        }
    }
    let mut seen = BTreeSet::new();
    faults.retain(|fault| seen.insert(fault.clone()));
    if faults.is_empty() {
        Ok(numbers.len())
    } else {
        Err(faults)
    }
}

/// The path a word of prose holds: the word without the brackets, quote marks
/// and punctuation around it, a tail from its first `:` or `#` (a line, an
/// item, an anchor), or a possessive `'s`.
fn path_of(word: &str) -> &str {
    let quote = |c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’');
    let path = word.trim_start_matches(|c| c == '(' || quote(c));
    let path = path.split([':', '#']).next().unwrap_or(path);
    let path = path.trim_end_matches(|c| matches!(c, ')' | '.' | ';' | '!' | '?') || quote(c));
    path.strip_suffix("'s")
        .or_else(|| path.strip_suffix("’s"))
        .unwrap_or(path)
}

/// Whether a word of `line` is a path under `paths`.
fn names_path(line: &str, paths: &[&str]) -> bool {
    line.split(|c: char| c.is_whitespace() || c == '`' || c == ',')
        .any(|word| is_under(paths, path_of(word)))
}

#[cfg(test)]
mod tests;
