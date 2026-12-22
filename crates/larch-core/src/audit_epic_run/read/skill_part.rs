//! The skill-since part of `read` (#9218): each session beside the history of
//! the skill it ran, so an audit can tell what has been fixed since.
//!
//! It reads larch's own repository on GitHub, whatever the audited epic's
//! forge: the release, projection and source commit each session recorded,
//! the default branch's commit at each session's start, and the later commits
//! to `/implement-epic`'s paths, each marked against the anomalies the runs
//! logged. It writes nothing to the forge. What upstream can't say is `?` and
//! stops nothing.

use super::{
    Records, Session,
    anomalies::filed_issue,
    forge_part::Asker,
    mentions::{GITHUB_HOST, Mention, mentions},
    table,
};
use crate::{
    GitHubRepositoryRef,
    audit_epic_run::RunFacts,
    implement_epic::{
        blocks::key_started,
        forge::{BranchCommit, ForgeKind, RunForge},
        parse_utc,
        skill_paths::is_skill_path,
        utc_seconds,
    },
};
use std::collections::{BTreeMap, BTreeSet};

/// The repository `/implement-epic` ships from.
pub const DEFAULT_UPSTREAM: &str = "zhupanov/larch";
/// The setting that names another, after the settings' prefix.
pub const UPSTREAM_SETTING: &str = "UPSTREAM";
/// The end of a walk that takes every later commit: the year 9999's.
const FOREVER: i64 = 253_402_300_799;

const SKILL_COLUMNS: [&str; 7] = [
    "session",
    "version",
    "projection",
    "source",
    "source_time",
    "main",
    "main_time",
];
const COMMIT_COLUMNS: [&str; 7] = ["commit", "time", "title", "closes", "refers", "mark", "why"];
const ISSUE_COLUMNS: [&str; 2] = ["issue", "state"];
const MARK_COLUMNS: [&str; 5] = ["commit", "mark", "key", "session", "anomaly"];

/// The mark of a commit that closes an anomaly's issue.
pub const EXPLICIT_FIX: &str = "explicit fix";
/// The mark of one that, short of that, names the epic or such an issue.
pub const WORTH_A_LOOK: &str = "worth a look";

/// The setting's value as `owner/repo`.
#[must_use]
pub fn upstream(text: &str) -> Option<String> {
    let (owner, name) = text.split_once('/')?;
    GitHubRepositoryRef::new(owner, name).ok()?;
    Some(text.to_owned())
}

/// What the part found, as `read`'s rows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SkillPart {
    skills: Vec<Vec<String>>,
    commits: Commits,
    issues: Vec<Vec<String>>,
    marks: Vec<Vec<String>>,
}

/// The later commits' rows.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum Commits {
    /// No session, so nothing is later than one.
    #[default]
    NoBaseline,
    Unread,
    Read(Vec<Vec<String>>),
}

/// A session and the skill it ran.
struct Ran<'a> {
    session: &'a str,
    start: Option<i64>,
    /// The release, projection and source commit it recorded.
    skill: Option<&'a [String; 3]>,
}

impl<'a> Ran<'a> {
    fn of(session: &'a Session) -> Self {
        Self {
            session: &session.key,
            start: key_started(&session.key).and_then(|start| parse_utc(&start)),
            skill: session
                .costs
                .as_ref()
                .filter(|costs| !costs.old)
                .and_then(|costs| costs.lines.skill.as_ref()),
        }
    }

    /// Its `skills.tsv` row, given each source commit's time and the default
    /// branch's commit at its start.
    fn row(&self, times: &BTreeMap<&str, i64>, main: Option<&BranchCommit>) -> Vec<String> {
        let mut row = vec![self.session.to_owned()];
        row.extend(
            self.skill
                .map_or_else(|| ["-", "-", "-"].map(str::to_owned), Clone::clone),
        );
        let source_time = self.source().map_or_else(
            || "-".to_owned(),
            |source| time_cell(times.get(source).copied()),
        );
        row.push(source_time);
        row.push(main.map_or_else(|| "?".to_owned(), |commit| commit.sha.clone()));
        row.push(time_cell(main.map(|commit| commit.time)));
        row
    }

