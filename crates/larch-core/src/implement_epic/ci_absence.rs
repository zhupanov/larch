//! Whether a GitHub head with no check has no CI, or CI that is late (#9771):
//! what a workflow file says of a change, what an earlier head shows, and how
//! long a wait gives checks to register.

use super::settings::limits;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};

/// The event a workflow would run for at a PR's head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    PullRequest,
    PullRequestTarget,
    Push,
}

impl Event {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PullRequest => "pull_request",
            Self::PullRequestTarget => "pull_request_target",
            Self::Push => "push",
        }
    }
}

/// The change a workflow's filters are asked about.
#[derive(Clone, Copy, Debug)]
pub struct Subject<'a> {
    pub target: &'a str,
    pub branch: &'a str,
    /// Every path the PR changes, a renamed file's old one too.
    pub files: &'a [String],
}

/// Whether a workflow runs at a head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applies {
    Yes,
    No,
    /// `paths`: it filters by path, so an earlier head's changes may have
    /// been judged otherwise.
    Unsure {
        paths: bool,
    },
}

type Filters = BTreeMap<String, Vec<String>>;

/// `line` with its comment and the space at its end dropped, and the brackets
/// it leaves open; both outside quotes.
fn code(line: &str) -> (&str, i32) {
    let (mut quote, mut open, mut before) = (None, 0, ' ');
    for (at, found) in line.char_indices() {
        match (quote, found) {
            (None, '#') if before.is_whitespace() => return (line[..at].trim_end(), open),
            (None, '\'' | '"') if !before.is_alphanumeric() => quote = Some(found),
            (None, '[') => open += 1,
            (None, ']') => open -= 1,
            (Some(end), _) if end == found => quote = None,
            _ => {}
        }
        before = found;
    }
    (line.trim_end(), open)
}

/// The lines that hold something, each with its indent; a list in brackets
/// that goes over several lines is one.
fn lines(text: &str) -> Vec<(usize, String)> {
    let mut lines: Vec<(usize, String)> = Vec::new();
    let mut open = 0;
    for line in text.lines() {
        let (code, opened) = code(line);
        let body = code.trim_start();
        if body.is_empty() {
            continue;
        }
        match lines.last_mut() {
            Some((_, last)) if open > 0 => last.push_str(body),
            _ => lines.push((code.len() - body.len(), body.to_owned())),
        }
        open += opened;
    }
    lines
}

/// A plain or quoted scalar; `None` for any other YAML.
fn scalar(text: &str) -> Option<String> {
    let text = text.trim();
    for quote in ['\'', '"'] {
        if let Some(inner) = text.strip_prefix(quote) {
            let inner = inner.strip_suffix(quote)?;
            return (!inner.contains([quote, '\\'])).then(|| inner.to_owned());
        }
    }
    let special = ['*', '&', '!', '|', '>', '{', '[', '@', '`', '%', '?', '-'];
    let plain = !text.is_empty()
        && !text.starts_with(special)
        && !text.contains(": ")
        && !text.ends_with(':');
    plain.then(|| text.to_owned())
}

/// A scalar, or a list in brackets.
fn inline(text: &str) -> Option<Vec<String>> {
    let Some(list) = text.strip_prefix('[') else {
        return Some(vec![scalar(text)?]);
    };
    let list = list.strip_suffix(']')?.trim().trim_end_matches(',');
    if list.is_empty() {
        return Some(Vec::new());
    }
    list.split(',').map(scalar).collect()
}

fn entry(line: &str) -> Option<(String, &str)> {
    let (key, rest) = line.split_once(':')?;
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    Some((scalar(key)?, rest.trim()))
}

/// The items of a block list, every line one.
fn items(lines: &[(usize, String)]) -> Option<Vec<String>> {
    lines
        .iter()
        .map(|(_, line)| scalar(line.strip_prefix("- ")?))
        .collect()
}

