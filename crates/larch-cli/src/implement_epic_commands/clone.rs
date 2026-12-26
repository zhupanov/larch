//! `clone`: a fresh clone of a step for one agent (#9169).
//!
//! The clone goes to `<run>/steps/<step>/clones/<step>-<n>`, a directory
//! claimed by creating it exclusively, and is never reused or removed here;
//! `clean` deletes it once the step merges. It is checked out at the step's
//! last unmerged PR's branch. Each unmerged PR's branch is
//! read from its source project, the fork for a fork PR; one with none, as
//! for a deleted fork, is refused before anything is cloned. Every other
//! unmerged PR's branch is a local branch: tracking `origin` when its source
//! is the cloned project, else fetched untracked from a remote `project-<n>`,
//! `n` counting the other projects in order of appearance.
//!
//! The objects another clone of the step has already are copied from it, not
//! fetched again; the new clone doesn't depend on it afterwards.

use super::{CloneArgs, Outcome, Run, Verb, binding::with_forge, cleaning::clones_dir, file_names};
use larch_adapters::{
    BranchMutationRequest, CheckoutRequest, CloneRequest, ExactDiffRequest, FetchMode,
    FetchRequest, GitCli, GitCliError, GitCliPolicy, GitPath, GitRef, GitRefspec, GitRemote,
    GitUrl, GixRepository, NoopProcessObserver, RemoteMutationRequest, TokioProcessRunner,
    runtime::Cancellation,
};
use larch_core::{
    RepositoryRead as _, Revision,
    implement_epic::{
        clone::{clone_name, cloned_line, parse_prs, plan, pr_line},
        forge::{ChangeState, RunForge},
        is_token,
    },
};
use std::{
    io::ErrorKind,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Long enough for a large repository over the network.
const GIT_TIMEOUT: Duration = Duration::from_secs(600);

pub fn clone_verb(args: &CloneArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(Outcome::ok(
            clone_step(
                forge,
                &run,
                &args.step,
                args.prs.as_deref(),
                args.branch.as_deref(),
            )
            .await?,
        ))
    })
}

/// Clone a step for one agent and print where, and each PR's line.
///
/// # Errors
/// Refuses a malformed `--prs`, a step with no issue, a PR the forge cannot
/// read or names no branch for, an unmerged PR it names no source project
/// for, and a clone or fetch git refuses.
pub async fn clone_step(
    forge: &dyn RunForge,
    run: &Run,
    name: &str,
    prs: Option<&str>,
    branch: Option<&str>,
) -> Result<Vec<String>, String> {
    let named = prs.map(|text| parse_prs(text, forge.kind())).transpose()?;
    if !is_token(name) {
        return Err(format!("`{name}` is not a step name"));
    }
    let table = run.table()?;
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    let issue = step
        .issue
        .clone()
        .ok_or_else(|| format!("step {name} has no issue, so no project to clone"))?;
    let prs = named.unwrap_or_else(|| step.mr.clone());
    let mut changes = Vec::with_capacity(prs.len());
    for pr in &prs {
        changes.push(
            forge
                .read_change(pr)
                .await
                .map_err(|error| format!("cannot read {pr}: {error}"))?,
        );
    }
    let plan = plan(&issue, &changes, branch)?;
    let settings = forge
        .settings(&plan.project)
        .await
        .map_err(|error| format!("cannot read {}'s settings: {error}", plan.project))?;
    let checkout = plan.checkout.unwrap_or(settings.default_branch);
    let clones = clones_dir(&run.step_dir(name)?)?;
    let dir = clone_beside(&clones, name, &settings.clone_url, &plan.project).await?;
    let git = Git::new(&dir);
    git.check_out(&checkout).await?;
    let mut remotes: Vec<&str> = Vec::new();
    for other in &plan.fetch {
        if other.project == plan.project {
            git.fetch_tracking(&other.branch).await?;
            continue;
        }
        let number =
            if let Some(index) = remotes.iter().position(|project| *project == other.project) {
                index + 1
            } else {
                let url = forge
                    .settings(&other.project)
                    .await
                    .map_err(|error| format!("cannot read {}'s settings: {error}", other.project))?
                    .clone_url;
                remotes.push(&other.project);
                git.add_remote(remotes.len(), &other.project, &url).await?;
                remotes.len()
            };
        git.fetch_from(&format!("project-{number}"), &other.branch)
            .await?;
    }
    let repository = GixRepository::open(&dir).map_err(|error| error.to_string())?;
    let resolve = |revision: &str| {
        repository
            .resolve_revision(&Revision::new(revision))
            .map(|id| id.to_hex())
            .map_err(|error| format!("cannot resolve {revision}: {error}"))
    };
    let mut lines = vec![cloned_line(&dir.display().to_string(), &resolve("HEAD")?)];
    for (pr, change) in prs.iter().zip(&changes) {
        let head = if change.state == ChangeState::Merged {
            None
        } else {
            Some(resolve(&format!("refs/heads/{}", change.branch))?)
        };
        lines.push(pr_line(pr, change, head.as_deref()));
    }
    Ok(lines)
}

