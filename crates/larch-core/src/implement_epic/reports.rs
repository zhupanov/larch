//! A skill step's reports (#9205).
//!
//! The report files its sub-agents' last messages arrive in, the `reports.md`
//! they are gathered into, the rows a checkpoint keeps of them, and the
//! `### skill steps` section of the timeline comment.
//!
//! Everything here is pure; the `reports` verb does the file work. Reports
//! are untrusted text: only their first line and the `fix:` and `follow-up:`
//! lines are read, and only against the fixed forms below.

use super::{is_token, table::Column, table::is_issue_ref, table::one_line};
use crate::env_file::{ParseOptions, parse_single_kv_row};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The step directory's folder the report files arrive in.
pub const REPORTS_DIR: &str = "reports";
/// The folder under [`REPORTS_DIR`] an answered report is moved to.
pub const ANSWERED_DIR: &str = "answered";
/// The folder under [`REPORTS_DIR`] a relayed report is written to.
pub const RELAYED_DIR: &str = "relayed";
/// The file the reports are gathered into; the `reports` verb is its one writer.
pub const BOOK: &str = "reports.md";
/// The rows of the reports gathered into [`BOOK`], one per report added.
pub const REPORT_LEDGER: &str = "reports.tsv";
/// The rows of the skill step's recorded hand-backs (protocol 2).
pub const HANDBACK_LEDGER: &str = "handbacks.tsv";
/// Each `waiting` line a `reports --wait` ended with, one per line.
pub const WAITS_LOG: &str = "waits.log";
/// The one line after its first of a report that says a target never reported.
pub const NO_REPORT: &str = "state: stopped: no report";
/// The timeline comment's section that holds the two tables.
pub const SECTION: &str = "### skill steps";
/// The fence info strings of the section's two tables.
pub const HANDBACK_FENCE: &str = "handbacks.tsv";
pub const REPORT_FENCE: &str = "reports.tsv";

/// The hand-back table's columns, in order.
pub const HANDBACK_COLUMNS: [&str; 10] = [
    "step",
    "agent",
    "finished",
    "targets",
    "merged",
    "waiting",
    "stopped",
    "issues",
    "waiting_for",
    "follow_ups",
];
/// The report table's columns, in order.
pub const REPORT_COLUMNS: [&str; 5] = ["step", "target", "report", "fix", "follow_ups"];

/// Whether `text` is a target name: one token, a repository path (`/`
/// between tokens) or the skill's own name for a target.
#[must_use]
pub fn is_target(text: &str) -> bool {
    !text.is_empty() && text.split('/').all(is_token)
}

/// A target's name as one file name part: each `/` written `%2F`.
#[must_use]
pub fn file_part(target: &str) -> String {
    target.replace('/', "%2F")
}

/// Whether `text` is a follow-up's kind: `[a-z][a-z0-9-]*`.
#[must_use]
pub fn is_kind(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// One issue a skill filed, and the skill's word for why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FollowUp {
    pub issue: String,
    pub kind: String,
}

impl std::fmt::Display for FollowUp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}={}", self.issue, self.kind)
    }
}

/// Parse a hand-back's `follow-ups` value:
/// `<issue>=<kind>[,<issue>=<kind>...]` or `none`.
///
/// # Errors
/// Names the form a malformed value breaks.
pub fn parse_follow_ups(value: &str) -> Result<Vec<FollowUp>, String> {
    let form =
        || format!("`follow-ups` reads `<issue>=<kind>[,<issue>=<kind>...] | none`, not `{value}`");
    if value == "none" {
        return Ok(Vec::new());
    }
    value
        .split(',')
        .map(|item| {
            let row = parse_single_kv_row(item.trim(), ParseOptions::legacy()).ok_or_else(form)?;
            let (issue, kind) = (row.key(), row.value());
            if !is_issue_ref(issue) || !is_kind(kind) {
                return Err(form());
            }
            Ok(FollowUp {
                issue: issue.to_owned(),
                kind: kind.to_owned(),
            })
        })
        .collect()
}

/// A list of follow-ups as one cell: `<issue>=<kind>,...`, or `none`.
#[must_use]
pub fn follow_ups_cell(follow_ups: &[FollowUp]) -> String {
    if follow_ups.is_empty() {
        return "none".to_owned();
    }
    follow_ups
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// One report file: its target, and the text after its first line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    pub target: String,
    pub body: String,
}

/// What a report says in its optional fields.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Fields {
    /// The last `fix: yes|no` line; `None` when there is none.
    pub fix: Option<bool>,
    /// Every `follow-up: <issue> <kind>` line, in order.
    pub follow_ups: Vec<FollowUp>,
}