/// The keys at the first line's indent, each with the text after it and the
/// lines below it.
#[allow(clippy::type_complexity)] // Read at once by its two callers.
fn block(lines: &[(usize, String)]) -> Option<Vec<(String, &str, &[(usize, String)])>> {
    let indent = lines.first().map_or(0, |(indent, _)| *indent);
    let mut entries = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let (here, line) = &lines[at];
        if *here != indent {
            return None;
        }
        let (key, rest) = entry(line)?;
        let below = lines[at + 1..]
            .iter()
            .take_while(|(deep, line)| {
                *deep > indent || (*deep == indent && line.starts_with("- "))
            })
            .count();
        entries.push((key, rest, &lines[at + 1..=at + below]));
        at += below + 1;
    }
    Some(entries)
}

/// The events a workflow file runs for, each with its filters; `None` for one
/// this reader, which takes the usual YAML only, can't tell.
fn triggers(text: &str) -> Option<BTreeMap<String, Option<Filters>>> {
    let lines = lines(text);
    let is_on = |(indent, line): &(usize, String)| {
        *indent == 0 && entry(line).is_some_and(|(key, _)| key == "on")
    };
    let at = lines.iter().position(is_on)?;
    let (_, rest) = entry(&lines[at].1)?;
    let below = lines[at + 1..]
        .iter()
        .take_while(|(indent, line)| *indent > 0 || line.starts_with("- "))
        .count();
    let below = &lines[at + 1..=at + below];
    let bare = |names: Vec<String>| {
        let events = names.into_iter().map(|name| (name, Some(Filters::new())));
        Some(events.collect())
    };
    if !rest.is_empty() {
        return bare(inline(rest)?);
    }
    if below.first()?.1.starts_with("- ") {
        return bare(items(below)?);
    }
    let mut events = BTreeMap::new();
    for (name, rest, below) in block(below)? {
        events.insert(name, filters(rest, below));
    }
    Some(events)
}

fn filters(rest: &str, below: &[(usize, String)]) -> Option<Filters> {
    if !matches!(rest, "" | "~" | "null") {
        return None;
    }
    let mut filters = Filters::new();
    for (key, rest, below) in block(below)? {
        let values = if rest.is_empty() {
            items(below)?
        } else {
            inline(rest)?
        };
        filters.insert(key, values);
    }
    Some(filters)
}

/// A filter pattern of GitHub's as a regular expression.
fn pattern(glob: &str) -> Option<Regex> {
    let chars: Vec<char> = glob.chars().collect();
    let mut text = String::from("^");
    let mut at = 0;
    while at < chars.len() {
        match chars[at] {
            '*' if chars.get(at + 1) == Some(&'*') => {
                at += 1;
                let starts = at == 1 || chars[at - 2] == '/';
                if starts && chars.get(at + 1) == Some(&'/') {
                    at += 1;
                    text.push_str("(?:.*/)?");
                } else {
                    text.push_str(".*");
                }
            }
            '*' => text.push_str("[^/]*"),
            special @ ('?' | '+' | '[' | ']') => text.push(special),
            '-' => text.push('-'),
            '\\' => {
                at += 1;
                text.push_str(&regex::escape(&chars.get(at)?.to_string()));
            }
            other => text.push_str(&regex::escape(&other.to_string())),
        }
        at += 1;
    }
    text.push('$');
    Regex::new(&text).ok()
}

/// Whether the patterns, the last that matches deciding, take `name`.
fn taken(patterns: &[String], name: &str) -> Option<bool> {
    let mut taken = false;
    for glob in patterns {
        let (glob, includes) = glob
            .strip_prefix('!')
            .map_or((glob.as_str(), true), |glob| (glob, false));
        if pattern(glob)?.is_match(name) {
            taken = includes;
        }
    }
    Some(taken)
}

/// GitHub's own path filters look at the first 300 files of a diff only.
const FILTERED_FILES: usize = 300;

