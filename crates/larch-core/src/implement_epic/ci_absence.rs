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

/// What brought a PR its head, as the activity of a `pull_request` event.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Activity {
    /// The PR was opened with it.
    Opened,
    /// It was pushed to the open PR.
    Synchronize,
    #[default]
    Unknown,
}

/// The change a workflow's filters are asked about.
#[derive(Clone, Copy, Debug)]
pub struct Subject<'a> {
    pub target: &'a str,
    pub branch: &'a str,
    pub activity: Activity,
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
        // A landing marks a draft ready, and a PR can be opened again: a
        // workflow that takes one of these may run whatever brought the head.
        (Event::PullRequest | Event::PullRequestTarget, "types") => {
            let has = |kind: &str| values.iter().any(|value| value == kind);
            let (opened, synchronize) = (has("opened"), has("synchronize"));
            let (brought, unsure) = match subject.activity {
                Activity::Opened => (opened, false),
                Activity::Synchronize => (synchronize, false),
                Activity::Unknown => (opened && synchronize, opened || synchronize),
            };
            if brought {
                Some(true)
            } else if unsure || has("reopened") || has("ready_for_review") {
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

/// `text`, which may hold names a PR's author chose, with no control
/// characters: it is printed on lines others read.
fn printable(text: &str) -> String {
    text.chars().filter(|found| !found.is_control()).collect()
}

/// A workflow judged for one event at a head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Workflow {
    pub event: Event,
    pub file: File,
    pub applies: Applies,
}

/// A workflow's file: its path and its blob.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct File {
    pub path: String,
    pub blob: String,
}

/// What the PR's earlier heads into the same target show.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Earlier {
    /// The workflow files at the head that is comparable: it was pushed to
    /// the open PR, as this head was, and stood long enough for its checks to
    /// register. None where no head is.
    pub comparable: BTreeSet<File>,
    /// The events and files of the workflows that ran at a head pushed so.
    pub ran: BTreeSet<(String, File)>,
    /// The events and paths of those that ran at one whose files can't be
    /// read.
    pub unread: BTreeSet<(String, String)>,
    /// A check or status of another provider at any of them, or a run of
    /// GitHub's own at one pushed so, that this head does not have.
    pub other: Option<String>,
    /// A run of GitHub's own at a head not pushed so: it may be made once a
    /// PR.
    pub once: Option<String>,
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
    /// Nothing else shows checks to come, and this can't be read.
    Unread(String),
}

impl Expected {
    /// A check or workflow that `target` requires.
    #[must_use]
    pub fn required(target: &str, name: &str) -> Self {
        Self::Checks(printable(&format!("{target} requires {name}")))
    }
}

/// What the workflows and the earlier heads, or what of them can't be read,
/// make expected.
#[must_use]
pub fn expected(workflows: &[Workflow], earlier: Result<&Earlier, String>) -> Expected {
    let checks = |what: String| Expected::Checks(printable(&what));
    let mut applying = workflows.iter().filter(|one| one.applies == Applies::Yes);
    if let Some(Workflow { file, .. }) = applying.next() {
        return checks(format!("the workflow {} applies", file.path));
    }
    let earlier = match earlier {
        Ok(earlier) => earlier,
        Err(what) => return Expected::Unread(what),
    };
    if let Some(name) = &earlier.other {
        return checks(format!("an earlier head had the check {name}"));
    }
    // Each with whether its path filter keeps an earlier head from speaking
    // of it.
    let unsure: Vec<(&Workflow, bool)> = workflows
        .iter()
        .filter_map(|one| match one.applies {
            Applies::Unsure { paths } => Some((one, paths)),
            _ => None,
        })
        .collect();
    let ran = |(one, paths): &&(&Workflow, bool)| {
        let run = (one.event.as_str().to_owned(), one.file.clone());
        !paths && earlier.ran.contains(&run)
    };
    if let Some((one, _)) = unsure.iter().find(ran) {
        return checks(format!(
            "the workflow {} ran at an earlier head",
            one.file.path
        ));
    }
    let unread = |(one, paths): &&(&Workflow, bool)| {
        let run = (one.event.as_str().to_owned(), one.file.path.clone());
        !paths && earlier.unread.contains(&run)
    };
    if let Some((one, _)) = unsure.iter().find(unread) {
        let what = format!("the file of {} at an earlier head", one.file.path);
        return Expected::Unread(printable(&format!("{what} can't be read")));
    }
    if let Some(name) = &earlier.once {
        return Expected::Unsure {
            what: printable(name),
            quiet: false,
        };
    }
    let Some((first, _)) = unsure.first() else {
        return Expected::Nothing;
    };
    Expected::Unsure {
        what: printable(&first.file.path),
        quiet: unsure
            .iter()
            .all(|(one, paths)| !paths && earlier.comparable.contains(&one.file)),
    }
}

