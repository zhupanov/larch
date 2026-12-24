//! Protocol 2's continuation check (#9168).
//!
//! The form, and the step files a continuation names by their whole path
//! under this machine's run root. Under protocol 1, [`super::blocks::check_continuation`] stays as it was.

use super::blocks::{CONTINUATION_HEADINGS, continuation_lines};
use super::is_token;

/// One step file or directory a continuation names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Named {
    /// The run directory's name under the root.
    pub run_dir: String,
    pub step: String,
    /// The path in the step's directory; empty for the whole directory.
    pub path: String,
}

/// Check a protocol-2 continuation's form (rule 2).
///
/// # Errors
/// Names the first fault.
pub fn check_form(text: &str) -> Result<(), String> {
    let lines = continuation_lines(text)?;
    for marker in ["<!-- implement-epic:", "<!-- larch:"] {
        if text.contains(marker) {
            return Err(format!("it carries a `{marker}` block marker"));
        }
    }
    if let Some(line) = lines.iter().map(|line| line.trim_end()).find(|line| {
        let level = line.bytes().take_while(|byte| *byte == b'#').count();
        (1..=3).contains(&level) && line.as_bytes().get(level) == Some(&b' ')
    }) {
        return Err(format!("`{line}` is a level 1 to 3 heading"));
    }
    let mut seen: Vec<(&str, usize)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let line = line.trim_end();
        if line.starts_with("#### ") {
            seen.push((line, index));
        } else if seen.is_empty() && !line.trim().is_empty() {
            return Err(format!(
                "line {} is text before the first heading",
                index + 1
            ));
        }
    }
    for heading in CONTINUATION_HEADINGS {
        match seen.iter().filter(|(line, _)| *line == heading).count() {
            0 => return Err(format!("the heading `{heading}` is missing")),
            1 => {}
            _ => return Err(format!("the heading `{heading}` is there more than once")),
        }
    }
    if let Some((line, _)) = seen
        .iter()
        .find(|(line, _)| !CONTINUATION_HEADINGS.contains(line))
    {
        return Err(format!(
            "`{line}` is not one of the continuation's headings"
        ));
    }
    if seen.iter().map(|(line, _)| *line).ne(CONTINUATION_HEADINGS) {
        return Err(
            "the headings are not in the order Where the run stands, First, Instructions"
                .to_owned(),
        );
    }
    for (at, (heading, index)) in seen.iter().enumerate() {
        let end = seen.get(at + 1).map_or(lines.len(), |(_, next)| *next);
        if lines[index + 1..end]
            .iter()
            .all(|line| line.trim().is_empty())
        {
            return Err(format!("`{heading}` has no text under it"));
        }
    }
    Ok(())
}

/// Characters a path never ends with: sentence punctuation after it.
const TRAILING: [char; 7] = ['.', ',', ';', ':', '!', '?', ']'];

/// The words of a line: a backtick span is one word, the rest split on
/// whitespace.
fn words(line: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('`') {
        words.extend(rest[..open].split_whitespace());
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else {
            rest = after;
            break;
        };
        words.push(&after[..close]);
        rest = &after[close + 1..];
    }
    words.extend(rest.split_whitespace());
    words
}

/// Whether a word reads as a step file: a `steps/` path, or a `.patch` or
/// `.bundle` file.
fn names_a_step_file(word: &str) -> bool {
    let bare = word.trim_end_matches(TRAILING);
    word.contains("steps/")
        || word.ends_with("/steps")
        || std::path::Path::new(bare).extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("patch") || ext.eq_ignore_ascii_case("bundle")
        })
}