/// What one filter says of `subject`; `None` where that can't be told.
fn passes(event: Event, key: &str, values: &[String], subject: Subject<'_>) -> Option<bool> {
    let branch = match event {
        Event::Push => subject.branch,
        _ => subject.target,
    };
    let any = |wanted: bool| -> Option<bool> {
        let judged: Option<Vec<bool>> = subject
            .files
            .iter()
            .map(|file| taken(values, file))
            .collect();
        judged.map(|judged| judged.contains(&wanted))
    };
    match (event, key) {
        // A landing marks a draft ready, and which of these brought the head
        // here is not known: only a workflow that takes both runs for certain.
        (Event::PullRequest | Event::PullRequestTarget, "types") => {
            let has = |kind: &str| values.iter().any(|value| value == kind);
            if has("opened") && has("synchronize") {
                return Some(true);
            }
            let may = ["opened", "synchronize", "reopened", "ready_for_review"];
            if may.iter().any(|kind| has(kind)) {
                None
            } else {
                Some(false)
            }
        }
        (_, "branches") => taken(values, branch),
        (_, "branches-ignore") => taken(values, branch).map(|ignored| !ignored),
        // A push is filtered by its own range, which no PR shows.
        (Event::PullRequest | Event::PullRequestTarget, "paths" | "paths-ignore") => {
            let runs = any(key == "paths")?;
            let whole = !subject.files.is_empty() && subject.files.len() < FILTERED_FILES;
            whole.then_some(runs)
        }
        (Event::Push, "tags" | "tags-ignore") => Some(true),
        _ => None,
    }
}

/// Whether the workflow file `text` runs for `event` at the head of `subject`.
#[must_use]
pub fn applies(text: &str, event: Event, subject: Subject<'_>) -> Applies {
    let unsure = Applies::Unsure {
        paths: text.contains("paths"),
    };
    let Some(events) = triggers(text) else {
        return unsure;
    };
    let filters = match events.get(event.as_str()) {
        None => return Applies::No,
        Some(None) => return unsure,
        Some(Some(filters)) => filters,
    };
    let has = |key: &str| filters.contains_key(key);
    let tags_only =
        (has("tags") || has("tags-ignore")) && !has("branches") && !has("branches-ignore");
    if event == Event::Push && tags_only {
        return Applies::No;
    }
    let said: Vec<Option<bool>> = filters
        .iter()
        .map(|(key, values)| passes(event, key, values, subject))
        .collect();
    if said.contains(&Some(false)) {
        Applies::No
    } else if said.contains(&None) {
        unsure
    } else {
        Applies::Yes
    }
}

/// What the PR's earlier heads into the same target show.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Earlier {
    /// One was pushed to the open PR, as this head was, and stood long enough
    /// for its checks to register.
    pub comparable: bool,
    /// The files of the workflows that ran at a head pushed so.
    pub ran: BTreeSet<String>,
    /// A check or status of another provider at any of them.
    pub other: Option<String>,
}

/// What is known of the checks to come at a head that has none.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Expected {
    /// No workflow applies, and no earlier head had another provider's check.
    Nothing,
    /// Checks should register: what shows it.
    Checks(String),
    /// Whether this applies can't be told. `quiet`: a comparable earlier head
    /// had no run of it.
    Unsure { what: String, quiet: bool },
}