    fn source(&self) -> Option<&'a str> {
        self.skill
            .map(|[_, _, source]| source.as_str())
            .filter(|source| !matches!(*source, "" | "-"))
    }
}

fn time_cell(time: Option<i64>) -> String {
    time.map_or_else(|| "?".to_owned(), utc_seconds)
}

/// An issue anomalies were filed as, with those anomalies.
struct Filed {
    host: String,
    reference: String,
    anomalies: Vec<(String, String)>,
}

/// One piece of evidence: the mark it gives, its key, and the anomalies it
/// matches, none where it is the epic that is named.
struct Piece<'a> {
    mark: &'static str,
    key: String,
    anomalies: &'a [(String, String)],
}

impl Piece<'_> {
    fn why(&self) -> String {
        if self.anomalies.is_empty() {
            return self.key.clone();
        }
        let named: Vec<String> = self
            .anomalies
            .iter()
            .map(|(session, entry)| format!("{session} {entry}"))
            .collect();
        format!("{}: {}", self.key, named.join(", "))
    }
}

/// What a commit's evidence is judged against.
struct Judge<'a> {
    upstream: &'a str,
    epic: &'a str,
    epic_host: &'a str,
    filed: Vec<Filed>,
    /// What each issue's title and body name, by its lowercase reference;
    /// one that can't be read is not there.
    texts: BTreeMap<String, Vec<Mention>>,
}

impl<'a> Judge<'a> {
    fn new(facts: &'a RunFacts, upstream: &'a str, records: &Records) -> Self {
        let epic_host = match facts.forge {
            ForgeKind::GitHub => GITHUB_HOST,
            ForgeKind::GitLab => &facts.host,
        };
        let mut filed: Vec<Filed> = Vec::new();
        for session in &records.sessions {
            for entry in session.anomalies.iter().flatten() {
                let Some(issue) = filed_issue(entry) else {
                    continue;
                };
                let host = issue.host.unwrap_or_else(|| epic_host.to_owned());
                let anomaly = (session.key.clone(), entry.entry.clone());
                let known = filed.iter_mut().find(|known| {
                    known.host == host && known.reference.eq_ignore_ascii_case(&issue.reference)
                });
                if let Some(known) = known {
                    known.anomalies.push(anomaly);
                } else {
                    filed.push(Filed {
                        host,
                        reference: issue.reference,
                        anomalies: vec![anomaly],
                    });
                }
            }
        }
        Self {
            upstream,
            epic: &facts.epic,
            epic_host,
            filed,
            texts: BTreeMap::new(),
        }
    }

    /// An issue as the tables write it: the upstream repository's own by its
    /// number alone.
    fn shown(&self, reference: &str) -> String {
        match reference.split_once('#') {
            Some((project, number)) if project.eq_ignore_ascii_case(self.upstream) => {
                format!("#{number}")
            }
            _ => reference.to_owned(),
        }
    }

    fn names_epic(&self, named: &[Mention]) -> bool {
        named
            .iter()
            .any(|mention| mention.names(self.epic_host, self.epic))
    }