/// Clone `url` into a directory claimed in `clones`, with the objects of a
/// clone of it already there. A clone that fails with those is made again
/// without them, in a directory of its own: the other clone may have been
/// repacked or deleted meanwhile.
async fn clone_beside(
    clones: &Path,
    step: &str,
    url: &str,
    project: &str,
) -> Result<PathBuf, String> {
    let git = Git::new(clones);
    if let Some(reference) = finished_clone(clones, url) {
        let (dir, directory) = claim(clones, step)?;
        let borrowed = git
            .clone_into(url, &directory, project, Some(&reference))
            .await;
        if borrowed.is_ok() {
            return Ok(dir);
        }
    }
    let (dir, directory) = claim(clones, step)?;
    git.clone_into(url, &directory, project, None).await?;
    Ok(dir)
}

/// The name of a clone of `url` in `clones` that has its objects: `url` is
/// its `origin` and its HEAD names a commit, which it does only once fetched.
fn finished_clone(clones: &Path, url: &str) -> Option<String> {
    file_names(clones).into_iter().find(|name| {
        let dir = clones.join(name);
        std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir())
            && GixRepository::open(&dir).is_ok_and(|repository| {
                repository.resolve_revision(&Revision::new("HEAD")).is_ok()
                    && repository.remotes().is_ok_and(|remotes| {
                        remotes.iter().any(|remote| {
                            remote.name == b"origin"
                                && remote
                                    .fetch_url
                                    .as_ref()
                                    .is_some_and(|fetch| fetch == url.as_bytes())
                        })
                    })
            })
    })
}

/// Claim `<clones>/<step>-<n>` for the first `n` whose directory does not
/// exist, by creating it exclusively; returns the path and its name.
///
/// # Errors
/// Names the directory that could not be created.
pub fn claim(clones: &Path, step: &str) -> Result<(PathBuf, String), String> {
    for number in 1.. {
        let name = clone_name(step, number);
        let dir = clones.join(&name);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok((dir, name)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", dir.display())),
        }
    }
    Err(format!("no free clone directory in {}", clones.display()))
}

/// Git in one directory, through larch's git layer.
pub struct Git {
    dir: PathBuf,
    /// Whether `dir` is a bare repository, named to Git as such.
    bare: bool,
    runner: TokioProcessRunner,
    pub cancellation: Cancellation,
    /// Most bytes of a command's output kept; the git layer's own default
    /// when `None`.
    output_limit: Option<NonZeroUsize>,
}

/// A git refusal with git's last line quoted.
pub fn failed(what: &str, error: &GitCliError) -> String {
    let last = match error {
        GitCliError::Failed(result) => result
            .safe_stderr()
            .as_str()
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(str::to_owned),
        _ => None,
    }
    .unwrap_or_else(|| error.to_string());
    format!("git cannot {what}: \"{last}\"")
}