/// What the workflows, each a file and whether it applies, and the earlier
/// heads make expected.
#[must_use]
pub fn expected(workflows: &[(String, Applies)], earlier: &Earlier) -> Expected {
    if let Some((path, _)) = workflows.iter().find(|(_, says)| *says == Applies::Yes) {
        return Expected::Checks(format!("the workflow {path} applies"));
    }
    if let Some(name) = &earlier.other {
        return Expected::Checks(format!("an earlier head had the check {name}"));
    }
    let unsure: Vec<(&String, bool)> = workflows
        .iter()
        .filter_map(|(path, says)| match says {
            Applies::Unsure { paths } => Some((path, *paths)),
            _ => None,
        })
        .collect();
    let ran = |(path, paths): &&(&String, bool)| !paths && earlier.ran.contains(*path);
    if let Some((path, _)) = unsure.iter().find(ran) {
        return Expected::Checks(format!("the workflow {path} ran at an earlier head"));
    }
    let Some((what, _)) = unsure.first() else {
        return Expected::Nothing;
    };
    Expected::Unsure {
        what: (*what).clone(),
        quiet: earlier.comparable && unsure.iter().all(|(_, paths)| !paths),
    }
}

/// The evidence at one head, read once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    pub head: String,
    /// The branch the PR targets, whose requirements count.
    pub target: String,
    /// What of its requirements could not be read by any route.
    pub unread: Option<String>,
    /// What the forge refused to show whole. It enforces this on an ordinary
    /// merge; a privileged one could bypass it.
    pub refused: Option<String>,
    pub expected: Expected,
}

/// What the evidence decides after a wait.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Absence {
    Wait,
    /// The head has no CI, with a note where that was not established.
    NoCi(Option<String>),
    /// Checks should have registered: what showed it.
    Late(String),
    /// What can't be read, without which nothing is decided.
    Unread(String),
}

impl Evidence {
    /// Whether it was read at `head` for `target`.
    #[must_use]
    pub fn is_of(&self, head: &str, target: &str) -> bool {
        self.head.eq_ignore_ascii_case(head) && self.target == target
    }