impl Report {
    /// Parse a report file: its first line is `target: <name>`.
    ///
    /// # Errors
    /// Names a first line of another form.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (first, body) = text.split_once('\n').unwrap_or((text, ""));
        let target = first
            .trim_end()
            .strip_prefix("target: ")
            .map(str::trim)
            .filter(|target| is_target(target))
            .ok_or_else(|| "its first line is not `target: <name>`".to_owned())?;
        Ok(Self {
            target: target.to_owned(),
            body: trim_blank_lines(body),
        })
    }

    /// The report's `fix:` and `follow-up:` lines. A line of another form,
    /// such as `fix: maybe`, is part of the report's text.
    #[must_use]
    pub fn fields(&self) -> Fields {
        let mut fields = Fields::default();
        for line in self.body.lines().map(str::trim) {
            match line {
                "fix: yes" => fields.fix = Some(true),
                "fix: no" => fields.fix = Some(false),
                _ => {
                    if let Some(rest) = line.strip_prefix("follow-up: ")
                        && let Some((issue, kind)) = rest.trim().split_once(' ')
                        && is_issue_ref(issue)
                        && is_kind(kind.trim())
                    {
                        fields.follow_ups.push(FollowUp {
                            issue: issue.to_owned(),
                            kind: kind.trim().to_owned(),
                        });
                    }
                }
            }
        }
        fields
    }

    /// Whether this report is the one a finish agent writes for a target that
    /// never reported.
    #[must_use]
    pub fn is_no_report(&self) -> bool {
        normalized(&self.body) == [NO_REPORT]
    }

    /// The report as a file: `target: <name>`, then its text.
    #[must_use]
    pub fn render(&self) -> String {
        if self.body.is_empty() {
            format!("target: {}\n", self.target)
        } else {
            format!("target: {}\n{}\n", self.target, self.body)
        }
    }
}

/// `text` without its leading and trailing blank lines or its final newline.
fn trim_blank_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let start = lines.iter().position(|line| !line.is_empty());
    let end = lines.iter().rposition(|line| !line.is_empty());
    match (start, end) {
        (Some(start), Some(end)) => lines[start..=end].join("\n"),
        _ => String::new(),
    }
}

/// A report's lines as compared: blank lines dropped, line ends trimmed.
fn normalized(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect()
}

/// Whether two reports are the same, blank lines aside.
#[must_use]
pub fn same(left: &str, right: &str) -> bool {
    normalized(left) == normalized(right)
}

/// The reports under each `## <target>` heading of `reports.md`, in order.
/// A `## ` line opens a block only when it names one of `targets`, so a
/// report's own `## Summary` stays inside its block.
#[must_use]
pub fn blocks<'a>(book: &'a str, target: &str, targets: &BTreeSet<String>) -> Vec<String> {
    let mut found = Vec::new();
    let mut current: Option<Vec<&'a str>> = None;
    for line in book.lines() {
        let heading = line
            .strip_prefix("## ")
            .map(str::trim)
            .filter(|name| targets.contains(*name) || *name == target);
        if let Some(name) = heading {
            if let Some(lines) = current.take() {
                found.push(trim_blank_lines(&lines.join("\n")));
            }
            current = (name == target).then(Vec::new);
        } else if let Some(lines) = current.as_mut() {
            lines.push(line);
        }
    }
    if let Some(lines) = current {
        found.push(trim_blank_lines(&lines.join("\n")));
    }
    found
}

/// `reports.md` with `report` added under `## <target>` and a blank line,
/// after a blank line.
#[must_use]
pub fn append(book: &str, report: &Report) -> String {
    let mut text = book.to_owned();
    if !text.is_empty() {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        if !text.ends_with("\n\n") {
            text.push('\n');
        }
    }
    let _ = write!(text, "## {}\n\n", report.target);
    if !report.body.is_empty() {
        text.push_str(&report.body);
        text.push('\n');
    }
    text
}

/// How a gathered report reached `reports.md`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// A sub-agent's report the skill-step agent wrote into `reports/`.
    Gathered,
    /// A report relayed through the loop driver and the session agent.
    Relayed,
    /// The finish agent's record of a target that never reported.
    None,
}

impl Source {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Gathered => "gathered",
            Self::Relayed => "relayed",
            Self::None => "none",
        }
    }
}

/// A cell as the section's tables hold it: one line, no tab, no `|`, `-`
/// when empty.
#[must_use]
pub fn cell(text: &str) -> String {
    let text = one_line(text).replace('|', "/");
    if text.is_empty() {
        "-".to_owned()
    } else {
        text
    }
}