impl Git {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            bare: false,
            runner: TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            cancellation: Cancellation::new(),
            output_limit: None,
        }
    }

    /// Git in the bare repository `dir`, which it is told of rather than
    /// left to discover: a user's `safe.bareRepository` can forbid that.
    pub fn in_bare(dir: &Path) -> Self {
        Self {
            bare: true,
            ..Self::new(dir)
        }
    }

    /// Keep at most `limit` bytes of a command's output.
    pub const fn with_output_limit(mut self, limit: NonZeroUsize) -> Self {
        self.output_limit = Some(limit);
        self
    }

    pub fn cli(&self) -> Result<GitCli<'_, TokioProcessRunner>, String> {
        let mut policy = GitCliPolicy::new(&self.dir)
            .map_err(|error| error.to_string())?
            .with_timeout(GIT_TIMEOUT);
        if let Some(limit) = self.output_limit {
            policy = policy.with_output_limit(limit);
        }
        if self.bare {
            policy = policy.with_git_dir(&self.dir);
        }
        Ok(GitCli::new(&self.runner, policy))
    }

    async fn clone_into(
        &self,
        url: &str,
        directory: &str,
        project: &str,
        reference: Option<&str>,
    ) -> Result<(), String> {
        let request = CloneRequest {
            url: GitUrl::new(url).map_err(|error| error.to_string())?,
            directory: Some(GitPath::new(directory).map_err(|error| error.to_string())?),
            mirror: false,
            shared: false,
            reference: reference
                .map(GitPath::new)
                .transpose()
                .map_err(|error| error.to_string())?,
        };
        self.cli()?
            .clone_repository(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("clone {project}"), &error))?;
        Ok(())
    }

    /// Check out `branch` as a local branch at `origin/<branch>`, tracking it.
    async fn check_out(&self, branch: &str) -> Result<(), String> {
        let request = CheckoutRequest::Branch {
            create: true,
            force: true,
            no_track: false,
            name: git_ref(branch)?,
            start_point: Some(git_ref(&format!("origin/{branch}"))?),
        };
        self.cli()?
            .checkout(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("check out {branch}"), &error))?;
        self.track(branch).await
    }

    /// Fetch `branch` as a local branch of the same name, tracking `origin`.
    async fn fetch_tracking(&self, branch: &str) -> Result<(), String> {
        self.fetch_from("origin", branch).await?;
        self.track(branch).await
    }

    /// Add the remote `project-<number>` reading `project`: git refuses some
    /// project names, such as `<owner>/x.lock`, as remote names.
    async fn add_remote(&self, number: usize, project: &str, url: &str) -> Result<(), String> {
        let request = RemoteMutationRequest::Add {
            name: GitRemote::new(format!("project-{number}")).map_err(|error| error.to_string())?,
            url: GitUrl::new(url).map_err(|error| error.to_string())?,
        };
        self.cli()?
            .remote_mutation(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("add the remote {project}"), &error))?;
        Ok(())
    }

    /// Fetch `branch` from `remote` as a local branch of the same name.
    async fn fetch_from(&self, remote: &str, branch: &str) -> Result<(), String> {
        let request = FetchRequest {
            remote: GitRemote::new(remote).map_err(|error| error.to_string())?,
            refspec: Some(
                GitRefspec::new(format!("+refs/heads/{branch}:refs/heads/{branch}"))
                    .map_err(|error| error.to_string())?,
            ),
            quiet: true,
            no_tags: true,
            mode: FetchMode::Standard,
        };
        self.cli()?
            .fetch(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("fetch {branch}"), &error))?;
        Ok(())
    }

    async fn track(&self, branch: &str) -> Result<(), String> {
        let request = BranchMutationRequest::SetUpstream {
            name: git_ref(branch)?,
            upstream: git_ref(&format!("origin/{branch}"))?,
        };
        self.cli()?
            .branch_mutation(request, &self.cancellation)
            .await
            .map_err(|error| failed(&format!("track origin/{branch}"), &error))?;
        Ok(())
    }
}

pub fn git_ref(name: &str) -> Result<GitRef, String> {
    GitRef::new(name).map_err(|error| format!("`{name}`: {error}"))
}

/// `git diff --name-only`: the tracked files whose content is not the index's.
pub const fn changed_names() -> ExactDiffRequest {
    ExactDiffRequest {
        cached: false,
        binary: false,
        no_ext_diff: true,
        numstat_z_rename_50: false,
        unified_context: None,
        name_only: true,
        name_status: false,
        quiet: false,
        exit_code: false,
        base: None,
        head: None,
        paths: Vec::new(),
    }
}