/// What a read of the target's requirements could not show.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Unshown {
    /// What of them could not be read by any route.
    pub unread: Option<String>,
    /// What the forge refused to show whole. It enforces this on an ordinary
    /// merge; a privileged one could bypass it.
    pub refused: Option<String>,
}

impl Unshown {
    /// What keeps a merge from being decided on; a `privileged` one needs
    /// every requirement it could bypass.
    #[must_use]
    pub fn stops(&self, privileged: bool) -> Option<&String> {
        let refused = self.refused.as_ref().filter(|_| privileged);
        self.unread.as_ref().or(refused)
    }
}

/// The evidence at one head, read once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    /// The PR's head as it was read.
    pub head: String,
    /// The branch the PR targets, whose requirements count.
    pub target: String,
    pub unshown: Unshown,
    /// The checks there at the head, as [`super::ci::given`] names them, which
    /// `expected` leaves out.
    pub present: BTreeSet<(String, bool)>,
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

    /// Whether it saw what the latest read of its head did: `unshown` of the
    /// requirements, and the checks `present`, each one left out.
    #[must_use]
    pub fn saw(&self, unshown: &Unshown, present: &BTreeSet<(String, bool)>) -> bool {
        self.unshown == *unshown && self.present == *present
    }

    /// Decide after `seconds` with no check at the head. A `privileged` merge
    /// needs every requirement it could bypass.
    #[must_use]
    pub fn decide(&self, seconds: u64, privileged: bool) -> Absence {
        if let Some(what) = self.unshown.stops(privileged) {
            return Absence::Unread(what.clone());
        }
        let (bound, end) = match &self.expected {
            Expected::Unread(what) => return Absence::Unread(what.clone()),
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
    use crate::implement_epic::ci::{self, Check, CheckState, Conclusion};

    fn says(text: &str, event: Event, files: &[&str]) -> Applies {
        says_after(Activity::Unknown, text, event, files)
    }

    fn says_after(activity: Activity, text: &str, event: Event, files: &[&str]) -> Applies {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        let subject = Subject {
            target: "main",
            branch: "fix/one",
            activity,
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
    fn types_are_judged_by_what_brought_the_head() {
        use Activity::{Opened, Synchronize, Unknown};
        use Applies::{No, Yes};
        let sure = Applies::Unsure { paths: false };
        for (types, opened, synchronize, unknown) in [
            ("opened", Yes, No, sure),
            ("synchronize", No, Yes, sure),
            ("opened, synchronize", Yes, Yes, Yes),
            ("synchronize, ready_for_review", sure, Yes, sure),
            ("reopened", sure, sure, sure),
            ("labeled", No, No, No),
        ] {
            let text = format!("on:\n  pull_request:\n    types: [{types}]\n");
            for (activity, want) in [
                (Opened, opened),
                (Synchronize, synchronize),
                (Unknown, unknown),
            ] {
                let says = says_after(activity, &text, Event::PullRequest, &["a"]);
                assert_eq!(says, want, "{activity:?}: {types}");
            }
        }
    }

    fn file(blob: &str) -> File {
        File {
            path: "w.yml".to_owned(),
            blob: blob.to_owned(),
        }
    }

    fn workflow(applies: Applies) -> Vec<Workflow> {
        vec![Workflow {
            event: Event::PullRequest,
            file: file("b1"),
            applies,
        }]
    }

    fn ran(event: &str, blob: &str) -> Earlier {
        Earlier {
            comparable: [file(blob)].into(),
            ran: [(event.to_owned(), file(blob))].into(),
            ..Earlier::default()
        }
    }

    #[test]
    fn the_evidence_gives_the_bound() {
        let unsure = |paths| workflow(Applies::Unsure { paths });
        let quiet = |blob: &str| Earlier {
            comparable: [file(blob)].into(),
            ..Earlier::default()
        };
        let ran_here = ran("pull_request", "b1");
        let other = Earlier {
            other: Some("lint".to_owned()),
            ..Earlier::default()
        };
        let once = Earlier {
            once: Some("dynamic/review".to_owned()),
            ..Earlier::default()
        };
        let none = Earlier::default();
        for (workflows, earlier, bound, late) in [
            (vec![], &none, 60, false),
            (workflow(Applies::No), &ran_here, 60, false),
            (unsure(false), &quiet("b1"), 60, false),
            // The file was not there, or not the same.
            (unsure(false), &quiet("b0"), 300, false),
            (unsure(false), &ran("pull_request", "b0"), 300, false),
            (unsure(false), &none, 300, false),
            (unsure(true), &quiet("b1"), 300, false),
            (unsure(true), &ran_here, 300, false),
            (unsure(false), &ran_here, 900, true),
            // A run by hand is no run for the PR.
            (unsure(false), &ran("workflow_dispatch", "b1"), 60, false),
            (vec![], &other, 900, true),
            (vec![], &once, 300, false),
            // A head before with no runs takes nothing from a workflow that
            // applies.
            (workflow(Applies::Yes), &quiet("b1"), 900, true),
        ] {
            let evidence = Evidence {
                head: "h".to_owned(),
                target: "main".to_owned(),
                unshown: Unshown {
                    unread: None,
                    refused: Some("a rule".to_owned()),
                },
                present: BTreeSet::new(),
                expected: expected(&workflows, Ok(earlier)),
            };
            assert_eq!(evidence.decide(bound - 1, false), Absence::Wait);
            let end = evidence.decide(bound, false);
            assert_eq!(matches!(end, Absence::Late(_)), late, "{evidence:?}");
            let noted = matches!(end, Absence::NoCi(Some(_)));
            assert_eq!(noted, bound == 300, "{evidence:?}");
            let unread = Absence::Unread("a rule".to_owned());
            assert_eq!(evidence.decide(bound, true), unread);
            let shown = Unshown::default();
            assert!(evidence.is_of("H", "main") && !evidence.is_of("h", "dev"));
            let none = BTreeSet::new();
            assert!(evidence.saw(&evidence.unshown, &none));
            assert!(!evidence.saw(&shown, &none), "a rule was refused");
            let scan = BTreeSet::from([("check-7".to_owned(), true)]);
            assert!(!evidence.saw(&evidence.unshown, &scan), "one registered");
        }
    }

    #[test]
    fn evidence_tells_an_ended_check_from_a_running_one() {
        let given = |state| {
            let scan = ci::missing_check("scan".to_owned());
            ci::given(&[Check { state, ..scan }])
        };
        let evidence = Evidence {
            head: "h".to_owned(),
            target: "main".to_owned(),
            unshown: Unshown::default(),
            present: given(CheckState::Pending),
            expected: Expected::Nothing,
        };
        let saw = |state| evidence.saw(&Unshown::default(), &given(state));
        assert!(saw(CheckState::Pending) && saw(CheckState::Running));
        for end in [Conclusion::Failure, Conclusion::Success] {
            assert!(!saw(CheckState::Done(end)), "{end:?}");
        }
    }

    #[test]
    fn an_unread_history_stops_only_where_nothing_else_applies() {
        let unread = || Err("the earlier heads".to_owned());
        let applies = expected(&workflow(Applies::Yes), unread());
        assert!(matches!(applies, Expected::Checks(_)), "{applies:?}");
        for workflows in [vec![], workflow(Applies::Unsure { paths: false })] {
            let what = "the earlier heads".to_owned();
            assert_eq!(expected(&workflows, unread()), Expected::Unread(what));
        }
    }

    #[test]
    fn names_lose_their_control_characters() {
        let mut named = workflow(Applies::Yes);
        named[0].file.path = "a\n\tb.yml".to_owned();
        let what = "the workflow ab.yml applies".to_owned();
        let earlier = Earlier::default();
        assert_eq!(expected(&named, Ok(&earlier)), Expected::Checks(what));
        let what = "main requires x".to_owned();
        assert_eq!(Expected::required("main", "\rx"), Expected::Checks(what));
    }
}
