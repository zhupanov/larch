//! A conflict or red round after agreement under protocol 2 (#9195): the
//! record lines of its findings file (`heads:`, `target:`, `paths:`), the
//! findings it starts with, and the `conflict` note `merge-target` logs.
//!
//! These files, posted on the PR, are the round's record a later session
//! reads with the scratch directory gone.

use super::timeline::{Form, decode_path, encode_path, is_full_sha};
use std::fmt::Write as _;

/// Encode one path for a comma-separated record list: as a `rows:` note
/// encodes it, and a comma as `%2C`, so the list stays unambiguous.
#[must_use]
pub fn encode_list_path(path: &str) -> String {
    encode_path(path).replace(',', "%2C")
}

/// Decode a path [`encode_list_path`] wrote; `None` for any other text.
#[must_use]
pub fn decode_list_path(text: &str) -> Option<String> {
    if text.contains(',') {
        return None;
    }
    // Split at each `%2C` code, scanning codes from the left so `%252C`
    // stays `%25` and `2C`.
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while let Some(at) = text[index..].find('%') {
        let at = index + at;
        let code = text.get(at + 1..at + 3)?;
        if code == "2C" {
            pieces.push(&text[start..at]);
            start = at + 3;
        }
        index = at + 3;
    }
    pieces.push(&text[start..]);
    let decoded: Vec<String> = pieces
        .iter()
        .map(|piece| {
            if piece.is_empty() {
                Some(String::new())
            } else {
                decode_path(piece)
            }
        })
        .collect::<Option<_>>()?;
    let out = decoded.join(",");
    (!out.is_empty() && encode_list_path(&out) == text).then_some(out)
}

/// A comma-separated, encoded path list, or `-` for none.
#[must_use]
pub fn path_list(paths: &[String]) -> String {
    if paths.is_empty() {
        return "-".to_owned();
    }
    paths
        .iter()
        .map(|path| encode_list_path(path))
        .collect::<Vec<_>>()
        .join(",")
}

/// Parse a list [`path_list`] wrote.
#[must_use]
pub fn parse_path_list(text: &str) -> Option<Vec<String>> {
    if text == "-" {
        return Some(Vec::new());
    }
    text.split(',').map(decode_list_path).collect()
}

/// The target a conflict round merged: its project, branch and commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub project: String,
    pub branch: String,
    /// The 40-hex target commit merged.
    pub commit: String,
}

/// A round's record lines, at the top of its findings file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Record {
    /// The agreed heads, in PR order.
    pub heads: Vec<String>,
    /// The target merged; `None` for a red round.
    pub target: Option<Target>,
    /// The conflicted paths; empty for none or a red round.
    pub paths: Vec<String>,
}

impl Record {
    /// The record lines, each ending in a newline. A red round writes only
    /// `heads:`.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = format!("heads: {}\n", self.heads.join(","));
        if let Some(target) = &self.target {
            let _ = writeln!(
                text,
                "target: {} {} {}",
                target.project, target.branch, target.commit
            );
            let _ = writeln!(text, "paths: {}", path_list(&self.paths));
        }
        text
    }

    /// Read the record lines at the top of a findings file; `None` when its
    /// first line is no `heads:` line or a record line breaks its form.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let heads = lines.next()?.strip_prefix("heads: ")?;
        let heads: Vec<String> = heads.split(',').map(str::to_owned).collect();
        if heads.iter().any(|head| !is_full_sha(head)) {
            return None;
        }
        let mut record = Self {
            heads,
            ..Self::default()
        };
        let mut rest = lines.clone();
        if let Some(target) = rest.next().and_then(|line| line.strip_prefix("target: ")) {
            let words: Vec<&str> = target.split(' ').collect();
            let [project, branch, commit] = words.as_slice() else {
                return None;
            };
            if project.is_empty() || branch.is_empty() || !is_full_sha(commit) {
                return None;
            }
            let paths = rest.next()?.strip_prefix("paths: ")?;
            record.target = Some(Target {
                project: (*project).to_owned(),
                branch: (*branch).to_owned(),
                commit: (*commit).to_owned(),
            });
            record.paths = parse_path_list(paths)?;
        }
        Some(record)
    }
}

/// A conflict round's findings file (rule 4): the record lines, then its one
/// blocking finding.
#[must_use]
pub fn conflict_findings(record: &Record, source_branch: &str, why: &str) -> String {
    let branch = record
        .target
        .as_ref()
        .map_or("the target", |target| target.branch.as_str());
    format!(
        "{}## 1. blocking: a conflict with {branch}\n{why}\nFix: merge {branch} into {source_branch}; never a rebase or a force-push.\n",
        record.render()
    )
}

/// A red round's findings file (rule 8): `heads:`, then one blocking item
/// for each `failed` line the landing printed before its `head` lines.
/// `None` when it printed none.
#[must_use]
pub fn red_findings(heads: &[String], output: &str) -> Option<String> {
    let mut text = Record {
        heads: heads.to_vec(),
        ..Record::default()
    }
    .render();
    let mut count = 0;
    for line in output
        .lines()
        .take_while(|line| !line.starts_with("head "))
        .filter(|line| line.starts_with("failed "))
    {
        count += 1;
        let name = line
            .strip_prefix("failed ")
            .and_then(|rest| rest.split(' ').next())
            .unwrap_or("-");
        let _ = writeln!(text, "## {count}. blocking: the job {name} failed\n{line}");
    }
    (count > 0).then_some(text)
}

/// The `conflict` note `merge-target` logs:
/// `conflict <n> <PR>: merged <target commit>, <clean|conflicts> <paths|->`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConflictNote {
    pub round: u32,
    pub pr: String,
    pub commit: String,
    /// Whether nothing was left unmerged.
    pub clean: bool,
    /// The conflicted paths (for `clean`, the ones `rows` resolved).
    pub paths: Vec<String>,
}

impl std::fmt::Display for ConflictNote {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "conflict {} {}: merged {}, {} {}",
            self.round,
            self.pr,
            self.commit,
            if self.clean { "clean" } else { "conflicts" },
            path_list(&self.paths)
        )
    }
}

impl Form for ConflictNote {
    const FORM: &'static str = "conflict <n> <PR>: merged <sha>, <clean|conflicts> <paths or ->, the paths %-encoded and comma-separated";

    fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("conflict ")?;
        let (head, tail) = rest.split_once(": merged ")?;
        let (round, pr) = head.split_once(' ')?;
        if round.is_empty() || !round.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let round: u32 = round.parse().ok()?;
        let (commit, tail) = tail.split_once(", ")?;
        let (state, paths) = tail.split_once(' ')?;
        let clean = match state {
            "clean" => true,
            "conflicts" => false,
            _ => return None,
        };
        let paths = parse_path_list(paths)?;
        if !is_full_sha(commit) || pr.is_empty() || pr.contains(' ') || (!clean && paths.is_empty())
        {
            return None;
        }
        Some(Self {
            round,
            pr: pr.to_owned(),
            commit: commit.to_owned(),
            clean,
            paths,
        })
    }
}

#[cfg(test)]
mod tests;