    /// Decide after `seconds` with no check at the head. A `privileged` merge
    /// needs every requirement it could bypass.
    #[must_use]
    pub fn decide(&self, seconds: u64, privileged: bool) -> Absence {
        let refused = self.refused.as_ref().filter(|_| privileged);
        if let Some(what) = self.unread.as_ref().or(refused) {
            return Absence::Unread(what.clone());
        }
        let (bound, end) = match &self.expected {
            Expected::Checks(what) => (limits::CI_REGISTER_SECONDS, Absence::Late(what.clone())),
            Expected::Unsure { what, quiet: false } => (
                limits::CI_UNSURE_SECONDS,
                Absence::NoCi(Some(format!(
                    "no check at {} after {} s, and whether {what} applies is not known: taken as no CI",
                    self.head,
                    limits::CI_UNSURE_SECONDS
                ))),
            ),
            Expected::Nothing | Expected::Unsure { quiet: true, .. } => {
                (limits::CI_NONE_PROBE_SECONDS, Absence::NoCi(None))
            }
        };
        if seconds >= bound { end } else { Absence::Wait }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(text: &str, event: Event, files: &[&str]) -> Applies {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        let subject = Subject {
            target: "main",
            branch: "fix/one",
            files: &files,
        };
        applies(text, event, subject)
    }

    #[test]
    fn a_workflow_applies_by_its_event_target_and_paths() {
        use Applies::{No, Unsure, Yes};
        use Event::{PullRequest, PullRequestTarget, Push};
        let sure = Unsure { paths: false };
        let by_path = Unsure { paths: true };
        for (text, event, want) in [
            ("name: x\non: push\njobs:\n  a: 1\n", PullRequest, No),
            ("on: push\n", Push, Yes),
            ("on: [push, pull_request] # both\n", PullRequest, Yes),
            ("'on':\n- push\n- pull_request\n", PullRequest, Yes),
            (
                "on:\n  pull_request:\n  push:\n    branches: [main]\n",
                PullRequest,
                Yes,
            ),
            ("on:\n  push:\n    branches: [main]\n", Push, No),
            ("on:\n  push:\n    branches:\n    - 'fix/**'\n", Push, Yes),
            ("on:\n  push:\n    tags: ['v*']\n", Push, No),
            ("on:\n  push:\n    paths: [src/**]\n", Push, by_path),
            (
                "on:\n  pull_request:\n    branches: [\n      main,\n      dev,\n    ]\n",
                PullRequest,
                Yes,
            ),
            (
                "on:\n  pull_request:\n    branches: ['**', '!main']\n",
                PullRequest,
                No,
            ),
            (
                "on:\n  pull_request:\n    branches-ignore: [mai?n]\n",
                PullRequest,
                No,
            ),
            (
                "on:\n  pull_request_target:\n    types: [labeled]\n",
                PullRequestTarget,
                No,
            ),
            (
                "on:\n  pull_request:\n    types: [opened, synchronize]\n",
                PullRequest,
                Yes,
            ),
            (
                "on:\n  pull_request:\n    types: [opened]\n",
                PullRequest,
                sure,
            ),
            (
                "on:\n  pull_request:\n    paths:\n      - 'src/**'\n",
                PullRequest,
                No,
            ),
            (
                "on:\n  pull_request:\n    paths: ['**/a.md']\n",
                PullRequest,
                Yes,
            ),
            (
                "on:\n  pull_request:\n    paths-ignore: ['**.md']\n",
                PullRequest,
                No,
            ),
            (
                "on:\n  pull_request:\n    paths-ignore: ['*.md']\n",
                PullRequest,
                Yes,
            ),
            ("on: {pull_request: {}}\n", PullRequest, sure),
            (
                "on:\n  pull_request: &same\n    paths: [a]\n",
                PullRequest,
                by_path,
            ),
            ("jobs: {}\n", PullRequest, sure),
            (
                "on:\n  schedule:\n    - cron: '0 0 * * *'\n  workflow_call:\n    inputs:\n      a:\n        type: string\n",
                PullRequest,
                No,
            ),
        ] {
            assert_eq!(says(text, event, &["docs/a.md"]), want, "{event:?}: {text}");
        }
        let many = vec!["docs/a.md"; FILTERED_FILES];
        let text = "on:\n  pull_request:\n    paths: [src/**]\n";
        assert_eq!(says(text, PullRequest, &many), by_path);
    }

    #[test]
    fn the_evidence_gives_the_bound() {
        let unsure = |paths| vec![("w.yml".to_owned(), Applies::Unsure { paths })];
        let quiet = Earlier {
            comparable: true,
            ..Earlier::default()
        };
        let ran = Earlier {
            ran: ["w.yml".to_owned()].into(),
            ..quiet.clone()
        };
        let other = Earlier {
            other: Some("lint".to_owned()),
            ..Earlier::default()
        };
        let yes = vec![("w.yml".to_owned(), Applies::Yes)];
        let none = Earlier::default();
        for (workflows, earlier, bound, late) in [
            (vec![], &none, 60, false),
            (vec![("w.yml".to_owned(), Applies::No)], &ran, 60, false),
            (unsure(false), &quiet, 60, false),
            (unsure(false), &none, 300, false),
            (unsure(true), &quiet, 300, false),
            (unsure(true), &ran, 300, false),
            (unsure(false), &ran, 900, true),
            (vec![], &other, 900, true),
            // A head before with no runs takes nothing from a workflow that
            // applies.
            (yes, &quiet, 900, true),
        ] {
            let evidence = Evidence {
                head: "h".to_owned(),
                target: "main".to_owned(),
                unread: None,
                refused: Some("a rule".to_owned()),
                expected: expected(&workflows, earlier),
            };
            assert_eq!(evidence.decide(bound - 1, false), Absence::Wait);
            let end = evidence.decide(bound, false);
            assert_eq!(matches!(end, Absence::Late(_)), late, "{evidence:?}");
            let noted = matches!(end, Absence::NoCi(Some(_)));
            assert_eq!(noted, bound == 300, "{evidence:?}");
            let unread = Absence::Unread("a rule".to_owned());
            assert_eq!(evidence.decide(bound, true), unread);
        }
    }
}
