//! Round files (section 4.5): their numbering, and their copies on the PR.
//!
//! Once a findings or answers file is final, the owner posts it on the step's
//! first PR as a marked comment whose body fences the file in a backtick run
//! longer than any run inside it, so nothing in it reads as a slash command.
//! Restoring keeps only comments by accounts with write access, a safe file
//! name, the latest comment of each name, and never overwrites a file.

use super::is_token;
use std::collections::BTreeMap;

/// Whether `name` is a round file's safe name: `[A-Za-z0-9][A-Za-z0-9._-]*\.md`.
#[must_use]
pub fn is_round_file_name(name: &str) -> bool {
    name.len() > 3
        && std::path::Path::new(name)
            .extension()
            .is_some_and(|ext| ext == "md")
        && is_token(name)
}

/// The round number of a `findings-<n>.md` or `answers-<n>.md` name.
#[must_use]
pub fn round_of(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".md")?;
    let number = stem
        .strip_prefix("findings-")
        .or_else(|| stem.strip_prefix("answers-"))?;
    number.parse().ok()
}

/// The next round: 1 + the largest round among the names, or 1 if none.
#[must_use]
pub fn next_round<'a>(names: impl IntoIterator<Item = &'a str>) -> u32 {
    names
        .into_iter()
        .filter_map(round_of)
        .max()
        .map_or(1, |largest| largest.saturating_add(1))
}

/// The marker line of a round file's comment.
#[must_use]
pub fn marker(step: &str, file: &str) -> String {
    format!("<!-- implement-epic:{step}:{file} -->")
}

/// Compose the comment that carries one round file.
///
/// # Errors
/// Refuses an unsafe step or file name.
pub fn compose_comment(
    step: &str,
    file: &str,
    what: &str,
    content: &str,
) -> Result<String, String> {
    if !is_token(step) || !is_round_file_name(file) {
        return Err(format!(
            "`{step}` / `{file}` is not a safe step and file name"
        ));
    }
    let longest = longest_backtick_run(content);
    let fence = "`".repeat(longest.max(2) + 1);
    let what = super::table::one_line(what);
    let mut body = format!("{}\n{what}\n{fence}text\n{content}", marker(step, file));
    if !content.is_empty() && !content.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&fence);
    body.push('\n');
    Ok(body)
}

fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for character in text.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

/// Read one comment back: its file name and the fenced content, if it is a
/// well-formed round-file comment for `step`.
#[must_use]
pub fn parse_comment(step: &str, body: &str) -> Option<(String, String)> {
    let mut lines = body.split_inclusive('\n');
    let first = lines.next()?.trim_end();
    let inner = first
        .strip_prefix("<!-- implement-epic:")?
        .strip_suffix(" -->")?;
    let (named_step, file) = inner.split_once(':')?;
    if named_step != step || !is_round_file_name(file) {
        return None;
    }
    lines.next()?;
    let opening = lines.next()?.trim_end();
    let fence_length = opening.bytes().take_while(|byte| *byte == b'`').count();
    if fence_length < 3 || opening[fence_length..].trim() != "text" {
        return None;
    }
    let fence = "`".repeat(fence_length);
    let mut content = String::new();
    for line in lines {
        if line.trim_end() == fence {
            return Some((file.to_owned(), content));
        }
        content.push_str(line);
    }
    None
}

/// A comment as the forge reports it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarkedComment {
    pub author: String,
    /// The author has write access to the repository.
    pub trusted: bool,
    pub body: String,
}

impl From<super::forge::Comment> for MarkedComment {
    fn from(comment: super::forge::Comment) -> Self {
        Self {
            author: comment.author,
            trusted: comment.trusted,
            body: comment.body,
        }
    }
}

/// What restoring decided.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Restore {
    /// Files to write, by name, from the latest trusted comment of each name.
    pub files: BTreeMap<String, String>,
    /// Anomaly lines for marked comments that were ignored.
    pub ignored: Vec<String>,
}

