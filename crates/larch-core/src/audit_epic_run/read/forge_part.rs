//! The forge part of `read` (#9217): what became of what the run filed and
//! merged, which its records can't say.
//!
//! It asks for the state of each issue an anomaly was filed as, how each
//! issue the run found was closed, and the first-parent commits of each
//! default branch the run merged into, over the span of its merges. It writes
//! nothing to the forge. An answer the forge can't give is `unknown` or `?`
//! in its row and stops nothing.

use super::{Records, anomalies::filed_issue, body::State, or_none, table};
use crate::implement_epic::{
    forge::{FailureKind, IssueClosure, Resolution, RunForge, RunFuture},
    records::Anomaly,
    reports::parse_follow_ups,
    settings::limits::{CI_POLL_SECONDS, CI_READ_TRIES},
    table::{FoundRow, StepKind, is_change_ref, project_of},
    utc_seconds,
};
use std::collections::{BTreeMap, BTreeSet};

/// How many pages of 100 commits a GitHub first-parent walk reads, by
/// default.
pub const DEFAULT_PAGES: usize = 20;
/// The setting for it, after the settings' prefix.
pub const PAGES_SETTING: &str = "COMMIT_PAGES";
/// The seconds the part may pause, before it asks failed reads again, while
/// the forge answers nothing: a forge that refuses every read must not hold
/// `read` for a pause per issue.
const PAUSE_SECONDS: u64 = 300;

/// The columns of `followups.tsv` and `bugs.tsv`.
const ISSUE_COLUMNS: [&str; 7] = [
    "issue",
    "step",
    "kind",
    "state",
    "closed_as",
    "closed",
    "archived",
];
const MERGE_COLUMNS: [&str; 5] = ["project", "branch", "commit", "time", "run"];
/// The row of an issue the forge can't read, after its step.
const UNREAD: [&str; 5] = ["-", "unknown", "-", "-", "?"];
/// The fewest hex digits a short commit id has.
const SHORT_SHA: usize = 7;

/// The forge as the part asks it: each read counted, and asked again after a
/// failure that may pass.
pub(super) struct Asker<'a, P> {
    forge: &'a dyn RunForge,
    pause: P,
    /// The pauses left until the forge answers a read again, in seconds.
    left: u64,
    asked: usize,
}

impl<'a, P: AsyncFn(u64)> Asker<'a, P> {
    pub(super) const fn new(forge: &'a dyn RunForge, pause: P) -> Self {
        Self {
            forge,
            pause,
            left: PAUSE_SECONDS,
            asked: 0,
        }
    }

    /// The answer of `read`, or `None` when the forge can't give it.
    ///
    /// A failed read is asked again as `/implement-epic`'s are, except one no
    /// second try can change: not found, or refused as it stands. Those are
    /// answers too, and each answer gives the pauses back. However often a
    /// read is tried, it counts once.
    pub(super) async fn ask<'f, T>(&mut self, read: impl Fn() -> RunFuture<'f, T>) -> Option<T> {
        self.asked += 1;
        for tries in 1..=CI_READ_TRIES {
            let answer = match read().await {
                Ok(answer) => Some(answer),
                Err(error)
                    if matches!(
                        error.kind,
                        FailureKind::NotFound
                            | FailureKind::RelatedNotFound
                            | FailureKind::Rejected
                    ) =>
                {
                    None
                }
                Err(_) if tries == CI_READ_TRIES || self.left == 0 => return None,
                Err(_) => {
                    let seconds = CI_POLL_SECONDS.min(self.left);
                    self.left -= seconds;
                    (self.pause)(seconds).await;
                    continue;
                }
            };
            self.left = PAUSE_SECONDS;
            return answer;
        }
        None
    }
}

/// The run's merges into one repository.
struct Merged<'a> {
    project: &'a str,
    since: i64,
    until: i64,
    commits: BTreeSet<&'a str>,
}

/// What the forge said, as `read`'s rows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ForgePart {
    host: String,
    /// Each issue an anomaly was filed as on this host: open or not, `None`
    /// where the forge can't say.
    filed: BTreeMap<String, Option<bool>>,
    /// Whether the epic's `state` block was read, and with it its found
    /// issues.
    state_read: bool,
    followups: Vec<Vec<String>>,
    bugs: Vec<Vec<String>>,
    repositories: usize,
    merges: Vec<Vec<String>>,
    asked: usize,
}