    /// The mark of a commit and every piece of evidence, the explicit fixes
    /// first, given what its message names, and the issues it closes and names
    /// besides. The first piece gives the commit its mark; the others stay,
    /// since a figure over some of the sessions may have to do without it.
    fn mark(
        &self,
        named: &[Mention],
        closes: &[String],
        refers: &[String],
    ) -> (&'static str, Vec<Piece<'_>>) {
        let texts = |issues: &[String]| -> Vec<(String, &[Mention])> {
            issues
                .iter()
                .filter_map(|issue| {
                    let text = self.texts.get(&issue.to_ascii_lowercase())?;
                    Some((issue.clone(), text.as_slice()))
                })
                .collect()
        };
        let mut pieces = Vec::new();
        let mut unfixed = Vec::new();
        for filed in &self.filed {
            let before = pieces.len();
            let settled_by = |named: &[Mention]| {
                named
                    .iter()
                    .any(|mention| mention.closes && mention.names(&filed.host, &filed.reference))
            };
            if settled_by(named) {
                pieces.push(Piece {
                    mark: EXPLICIT_FIX,
                    key: filed.reference.clone(),
                    anomalies: &filed.anomalies,
                });
            }
            for (issue, text) in texts(closes) {
                // An issue that says it closes itself adds nothing.
                if settled_by(text) && !issue.eq_ignore_ascii_case(&filed.reference) {
                    pieces.push(Piece {
                        mark: EXPLICIT_FIX,
                        key: format!("{} by {}", filed.reference, self.shown(&issue)),
                        anomalies: &filed.anomalies,
                    });
                }
            }
            if pieces.len() == before {
                unfixed.push(filed);
            }
        }
        let texts: Vec<(String, &[Mention])> =
            texts(closes).into_iter().chain(texts(refers)).collect();
        if self.names_epic(named) {
            pieces.push(Piece {
                mark: WORTH_A_LOOK,
                key: format!("the commit names {}", self.epic),
                anomalies: &[],
            });
        }
        for (issue, text) in &texts {
            // The epic's own text names the epic.
            let is_epic = self.epic_host == GITHUB_HOST && issue.eq_ignore_ascii_case(self.epic);
            if !is_epic && self.names_epic(text) {
                pieces.push(Piece {
                    mark: WORTH_A_LOOK,
                    key: format!("{} names {}", self.shown(issue), self.epic),
                    anomalies: &[],
                });
            }
        }
        for filed in unfixed {
            let named = std::iter::once(named)
                .chain(texts.iter().map(|(_, text)| *text))
                .flatten()
                .any(|mention| mention.names(&filed.host, &filed.reference));
            if named {
                pieces.push(Piece {
                    mark: WORTH_A_LOOK,
                    key: format!("names {}", filed.reference),
                    anomalies: &filed.anomalies,
                });
            }
        }
        let mark = pieces.first().map_or("-", |piece| piece.mark);
        (mark, pieces)
    }
}

/// The distinct issues `named` closes, and the others it names on GitHub.
fn issues_of(named: &[Mention]) -> [Vec<String>; 2] {
    let mut seen = BTreeSet::new();
    [true, false].map(|closes| {
        named
            .iter()
            .filter(|mention| mention.is_github() && mention.closes == closes)
            .filter(|mention| seen.insert(mention.reference.to_ascii_lowercase()))
            .map(|mention| mention.reference.clone())
            .collect()
    })
}

/// A commit's title: its message's first line, or, for the merge of a PR, the
/// PR's title on the next.
fn title(message: &str) -> &str {
    let mut lines = message
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    let merges = first
        .strip_prefix("Merge pull request #")
        .and_then(|rest| rest.split_once(" from "))
        .is_some_and(|(number, _)| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        });
    if merges {
        lines.next().unwrap_or(first)
    } else {
        first
    }
}

/// Upstream, as the part asks it.
struct Upstream<'a, P> {
    asker: Asker<'a, P>,
    forge: &'a dyn RunForge,
    project: &'a str,
}