/// Choose which comments restore which files. Comments are in posting order;
/// files already present are kept.
#[must_use]
pub fn restore(step: &str, comments: &[MarkedComment], present: &[String]) -> Restore {
    let prefix = format!("<!-- implement-epic:{step}:");
    let mut restore = Restore::default();
    for comment in comments {
        if !comment.body.starts_with(&prefix) {
            continue;
        }
        let Some((file, content)) = parse_comment(step, &comment.body) else {
            restore.ignored.push(format!(
                "malformed round-file comment by {}",
                comment.author
            ));
            continue;
        };
        if !comment.trusted {
            restore.ignored.push(format!(
                "round file {file} by {} ignored: no write access",
                comment.author
            ));
            continue;
        }
        if !present.contains(&file) {
            restore.files.insert(file, content);
        }
    }
    restore
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_number_from_both_kinds_of_file() {
        assert_eq!(next_round([]), 1);
        assert_eq!(next_round(["findings-1.md", "answers-1.md", "log.md"]), 2);
        assert_eq!(next_round(["findings-3.md", "answers-2.md"]), 4);
        assert_eq!(round_of("findings-x.md"), None);
        assert!(is_round_file_name("findings-2.md"));
        assert!(!is_round_file_name("../x.md"));
        assert!(!is_round_file_name("x.txt"));
        assert!(!is_round_file_name(".md"));
    }

    #[test]
    fn a_comment_round_trips_and_outfences_its_content() {
        let content = "## 1. blocking: x\n```rust\nlet a = 1;\n```\n/merge\n";
        let body =
            compose_comment("7b", "findings-1.md", "Findings of round 1", content).expect("body");
        assert!(body.starts_with(
            "<!-- implement-epic:7b:findings-1.md -->\nFindings of round 1\n````text\n"
        ));
        assert_eq!(
            parse_comment("7b", &body),
            Some(("findings-1.md".to_owned(), content.to_owned()))
        );
        let empty = compose_comment("7b", "answers-1.md", "none", "").expect("empty");
        assert_eq!(
            parse_comment("7b", &empty),
            Some(("answers-1.md".to_owned(), String::new()))
        );
        let unterminated = compose_comment("7b", "a.md", "x", "y").expect("body");
        assert_eq!(
            parse_comment("7b", &unterminated),
            Some(("a.md".to_owned(), "y\n".to_owned()))
        );
        assert!(compose_comment("7b", "../x.md", "x", "").is_err());
        assert_eq!(parse_comment("8", &body), None);
        assert_eq!(
            parse_comment("7b", "<!-- implement-epic:7b:a.md -->\nx\nno fence\n"),
            None
        );
        assert_eq!(
            parse_comment("7b", "<!-- implement-epic:7b:a.md -->\nx\n````text\nopen\n"),
            None
        );
    }

    #[test]
    fn restore_trusts_only_write_access_and_keeps_present_files() {
        let comment = |author: &str, trusted: bool, file: &str, content: &str| MarkedComment {
            author: author.to_owned(),
            trusted,
            body: compose_comment("7b", file, "x", content).expect("body"),
        };
        let comments = vec![
            comment("bot", true, "findings-1.md", "old\n"),
            comment("bot", true, "findings-1.md", "new\n"),
            comment("stranger", false, "findings-2.md", "forged\n"),
            comment("bot", true, "answers-1.md", "kept?\n"),
            MarkedComment {
                author: "bot".to_owned(),
                trusted: true,
                body: "<!-- implement-epic:7b:junk".to_owned(),
            },
            MarkedComment {
                author: "bot".to_owned(),
                trusted: true,
                body: "unrelated".to_owned(),
            },
        ];
        let restored = restore("7b", &comments, &["answers-1.md".to_owned()]);
        assert_eq!(restored.files.len(), 1);
        assert_eq!(restored.files["findings-1.md"], "new\n");
        assert_eq!(restored.ignored.len(), 2);
        assert!(restored.ignored[0].contains("no write access"));
    }
}
