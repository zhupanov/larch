//! What GitHub shows of the CI to come at a PR's head that has none (#9771).

use super::{
    ACTIONS_APP, GitHubRunForge, Trees, blob_content, check_run_entry, failure, parts,
    producers::refused, route, run_entry, source_project, status_entry, text,
};
use crate::github_actions::encode_path_segment;
use larch_core::{
    GitHubRepositoryRef,
    implement_epic::{
        ci_absence::{Applies, Earlier, Event, Evidence, Subject, applies, expected},
        forge::{Failure, FailureKind},
        settings::limits,
    },
};
use serde_json::Value;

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

impl GitHubRunForge<'_> {
    pub(super) async fn evidence(&self, change: &str, head: &str) -> Result<Evidence, Failure> {
        let (repository, number) = parts(change)?;
        let pull = self
            .get(&route(&repository, &format!("pulls/{number}")))
            .await?;
        let named = |pointer: &str| {
            let name = pull.pointer(pointer).and_then(Value::as_str);
            name.filter(|name| !name.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| failure(FailureKind::Other, format!("{change} names no {pointer}")))
        };
        let (target, branch) = (named("/base/ref")?, named("/head/ref")?);
        let required = self.required_checks(&repository, &target).await?;
        let mut evidence = Evidence {
            head: head.to_owned(),
            unread: (!required.outlined)
                .then(|| format!("what checks {target} requires can't be read")),
            refused: required
                .refused
                .then(|| format!("the whole protection of {target} can't be read")),
            target,
            expected: expected(&[], &Earlier::default()),
        };
        if evidence.unread.is_some() {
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
        let subject = Subject {
            target: &evidence.target,
            branch: &branch,
            files: &files,
        };
        let mut workflows = self.workflows(&repository, &pull, head, subject).await?;
        let earlier = self.earlier(&repository, number, &pull, head).await?;
        if earlier.is_none() {
            let what = "CI that ran at an earlier head".to_owned();
            workflows.push((what, Applies::Unsure { paths: true }));
        }
        let earlier = earlier.unwrap_or_default();
        evidence.expected = expected(&workflows, &earlier);
        Ok(evidence)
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
    ) -> Result<Vec<(String, Applies)>, Failure> {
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
            let what = "a workflow of the target".to_owned();
            found.push((what, Applies::Unsure { paths: true }));
        }
        let mut sources = vec![(Event::PullRequest, merge.unwrap_or_else(|| head.to_owned()))];
        if source_project(pull).is_some_and(|source| source.eq_ignore_ascii_case(&project)) {
            sources.push((Event::Push, head.to_owned()));
        }
        let default = pull.pointer("/base/repo/default_branch");
        if let Some(default) = default.and_then(Value::as_str) {
            sources.push((Event::PullRequestTarget, default.to_owned()));
        }
        let mut trees = Trees::new();
        for (event, tree) in sources {
            let listed = self.entry(&project, &tree, WORKFLOWS, &mut trees).await?;
            let Some((_, sha)) = listed else { continue };
            let listed = self.tree(&project, &sha, &mut trees).await?;
            for file in listed["tree"].as_array().into_iter().flatten() {
                let name = text(file, "path");
                let path = format!("{WORKFLOWS}/{name}");
                let kind = name.rsplit_once('.').map(|(_, kind)| kind);
                let yaml = matches!(kind, Some("yml" | "yaml"));
                if text(file, "type") != "blob" || !yaml || disabled(&path) {
                    continue;
                }
                let blob = text(file, "sha");
                if !trees.contains_key(&blob) {
                    let read = route(repository, &format!("git/blobs/{blob}"));
                    trees.insert(blob.clone(), self.get(&read).await?);
                }
                let content = blob_content(&trees[&blob])?;
                let content = String::from_utf8_lossy(&content);
                found.push((path, applies(&content, event, subject)));
            }
        }
        Ok(found)
    }

    /// What the PR's earlier heads show; `None` where GitHub does not show
    /// them.
    async fn earlier(
        &self,
        repository: &GitHubRepositoryRef,
        number: u64,
        pull: &Value,
        head: &str,
    ) -> Result<Option<Earlier>, Failure> {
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
        let opened = text(pull, "created_at");
        let mut earlier = Earlier::default();
        for head in earlier_heads(&pushes, head, &opened, retargeted.as_deref()) {
            self.look_at(repository, &head, &mut earlier).await?;
            if earlier.comparable || earlier.other.is_some() {
                break;
            }
        }
        Ok(Some(earlier))
    }

    /// Add what ran at an earlier `head`.
    async fn look_at(
        &self,
        repository: &GitHubRepositoryRef,
        head: &Head,
        earlier: &mut Earlier,
    ) -> Result<(), Failure> {
        let sha = &head.sha;
        earlier.comparable |= head.pushed && head.stood;
        let runs = route(repository, &format!("actions/runs?head_sha={sha}"));
        for run in self.ci_rows(&runs, "workflow_runs", run_entry).await? {
            let path = text(&run, "path");
            let path = path.split('@').next().unwrap_or_default();
            // A run of GitHub's own, such as its code scanning, has no file.
            if path.starts_with("dynamic/") {
                earlier.other = Some(path.to_owned());
            } else if head.pushed {
                earlier.ran.insert(path.to_owned());
            }
        }
        let checks = route(repository, &format!("commits/{sha}/check-runs"));
        let checks = self.ci_rows(&checks, "check_runs", check_run_entry).await?;
        let foreign = |check: &&Value| {
            let app = check.pointer("/app/id").and_then(Value::as_u64);
            app.is_some_and(|app| app != ACTIONS_APP)
        };
        let statuses = route(repository, &format!("commits/{sha}/status"));
        let statuses = self.ci_rows(&statuses, "statuses", status_entry).await?;
        let check = checks.iter().find(foreign).map(|check| text(check, "name"));
        let status = statuses.first().map(|status| text(status, "context"));
        earlier.other = earlier.other.take().or(check).or(status);
        Ok(())
    }
}
