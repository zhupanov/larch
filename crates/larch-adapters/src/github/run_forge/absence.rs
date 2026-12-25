//! What GitHub shows of the CI to come at a PR's head that has none (#9771).

use super::{
    ACTIONS_APP, GitHubRunForge, Trees, blob_content, check_run_entry,
    ci_pages::started_run_entry,
    failure, parts,
    producers::{external, refused},
    route, run_file, source_project, status_entry, text,
};
use crate::github_actions::encode_path_segment;
use larch_core::{
    GitHubRepositoryRef,
    implement_epic::{
        ci,
        ci_absence::{
            Activity, Applies, Earlier, Event, Evidence, Expected, File, Subject, Workflow,
            applies, expected,
        },
        forge::{DefaultCi, Failure, FailureKind},
        settings::limits,
    },
};
use serde_json::Value;
use std::collections::BTreeSet;

const WORKFLOWS: &str = ".github/workflows";
/// How many earlier heads are looked at.
const EARLIER_HEADS: usize = 5;

/// `read`'s answer, or `None` where GitHub refuses the route.
fn allowed<T>(read: Result<T, Failure>) -> Result<Option<T>, Failure> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(error) if refused(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// A push of a branch, from the repository's activity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Push {
    pub after: String,
    /// Its time as GitHub writes it, which sorts as text.
    pub at: String,
}

/// A head the PR had before.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Head {
    pub sha: String,
    /// It was pushed to the open PR, the same event as a later push.
    pub pushed: bool,
    /// It stood as long as checks of unknown workflows are waited for.
    pub stood: bool,
}

/// The heads the PR had before `head` with the same target, the newest first.
/// `opened` is the PR's own time and `retargeted` its last change of target.
#[must_use]
pub fn earlier_heads(
    pushes: &[Push],
    head: &str,
    opened: &str,
    retargeted: Option<&str>,
) -> Vec<Head> {
    let seconds = |at: &str| {
        at.parse::<jiff::Timestamp>()
            .map(jiff::Timestamp::as_second)
    };
    let Some(at) = pushes.iter().position(|push| push.after == head) else {
        return Vec::new();
    };
    let mut heads = Vec::new();
    for pair in pushes[at..].windows(2) {
        let (next, push) = (&pair[0], &pair[1]);
        // It was replaced before the PR was there or had this target.
        if next.at.as_str() <= opened || retargeted.is_some_and(|at| next.at.as_str() <= at) {
            break;
        }
        let stood = match (seconds(&push.at), seconds(&next.at)) {
            (Ok(from), Ok(to)) => to - from >= limits::CI_UNSURE_SECONDS.cast_signed(),
            _ => false,
        };
        let since = |at: &str| push.at.as_str() > at;
        heads.push(Head {
            sha: push.after.clone(),
            pushed: since(opened) && retargeted.is_none_or(since),
            stood,
        });
    }
    heads.truncate(EARLIER_HEADS);
    heads
}

/// What brought the PR its `head`, by the time it was pushed. After a change of
/// target no event of the new one did.
#[must_use]
pub fn brought(pushes: &[Push], head: &str, opened: &str, retargeted: Option<&str>) -> Activity {
    let push = pushes.iter().find(|push| push.after == head);
    match push.map(|push| push.at.as_str()) {
        Some(at) if retargeted.is_some_and(|changed| changed >= at) => Activity::Unknown,
        Some(at) if at > opened => Activity::Synchronize,
        Some(_) => Activity::Opened,
        None => Activity::Unknown,
    }
}

/// How the PR got its head, and the heads it had before.
struct History {
    activity: Activity,
    heads: Vec<Head>,
}

/// What ran at a head.
#[derive(Default)]
struct Ran {
    /// The event and the file of each workflow run.
    runs: Vec<(String, String)>,
    /// GitHub's own runs, such as its code scanning, which have no file.
    own: BTreeSet<String>,
    /// The checks and statuses of other providers.
    others: BTreeSet<String>,
}