/// Read one word as a step path under one of `roots`, or say why it is not.
fn parse_path(word: &str, roots: &[String], steps: &[String]) -> Result<Named, String> {
    let last = word.rsplit('/').next().unwrap_or(word);
    if last.contains('.') && last.chars().all(|c| TRAILING.contains(&c)) {
        return Err("a path segment is `.` or `..`".to_owned());
    }
    let path = word.trim_end_matches(TRAILING);
    let Some(rest) = roots.iter().find_map(|root| {
        path.strip_prefix(root.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
    }) else {
        return Err("it is not under this machine's run root".to_owned());
    };
    let segments: Vec<&str> = rest.split('/').collect();
    if let Some(bad) = segments
        .iter()
        .find(|segment| matches!(**segment, "" | "." | ".."))
    {
        return Err(if bad.is_empty() {
            "a path segment is empty".to_owned()
        } else {
            format!("a path segment is `{bad}`")
        });
    }
    let [run_dir, "steps", step, inner @ ..] = segments.as_slice() else {
        return Err("it is not `<run root>/<run dir>/steps/<step>[/<path>]`".to_owned());
    };
    // A work outside steps (#9184) is carried like a step, by its key; a
    // new run has no directory of it yet, so its form is enough here, and
    // the run it is carried from must have it.
    let known =
        super::work::is_key(step) || (is_token(step) && steps.iter().any(|name| name == step));
    if !known {
        return Err(format!("`{step}` is not a step of the state table"));
    }
    Ok(Named {
        run_dir: (*run_dir).to_owned(),
        step: (*step).to_owned(),
        path: inner.join("/"),
    })
}

/// Check the step files a protocol-2 continuation names (rule 3).
///
/// Lists them in the order the text first names them. `roots` are the spellings
/// of this machine's run root (as given and canonical); `steps` are the
/// state table's step names. A work's key (`@<qref>`) is taken by its form.
///
/// # Errors
/// Quotes the first word that names a step file badly, with its line.
pub fn check_paths(text: &str, roots: &[String], steps: &[String]) -> Result<Vec<Named>, String> {
    let mut named = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for word in words(line) {
            if !names_a_step_file(word) {
                continue;
            }
            let found = parse_path(word, roots, steps)
                .map_err(|why| format!("`{word}` on line {}: {why}", index + 1))?;
            if !named.contains(&found) {
                named.push(found);
            }
        }
    }
    Ok(named)
}

/// Check a protocol-2 continuation: its form, then its paths.
///
/// # Errors
/// Names the first fault.
pub fn check(text: &str, roots: &[String], steps: &[String]) -> Result<Vec<Named>, String> {
    check_form(text)?;
    check_paths(text, roots, steps)
}

/// Whether `continuation-read` never carries a file of this name (rule 6):
/// a dot file, a lock, the run's process-control files, a lift, binding or
/// grant file, or a pid file.
///
/// Letter case makes no difference: on a volume
/// that ignores it, a copy named `CARRIED` would replace `carried`.
#[must_use]
pub fn never_carried(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.as_str();
    name.starts_with('.')
        || std::path::Path::new(name)
            .extension()
            .is_some_and(|ext| ext == "lock" || ext == "pid")
        || matches!(
            name,
            "deadline" | "stopped" | "carried" | "cli-usage.tsv" | "pid"
        )
        // Count or name this run's own calls, whose usage rows are never
        // carried (#9184).
        || name == super::work::PRICED_FILE
        || name == super::work::UNRECORDED_FILE
        || name == super::work::CALLING_FILE
        || ["lift", "binding", "grant"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// A replay record (`recorded.tsv`) trimmed to the lines recorded before
/// `before`, the time of the epic copy of the run that wrote it (rule 6).
/// `None` when no line is that old, so nothing is carried.
#[must_use]
pub fn trim_recorded(text: &str, before: jiff::Timestamp) -> Option<String> {
    let kept: String = text
        .lines()
        .filter_map(super::handback::recording::RecordLine::parse)
        .filter(|line| line.when < before)
        .map(|line| line.render())
        .collect();
    (!kept.is_empty()).then_some(kept)
}

#[cfg(test)]
#[path = "continuation/tests.rs"]
mod tests;