impl<P: AsyncFn(u64)> Upstream<'_, P> {
    async fn default_branch(&mut self) -> Option<String> {
        let (forge, project) = (self.forge, self.project);
        self.asker
            .ask(|| forge.settings(project))
            .await
            .map(|settings| settings.default_branch)
            .filter(|branch| !branch.is_empty())
    }

    /// The committer time of each source commit `ran` recorded that upstream
    /// has.
    async fn source_times<'r>(&mut self, ran: &[Ran<'r>]) -> BTreeMap<&'r str, i64> {
        let (forge, project) = (self.forge, self.project);
        let sources: BTreeSet<&str> = ran
            .iter()
            .filter_map(Ran::source)
            // The cell is a comment's text: only a commit's id is asked for.
            .filter(|source| source.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .collect();
        let mut times = BTreeMap::new();
        for source in sources {
            if let Some(read) = self.asker.ask(|| forge.read_commit(project, source)).await {
                times.insert(source, read.commit.time);
            }
        }
        times
    }

    /// The commits of `branch`'s first-parent history from `since`, oldest
    /// first, led by the one before them, where upstream can say it, when a
    /// session started before them all. The branch is read once and walked
    /// from the commit it named, since it may move between two reads.
    async fn history(
        &mut self,
        branch: &str,
        since: i64,
        earliest: i64,
        pages: usize,
    ) -> Option<Vec<BranchCommit>> {
        let (forge, project) = (self.forge, self.project);
        let head = self
            .asker
            .ask(|| forge.read_commit(project, branch))
            .await?
            .commit;
        let mut commits = self
            .asker
            .ask(|| forge.first_parent_commits(project, &head.sha, since, FOREVER, pages))
            .await?;
        let Some(first) = commits.first() else {
            return Some(vec![head]);
        };
        if first.time > earliest
            && let Some(before) = first.parents.first().cloned()
        {
            let read = self.asker.ask(|| forge.read_commit(project, &before)).await;
            commits.splice(0..0, read.map(|read| read.commit));
        }
        Some(commits)
    }

    /// The commits among `commits` that touch the skill's paths; `None` when
    /// upstream can't say it of each.
    async fn of_skill<'c>(
        &mut self,
        commits: impl Iterator<Item = &'c BranchCommit>,
    ) -> Option<Vec<&'c BranchCommit>> {
        let (forge, project) = (self.forge, self.project);
        let mut kept = Vec::new();
        for commit in commits {
            let read = self
                .asker
                .ask(|| forge.read_commit(project, &commit.sha))
                .await?;
            if read.files.iter().any(|file| is_skill_path(file)) {
                kept.push(commit);
            } else if !read.whole {
                return None;
            }
        }
        Some(kept)
    }
}

impl SkillPart {
    /// Ask `forge`, GitHub's, for the history of `upstream` that `records`
    /// needs. The first-parent walk reads at most `pages` pages; `pause` waits
    /// a number of seconds before a failed read is asked again.
    pub async fn ask(
        forge: &dyn RunForge,
        facts: &RunFacts,
        upstream: &str,
        records: &Records,
        pages: usize,
        pause: impl AsyncFn(u64),
    ) -> Self {
        let ran: Vec<Ran<'_>> = records.sessions.iter().map(Ran::of).collect();
        let Some(earliest) = ran.iter().filter_map(|ran| ran.start).min() else {
            return Self::unread(records);
        };
        let mut from = Upstream {
            asker: Asker::new(forge, pause),
            forge,
            project: upstream,
        };
        // Without this first answer no other read is worth its pauses.
        let Some(branch) = from.default_branch().await else {
            return Self::unread(records);
        };
        let times = from.source_times(&ran).await;
        let baseline = ran
            .iter()
            .filter_map(|ran| {
                let source = ran.source().and_then(|source| times.get(source).copied());
                source.or(ran.start)
            })
            .min()
            .unwrap_or(earliest);
        let history = from
            .history(&branch, baseline.min(earliest), earliest, pages)
            .await;
        let at = |start: Option<i64>| {
            let start = start?;
            let commits = history.as_ref()?;
            commits.iter().rev().find(|commit| commit.time <= start)
        };
        let mut part = Self {
            skills: ran
                .iter()
                .map(|ran| ran.row(&times, at(ran.start)))
                .collect(),
            commits: Commits::Unread,
            ..Self::default()
        };
        let Some(history) = &history else {
            return part;
        };
        let later = history.iter().filter(|commit| commit.time > baseline);
        if let Some(commits) = from.of_skill(later).await {
            part.mark(&mut from, Judge::new(facts, upstream, records), &commits)
                .await;
        }
        part
    }

    /// The part when upstream can't be read at all.
    #[must_use]
    pub fn unread(records: &Records) -> Self {
        Self {
            skills: records
                .sessions
                .iter()
                .map(|session| Ran::of(session).row(&BTreeMap::new(), None))
                .collect(),
            commits: if records.sessions.is_empty() {
                Commits::NoBaseline
            } else {
                Commits::Unread
            },
            ..Self::default()
        }
    }