impl GitHubRunForge<'_> {
    /// What the CI to come at the PR's head is decided by; a failure, to be
    /// asked again, where its head or target moved while this was read.
    pub(super) async fn evidence(&self, change: &str) -> Result<Evidence, Failure> {
        let (repository, number) = parts(change)?;
        let route = route(&repository, &format!("pulls/{number}"));
        let evidence = self.looked(change, &self.get(&route).await?).await?;
        let now = self.get(&route).await?;
        if evidence.is_of(&text(&now["head"], "sha"), &text(&now["base"], "ref")) {
            return Ok(evidence);
        }
        let why = format!("{change} moved while its CI was looked for");
        Err(failure(FailureKind::Other, why))
    }

    async fn looked(&self, change: &str, pull: &Value) -> Result<Evidence, Failure> {
        let (repository, number) = parts(change)?;
        let named = |pointer: &str| {
            let name = pull.pointer(pointer).and_then(Value::as_str);
            name.filter(|name| !name.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| failure(FailureKind::Other, format!("{change} names no {pointer}")))
        };
        let (target, branch) = (named("/base/ref")?, named("/head/ref")?);
        let (head, opened) = (named("/head/sha")?, named("/created_at")?);
        let required = self.required_checks(&repository, &target).await?;
        let checks = required.checks.iter().map(|check| check.context.clone());
        let workflows = required.workflows.iter();
        let workflows = workflows.map(|path| format!("workflow {path}"));
        let needed = checks.chain(workflows).next();
        let here = self.observed(&repository, &head, None).await?;
        let mut evidence = Evidence {
            head,
            present: ci::given(&here.checks),
            unshown: required.unshown(&target),
            expected: needed
                .as_ref()
                .map_or(Expected::Nothing, |name| Expected::required(&target, name)),
            target,
        };
        if needed.is_some() || evidence.unshown.unread.is_some() {
            return Ok(evidence);
        }
        let mut files = Vec::new();
        let changed = route(&repository, &format!("pulls/{number}/files"));
        for file in self.pages(&changed, None).await? {
            files.push(text(&file, "filename"));
            files.extend(
                file.get("previous_filename")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
        }
        let head = evidence.head.as_str();
        let history = self
            .history(&repository, number, pull, (head, &opened))
            .await?;
        let subject = Subject {
            target: &evidence.target,
            branch: &branch,
            activity: history
                .as_ref()
                .map_or(Activity::Unknown, |history| history.activity),
            files: &files,
        };
        let mut trees = Trees::new();
        let workflows = self
            .workflows(&repository, pull, head, subject, &mut trees)
            .await?;
        let earlier = match &history {
            None => Err(format!("the earlier heads of {change} can't be read")),
            Some(history) => Ok(self
                .earlier(&repository, &here, &history.heads, &mut trees)
                .await?),
        };
        evidence.expected = expected(&workflows, earlier.as_ref().map_err(Clone::clone));
        Ok(evidence)
    }

    /// The workflow files at `tree`.
    async fn files(
        &self,
        project: &str,
        tree: &str,
        trees: &mut Trees,
    ) -> Result<Vec<File>, Failure> {
        let Some((_, sha)) = self.entry(project, tree, WORKFLOWS, trees).await? else {
            return Ok(Vec::new());
        };
        let listed = self.tree(project, &sha, trees).await?;
        let mut files = Vec::new();
        for file in listed["tree"].as_array().into_iter().flatten() {
            let name = text(file, "path");
            let kind = name.rsplit_once('.').map(|(_, kind)| kind);
            if text(file, "type") == "blob" && matches!(kind, Some("yml" | "yaml")) {
                files.push(File {
                    path: format!("{WORKFLOWS}/{name}"),
                    blob: text(file, "sha"),
                });
            }
        }
        Ok(files)
    }

    /// Each enabled workflow file and whether it runs at `head`: for the PR
    /// as the test merge has it, for a push as the head does, and for
    /// `pull_request_target` as the default branch does.
    async fn workflows(
        &self,
        repository: &GitHubRepositoryRef,
        pull: &Value,
        head: &str,
        subject: Subject<'_>,
        trees: &mut Trees,
    ) -> Result<Vec<Workflow>, Failure> {
        let project = format!("{}/{}", repository.owner(), repository.name());
        let actions = self.get(&route(repository, "actions/permissions")).await;
        if allowed(actions)?.is_some_and(|value| value["enabled"] == Value::Bool(false)) {
            return Ok(Vec::new());
        }
        let known = route(repository, "actions/workflows");
        let known = allowed(self.pages_complete(&known, Some("workflows")).await)?;
        let known = known.unwrap_or_default();
        let disabled = |path: &str| {
            known.iter().any(|workflow| {
                text(workflow, "path") == path && text(workflow, "state").starts_with("disabled")
            })
        };
        let mut found = Vec::new();
        let merge = match pull.get("merge_commit_sha").and_then(Value::as_str) {
            None => None,
            Some(merge) => {
                let commit = route(repository, &format!("git/commits/{merge}"));
                let commit = allowed(self.get(&commit).await)?.unwrap_or_default();
                let parents = commit.get("parents").and_then(Value::as_array);
                let of_head = |parent: &Value| text(parent, "sha") == head;
                parents
                    .is_some_and(|parents| parents.iter().any(of_head))
                    .then(|| merge.to_owned())
            }
        };
        if merge.is_none() {
            found.push(Workflow {
                event: Event::PullRequest,
                file: File {
                    path: "a workflow of the target".to_owned(),
                    blob: String::new(),
                },
                applies: Applies::Unsure { paths: true },
            });
        }
        let mut sources = vec![(Event::PullRequest, merge.unwrap_or_else(|| head.to_owned()))];
        if source_project(pull).is_some_and(|source| source.eq_ignore_ascii_case(&project)) {
            sources.push((Event::Push, head.to_owned()));
        }
        let default = pull.pointer("/base/repo/default_branch");
        if let Some(default) = default.and_then(Value::as_str) {
            sources.push((Event::PullRequestTarget, default.to_owned()));
        }
        for (event, tree) in sources {
            for file in self.files(&project, &tree, trees).await? {
                if disabled(&file.path) {
                    continue;
                }
                if !trees.contains_key(&file.blob) {
                    let read = route(repository, &format!("git/blobs/{}", file.blob));
                    trees.insert(file.blob.clone(), self.get(&read).await?);
                }
                let content = blob_content(&trees[&file.blob])?;
                let content = String::from_utf8_lossy(&content);
                found.push(Workflow {
                    event,
                    applies: applies(&content, event, subject),
                    file,
                });
            }
        }
        Ok(found)
    }

    /// What the branch's pushes and the PR's events say of its heads; `None`
    /// where GitHub does not show them.
    async fn history(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        pull: &Value,
        (head, opened): (&str, &str),
    ) -> Result<Option<History>, Failure> {
        let Some(source) = source_project(pull) else {
            return Ok(None);
        };
        let branch = text(&pull["head"], "ref");
        let activity = format!(
            "/repos/{source}/activity?per_page=100&ref={}",
            encode_path_segment(&format!("refs/heads/{branch}"))
        );
        let Some(activity) = allowed(self.get(&activity).await)? else {
            return Ok(None);
        };
        let events = route(repository, &format!("issues/{number}/events"));
        let Some(events) = allowed(self.pages_complete(&events, None).await)? else {
            return Ok(None);
        };
        let retargeted = events
            .iter()
            .filter(|event| text(event, "event") == "base_ref_changed")
            .map(|event| text(event, "created_at"))
            .max();
        let pushes = activity.as_array().ok_or_else(|| {
            failure(
                FailureKind::Other,
                format!("the activity of {source} is no list"),
            )
        })?;
        let pushes: Vec<Push> = pushes
            .iter()
            .filter(|push| text(push, "activity_type") != "branch_deletion")
            .map(|push| Push {
                after: text(push, "after"),
                at: text(push, "timestamp"),
            })
            .collect();
        let retargeted = retargeted.as_deref();
        Ok(Some(History {
            activity: brought(&pushes, head, opened, retargeted),
            heads: earlier_heads(&pushes, head, opened, retargeted),
        }))
    }

    /// What the PR's earlier `heads` show, beside what is `here`, at its own.
    async fn earlier(
        &self,
        repository: &GitHubRepositoryRef,
        here: &DefaultCi,
        heads: &[Head],
        trees: &mut Trees,
    ) -> Result<Earlier, Failure> {
        let mut earlier = Earlier::default();
        let others = here.checks.iter().filter(|check| external(check));
        let others: BTreeSet<String> = others.map(|check| check.name.clone()).collect();
        let project = format!("{}/{}", repository.owner(), repository.name());
        for head in heads {
            let there = self.ran(repository, &head.sha).await?;
            earlier.other = there.others.difference(&others).next().cloned();
            let own = there.own.difference(&here.workflows).next().cloned();
            if head.pushed {
                earlier.other = earlier.other.take().or(own);
                let files = allowed(self.files(&project, &head.sha, trees).await)?;
                if files.is_none() {
                    earlier.unread.extend(there.runs.iter().cloned());
                }
                let files = files.unwrap_or_default();
                for (event, path) in there.runs {
                    let file = files.iter().find(|file| file.path == path);
                    earlier.ran.extend(file.map(|file| (event, file.clone())));
                }
                if head.stood {
                    earlier.comparable.extend(files);
                    break;
                }
            } else {
                earlier.once = earlier.once.take().or(own);
            }
            if earlier.other.is_some() {
                break;
            }
        }
        Ok(earlier)
    }

    /// What ran at the head `sha`.
    async fn ran(&self, repository: &GitHubRepositoryRef, sha: &str) -> Result<Ran, Failure> {
        let mut ran = Ran::default();
        let runs = route(repository, &format!("actions/runs?head_sha={sha}"));
        for run in self
            .ci_rows(&runs, "workflow_runs", started_run_entry)
            .await?
        {
            let file = run_file(&run);
            if file.starts_with("dynamic/") {
                ran.own.insert(file);
            } else {
                ran.runs.push((text(&run, "event"), file));
            }
        }
        let checks = route(repository, &format!("commits/{sha}/check-runs"));
        let checks = self.ci_rows(&checks, "check_runs", check_run_entry).await?;
        let foreign = checks.iter().filter(|check| {
            let app = check.pointer("/app/id").and_then(Value::as_u64);
            app.is_some_and(|app| app != ACTIONS_APP)
        });
        ran.others.extend(foreign.map(|check| text(check, "name")));
        let statuses = route(repository, &format!("commits/{sha}/status"));
        let statuses = self.ci_rows(&statuses, "statuses", status_entry).await?;
        ran.others
            .extend(statuses.iter().map(|status| text(status, "context")));
        Ok(ran)
    }
}