/// One row of the step directory's [`REPORT_LEDGER`], without its step:
/// `target report fix follow_ups`.
#[must_use]
pub fn report_row(report: &Report, source: Source) -> Vec<String> {
    let fields = report.fields();
    vec![
        cell(&report.target),
        source.word().to_owned(),
        fields
            .fix
            .map_or("-", |fix| if fix { "yes" } else { "no" })
            .to_owned(),
        if fields.follow_ups.is_empty() {
            "-".to_owned()
        } else {
            follow_ups_cell(&fields.follow_ups)
        },
    ]
}

fn ledger_columns(columns: &[&'static str]) -> Vec<Column> {
    columns
        .iter()
        .map(|name| Column {
            name,
            aliases: &[],
            default: Some("-"),
        })
        .collect()
}

/// Read a step directory's ledger (its table's columns without `step`).
///
/// # Errors
/// As [`super::table::parse_rows_by_name`].
pub fn parse_ledger(text: &str, columns: &[&'static str]) -> Result<Vec<Vec<String>>, String> {
    super::table::parse_rows_by_name(text, &ledger_columns(&columns[1..]))
}

/// A ledger with `row` added, its header written first when it is new.
#[must_use]
pub fn add_ledger_row(ledger: &str, columns: &[&str], row: &[String]) -> String {
    let mut text = if ledger.trim().is_empty() {
        format!("{}\n", columns[1..].join("\t"))
    } else {
        ledger.to_owned()
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&row.join("\t"));
    text.push('\n');
    text
}

/// The fences of a timeline's `### skill steps` section.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Section {
    /// Each closed fence's info string and text.
    pub tables: Vec<(String, String)>,
    /// The info strings of the fences never closed, whose text is dropped.
    pub unclosed: Vec<String>,
}

/// Read a timeline's `### skill steps` section; `None` when the text has none.
///
/// No row starts with a fence or a heading, so either one ends a table that
/// lost its closing line.
#[must_use]
pub fn section_tables(timeline: &str) -> Option<Section> {
    let mut lines = timeline.lines();
    if !lines.by_ref().any(|line| line.trim_end() == SECTION) {
        return None;
    }
    let mut section = Section::default();
    let mut fence: Option<(String, String)> = None;
    for line in lines {
        if line.starts_with("### ") {
            break;
        }
        let opened = line
            .strip_prefix("```")
            .map(|info| (info.trim().to_owned(), String::new()));
        fence = match (fence.take(), opened) {
            (None, opened) => opened,
            (Some(closed), Some((info, _))) if info.is_empty() => {
                section.tables.push(closed);
                None
            }
            (Some((lost, _)), Some(opened)) => {
                section.unclosed.push(lost);
                Some(opened)
            }
            (Some((info, mut text)), None) => {
                text.push_str(line);
                text.push('\n');
                Some((info, text))
            }
        };
    }
    section.unclosed.extend(fence.map(|(info, _)| info));
    Some(section)
}

/// The section's two tables, each row led by its step.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SkillSteps {
    pub handbacks: Vec<Vec<String>>,
    pub reports: Vec<Vec<String>>,
}

impl SkillSteps {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.handbacks.is_empty() && self.reports.is_empty()
    }

    /// The `### skill steps` section: two fenced TSV tables.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = format!("{SECTION}\n");
        for (fence, columns, rows) in [
            (HANDBACK_FENCE, &HANDBACK_COLUMNS[..], &self.handbacks),
            (REPORT_FENCE, &REPORT_COLUMNS[..], &self.reports),
        ] {
            let _ = write!(text, "```{fence}\n{}\n", columns.join("\t"));
            for row in rows {
                text.push_str(&row.join("\t"));
                text.push('\n');
            }
            text.push_str("```\n");
        }
        text
    }

    /// Read the `### skill steps` section of a timeline comment's text, by
    /// column name; `None` when the text has no such section.
    ///
    /// # Errors
    /// Names a table that cannot be read.
    pub fn parse(timeline: &str) -> Result<Option<Self>, String> {
        let Some(section) = section_tables(timeline) else {
            return Ok(None);
        };
        if let Some(info) = section.unclosed.first() {
            return Err(format!("{SECTION} `{info}`: the table is never closed"));
        }
        let mut tables = Self::default();
        for (info, text) in section.tables {
            let (columns, slot): (&[&'static str], _) = match info.as_str() {
                HANDBACK_FENCE => (&HANDBACK_COLUMNS, &mut tables.handbacks),
                REPORT_FENCE => (&REPORT_COLUMNS, &mut tables.reports),
                _ => continue,
            };
            *slot = super::table::parse_rows_by_name(&text, &ledger_columns(columns))
                .map_err(|why| format!("{SECTION} `{info}`: {why}"))?;
        }
        Ok(Some(tables))
    }
}

#[cfg(test)]
mod tests;