    /// Read the issues `commits` close and name, and mark each commit.
    async fn mark<P: AsyncFn(u64)>(
        &mut self,
        from: &mut Upstream<'_, P>,
        mut judge: Judge<'_>,
        commits: &[&BranchCommit],
    ) {
        let forge = from.forge;
        let mut asked = BTreeSet::new();
        let mut read = Vec::new();
        for commit in commits {
            let named = mentions(&commit.message, judge.upstream);
            let [closes, refers] = issues_of(&named);
            for issue in closes.iter().chain(&refers) {
                if !asked.insert(issue.to_ascii_lowercase()) {
                    continue;
                }
                let answer = from.asker.ask(|| forge.read_issue(issue)).await;
                let state = match &answer {
                    Some(answer) if answer.open => "opened",
                    Some(_) => "closed",
                    None => "unknown",
                };
                self.issues.push(vec![judge.shown(issue), state.to_owned()]);
                if let Some(answer) = answer {
                    let home = issue.split('#').next().unwrap_or_default();
                    let text = format!("{}\n{}", answer.title, answer.body);
                    judge
                        .texts
                        .insert(issue.to_ascii_lowercase(), mentions(&text, home));
                }
            }
            read.push((*commit, named, closes, refers));
        }
        let mut rows = Vec::new();
        for (commit, named, closes, refers) in read {
            let (mark, pieces) = judge.mark(&named, &closes, &refers);
            let shown = |issues: &[String]| {
                let shown: Vec<String> = issues.iter().map(|issue| judge.shown(issue)).collect();
                shown.join(",")
            };
            let why: Vec<String> = pieces.iter().map(Piece::why).collect();
            rows.push(vec![
                commit.sha.clone(),
                utc_seconds(commit.time),
                title(&commit.message).to_owned(),
                shown(&closes),
                shown(&refers),
                mark.to_owned(),
                why.join("; "),
            ]);
            for piece in &pieces {
                let row = |session: &str, anomaly: &str| {
                    [&commit.sha, piece.mark, &piece.key, session, anomaly]
                        .map(str::to_owned)
                        .to_vec()
                };
                if piece.anomalies.is_empty() {
                    self.marks.push(row("-", "-"));
                }
                let matched = piece.anomalies.iter();
                self.marks
                    .extend(matched.map(|(session, entry)| row(session, entry)));
            }
        }
        self.commits = Commits::Read(rows);
    }

    /// The part's tables, by file name.
    #[must_use]
    pub fn tables(&self) -> [(&'static str, String); 4] {
        let commits = match &self.commits {
            Commits::NoBaseline => Vec::new(),
            Commits::Unread => vec![vec!["?".to_owned(); COMMIT_COLUMNS.len()]],
            Commits::Read(rows) => rows.clone(),
        };
        [
            (
                "skills.tsv",
                table(&SKILL_COLUMNS, self.skills.iter().cloned()),
            ),
            ("skill-commits.tsv", table(&COMMIT_COLUMNS, commits)),
            (
                "skill-issues.tsv",
                table(&ISSUE_COLUMNS, self.issues.iter().cloned()),
            ),
            (
                "skill-marks.tsv",
                table(&MARK_COLUMNS, self.marks.iter().cloned()),
            ),
        ]
    }

    /// The part's line, after the forge part's.
    #[must_use]
    pub fn count(&self) -> String {
        match &self.commits {
            Commits::NoBaseline => "skills none".to_owned(),
            Commits::Unread => "skills ?".to_owned(),
            Commits::Read(rows) => format!("skills {}", rows.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{title, upstream};

    #[test]
    fn a_merge_commits_title_is_its_prs() {
        for (message, shown) in [
            ("One (#3)\n\nBody", "One (#3)"),
            (
                "Merge pull request #3 from acme/x\n\nThe PR's title\n",
                "The PR's title",
            ),
            (
                "Merge pull request #3 from acme/x",
                "Merge pull request #3 from acme/x",
            ),
            (
                "Merge pull request #x from y\nz",
                "Merge pull request #x from y",
            ),
            ("\n\n", ""),
        ] {
            assert_eq!(title(message), shown, "{message:?}");
        }
    }

    #[test]
    fn the_upstream_setting_is_one_repository() {
        assert_eq!(
            upstream("acme/larch-fork").as_deref(),
            Some("acme/larch-fork")
        );
        for text in ["nope", "acme/", "/larch", "a/b/c", "https://github.com/a/b"] {
            assert_eq!(upstream(text), None, "{text}");
        }
    }
}