/// Whether a commit id names the full id `sha`, whichever is the short one.
fn names(id: &str, sha: &str) -> bool {
    let (id, sha) = (id.to_ascii_lowercase(), sha.to_ascii_lowercase());
    sha.starts_with(&id) || id.starts_with(&sha)
}

/// The repositories of the timelines' `merged: <PR> <commit>` lines, in the
/// order the run first merged into them.
fn merged_repositories(records: &Records) -> Vec<Merged<'_>> {
    let mut repositories: Vec<Merged<'_>> = Vec::new();
    let entries = records
        .sessions
        .iter()
        .flat_map(|session| session.timeline.iter().flatten())
        .filter(|entry| entry.phase == "merged");
    for entry in entries {
        let mut words = entry.text.split_whitespace();
        let (Some(change), Some(commit)) = (words.next(), words.next()) else {
            continue;
        };
        let is_id =
            commit.len() >= SHORT_SHA && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
        let Some(project) = project_of(change).filter(|_| is_id && is_change_ref(change)) else {
            continue;
        };
        if let Some(known) = repositories
            .iter_mut()
            .find(|known| known.project == project)
        {
            known.since = known.since.min(entry.time);
            known.until = known.until.max(entry.time);
            known.commits.insert(commit);
        } else {
            repositories.push(Merged {
                project,
                since: entry.time,
                until: entry.time,
                commits: BTreeSet::from([commit]),
            });
        }
    }
    repositories.sort_by_key(|repository| repository.since);
    repositories
}

/// The follow-up kind the skill-step records give each issue: the first one,
/// hand-backs before reports.
fn follow_up_kinds(records: &Records) -> BTreeMap<String, String> {
    let mut kinds = BTreeMap::new();
    for slot in 0..2 {
        let cells = records
            .sessions
            .iter()
            .filter_map(|session| session.skill_steps.as_ref())
            .flat_map(|tables| &tables[slot])
            // `follow_ups` is the last column of both tables.
            .filter_map(|row| row.last());
        for item in cells.flat_map(|cell| cell.split(',')) {
            for follow_up in parse_follow_ups(item).unwrap_or_default() {
                kinds.entry(follow_up.issue).or_insert(follow_up.kind);
            }
        }
    }
    kinds
}

/// `state`, `closed_as` and `closed` of an issue the forge read.
fn closure_cells(closure: IssueClosure) -> [String; 3] {
    if closure.open {
        return ["opened", "-", "-"].map(str::to_owned);
    }
    let closed_as = match closure.closed_as {
        Some(Resolution::Completed) => "done",
        Some(Resolution::NotPlanned) => "not-planned",
        Some(Resolution::Duplicate) => "duplicate",
        Some(Resolution::Other) | None => "-",
    };
    // `-` would say it is open.
    let day = closure.closed_at.map_or_else(
        || "?".to_owned(),
        |time| utc_seconds(time).chars().take(10).collect(),
    );
    ["closed".to_owned(), closed_as.to_owned(), day]
}

/// One found issue's cells after its step.
async fn found_cells<P: AsyncFn(u64)>(
    asker: &mut Asker<'_, P>,
    archived: &mut BTreeMap<String, &'static str>,
    issue: &str,
    kind: Option<&String>,
) -> Vec<String> {
    let forge = asker.forge;
    let Some(closure) = asker.ask(|| forge.issue_closure(issue)).await else {
        return UNREAD.map(str::to_owned).to_vec();
    };
    let project = project_of(issue).unwrap_or_default();
    let known = archived.get(project).copied();
    let archive = if let Some(known) = known {
        known
    } else {
        let answer = asker.ask(|| forge.repo_archived(project)).await.flatten();
        let cell = answer.map_or("?", |yes| if yes { "yes" } else { "no" });
        archived.insert(project.to_owned(), cell);
        cell
    };
    let mut cells = vec![kind.map_or("-", String::as_str).to_owned()];
    cells.extend(closure_cells(closure));
    cells.push(archive.to_owned());
    cells
}

/// `merges.tsv`'s rows of one repository.
async fn merge_rows<P: AsyncFn(u64)>(
    asker: &mut Asker<'_, P>,
    merged: &Merged<'_>,
    pages: usize,
) -> Vec<Vec<String>> {
    let (forge, project) = (asker.forge, merged.project);
    let row = |cells: [&str; 4]| {
        let mut row = vec![project.to_owned()];
        row.extend(cells.map(str::to_owned));
        row
    };
    let branch = asker
        .ask(|| forge.settings(project))
        .await
        .map(|settings| settings.default_branch)
        .filter(|branch| !branch.is_empty());
    let Some(branch) = branch else {
        return vec![row(["?"; 4])];
    };
    let (since, until) = (merged.since, merged.until);
    let commits = asker
        .ask(|| forge.first_parent_commits(project, &branch, since, until, pages))
        .await;
    let Some(commits) = commits else {
        return vec![row(["?"; 4])];
    };
    if commits.is_empty() {
        return vec![row([&branch, "-", "-", "-"])];
    }
    commits
        .iter()
        .map(|commit| {
            let run = merged.commits.iter().any(|id| names(id, &commit.sha));
            row([
                &branch,
                &commit.sha,
                &utc_seconds(commit.time),
                if run { "yes" } else { "no" },
            ])
        })
        .collect()
}

impl ForgePart {
    /// Ask `forge`, on `host`, about `records`. A GitHub first-parent walk
    /// reads at most `pages` pages; `pause` waits a number of seconds before
    /// a failed read is asked again.
    pub async fn ask(
        forge: &dyn RunForge,
        host: &str,
        records: &Records,
        pages: usize,
        pause: impl AsyncFn(u64),
    ) -> Self {
        let mut asker = Asker::new(forge, pause);
        let mut part = Self {
            host: host.to_owned(),
            ..Self::default()
        };
        let filed: BTreeSet<String> = records
            .sessions
            .iter()
            .flat_map(|session| session.anomalies.iter().flatten())
            .filter_map(|entry| part.reference_here(entry))
            .collect();
        for issue in filed {
            let open = asker.ask(|| forge.read_issue(&issue)).await;
            part.filed.insert(issue, open.map(|issue| issue.open));
        }
        if let State::Read(state) = &records.body.state {
            part.state_read = true;
            let kinds = follow_up_kinds(records);
            let mut archived = BTreeMap::new();
            for FoundRow {
                issue, found_in, ..
            } in &state.found
            {
                let of_skill = state
                    .table
                    .get(found_in)
                    .is_some_and(|step| step.kind == StepKind::Skill);
                let kind = kinds.get(issue).filter(|_| of_skill);
                let mut row = vec![issue.clone(), found_in.clone()];
                row.extend(found_cells(&mut asker, &mut archived, issue, kind).await);
                if of_skill {
                    part.followups.push(row);
                } else {
                    part.bugs.push(row);
                }
            }
        }
        for merged in merged_repositories(records) {
            part.repositories += 1;
            part.merges
                .extend(merge_rows(&mut asker, &merged, pages).await);
        }
        part.asked = asker.asked;
        part
    }

    /// The issue an anomaly was filed as, unless its URL is on another host:
    /// the same reference here is another issue.
    fn reference_here(&self, entry: &Anomaly) -> Option<String> {
        filed_issue(entry)
            .filter(|issue| issue.host.as_ref().is_none_or(|host| *host == self.host))
            .map(|issue| issue.reference)
    }

    /// The `state` of the issue an anomaly was filed as.
    #[must_use]
    pub fn anomaly_state(&self, entry: &Anomaly) -> &'static str {
        let open = self
            .reference_here(entry)
            .and_then(|issue| self.filed.get(&issue).copied().flatten());
        match open {
            Some(true) => "opened",
            Some(false) => "closed",
            None => "unknown",
        }
    }

    /// The part's own tables, by file name.
    #[must_use]
    pub fn tables(&self) -> [(&'static str, String); 3] {
        [
            (
                "followups.tsv",
                table(&ISSUE_COLUMNS, self.followups.iter().cloned()),
            ),
            ("bugs.tsv", table(&ISSUE_COLUMNS, self.bugs.iter().cloned())),
            (
                "merges.tsv",
                table(&MERGE_COLUMNS, self.merges.iter().cloned()),
            ),
        ]
    }

    /// The part's lines, after the records' counts.
    #[must_use]
    pub fn counts(&self) -> Vec<String> {
        vec![
            format!(
                "merges {}",
                or_none(self.repositories > 0, self.repositories)
            ),
            format!(
                "followups {}",
                or_none(self.state_read, self.followups.len())
            ),
            format!("bugs {}", or_none(self.state_read, self.bugs.len())),
            format!("asked {}", self.asked),
        ]
    }
}
