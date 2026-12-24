//! The tree comparison of two heads (#9190, #9761): `checks same` in the
//! owner's clone, and [`first_same`], the comparison a forge is bound to.
//!
//! The rule lives in [`larch_core::implement_epic::same`]. This module reads
//! commits, trees and merge bases through the typed repository port, and
//! replays the merge in a throwaway `--shared --no-checkout` clone through
//! larch's git runner with no system or user configuration, so the operator's
//! checkouts and the owner's clone are never touched.

use super::{
    Outcome, Verb, clone,
    lift_carry::Bare,
    rows::{self, Git},
};
use clap::Args;
use larch_adapters::{
    CheckoutRequest, CloneRequest, CommitRequest, GitCliError, GitPath, GitRef, GitUrl,
    GixRepository, MergeRequest,
};
use larch_core::{
    RepositoryRead as _, Revision, StatusOptions,
    implement_epic::{
        identity::{ObjectSource, Target},
        same::{self, SameGit},
        timeline::is_full_sha,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// `checks same`'s arguments.
#[derive(Args)]
pub struct SameArgs {
    /// The owner's clone, which holds every commit named.
    #[arg(long)]
    clone: PathBuf,
    /// The target commit `merge-target` merged (its `target:` line), or any
    /// revision of it.
    #[arg(long)]
    target: String,
    /// The agreed head.
    #[arg(long)]
    before: String,
    /// The new head.
    #[arg(long)]
    head: String,
}

/// The local configuration of the replay's throwaway clone: no hooks, no
/// rerere, no signing, and an identity for its merge commit.
const REPLAY_CONFIG: [(&str, &str); 5] = [
    ("core.hooksPath", "/dev/null"),
    ("rerere.enabled", "false"),
    ("commit.gpgsign", "false"),
    ("user.name", "larch"),
    ("user.email", "implement-epic@larch.invalid"),
];

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Larch's git runner, config-isolated, over the owner's clone or a temporary
/// one, read whatever worktree, index or objects the caller's `GIT_*`
/// variables name.
pub(super) struct LocalGit {
    clone: PathBuf,
    repository: GixRepository,
    git: Git,
}

impl LocalGit {
    pub(super) fn open(clone: &Path) -> Result<Self, String> {
        let clone =
            fs::canonicalize(clone).map_err(|error| format!("{}: {error}", clone.display()))?;
        Ok(Self {
            repository: GixRepository::open_ignoring_environment(&clone)
                .map_err(|error| format!("{} is no git clone: {error}", clone.display()))?,
            clone,
            git: Git::new()?,
        })
    }

    /// `revision` peeled to `kind` in `repository`, as a full id.
    fn peeled(repository: &GixRepository, revision: &str, kind: &str) -> Result<String, String> {
        repository
            .resolve_revision(&Revision::new(format!("{revision}^{{{kind}}}")))
            .map(|id| id.to_hex())
            .map_err(text)
    }

    /// A commit of the clone, as a full id.
    fn commit(&self, name: &str, what: &str) -> Result<String, String> {
        Self::peeled(&self.repository, name, "commit").map_err(|error| {
            format!(
                "{what} {name} is no commit of {}: {error}",
                self.clone.display()
            )
        })
    }
}

/// The object `name` names in `repository`.
pub(super) fn id(repository: &GixRepository, name: &str) -> Result<larch_core::ObjectId, String> {
    repository
        .resolve_revision(&Revision::new(name))
        .map_err(|error| format!("cannot read {name}: {error}"))
}

/// Whether `ancestor` is `descendant` or in its history in `repository`.
pub(super) fn is_ancestor(
    repository: &GixRepository,
    ancestor: &str,
    descendant: &str,
) -> Result<bool, String> {
    repository
        .is_ancestor(&id(repository, ancestor)?, &id(repository, descendant)?)
        .map_err(|error| format!("cannot relate {ancestor} and {descendant}: {error}"))
}

impl LocalGit {
    /// A replay's conflict handed to `rows` (#9195): the conflicted `.md`
    /// paths, with nothing logged. When `rows` leaves nothing unmerged, the
    /// replay commits with `git commit --no-edit` and its tree is the
    /// answer; `None` when a conflict is left or no conflicted path is
    /// Markdown.
    ///
    /// # Errors
    /// A path that could not be tried, or a failed commit: the replay has no
    /// answer.
    pub(super) fn rows_replay(&self, dir: &Path) -> Result<Option<String>, String> {
        let markdown = rows::markdown(&rows::unmerged_paths(dir)?);
        if markdown.is_empty() {
            return Ok(None);
        }
        let merge = rows::merge_rows(dir, &markdown, None)?;
        if let Some(why) = merge.failed {
            return Err(format!("the replay's rows could not be merged: {why}"));
        }
        if merge.code != 0 {
            return Ok(None);
        }
        let commit = CommitRequest {
            message: None,
            amend: false,
            no_edit: true,
            allow_empty: false,
            only: false,
            pathspec_from_file: None,
            pathspec_file_nul: false,
            paths: Vec::new(),
        };
        self.git
            .runtime
            .block_on(self.git.cli(dir)?.commit(commit, &self.git.cancellation))
            .map_err(|error| format!("the replay's commit failed: {error}"))?;
        let replay = GixRepository::open_ignoring_environment(dir).map_err(text)?;
        Self::peeled(&replay, "HEAD", "tree").map(Some)
    }
}

fn reference(name: &str) -> Result<GitRef, String> {
    GitRef::new(name).map_err(text)
}

impl SameGit for LocalGit {
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String> {
        let bases = self
            .repository
            .merge_bases(&id(&self.repository, left)?, &id(&self.repository, right)?)
            .map_err(|error| format!("no merge base of {left} and {right}: {error}"))?;
        match bases.as_slice() {
            [base] => Ok(base.to_hex()),
            [] => Err(format!("{left} and {right} have no merge base")),
            several => Err(format!(
                "{left} and {right} have {} merge bases, so the base is ambiguous",
                several.len()
            )),
        }
    }

    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        is_ancestor(&self.repository, ancestor, descendant)
    }

    fn replay(&self, before: &str, base: &str) -> Result<Option<String>, String> {
        let scratch = tempfile::Builder::new()
            .prefix("implement-epic-same-")
            .tempdir()
            .map_err(text)?;
        let request = CloneRequest {
            url: GitUrl::new(self.clone.as_os_str()).map_err(text)?,
            directory: Some(GitPath::new("replay").map_err(text)?),
            mirror: false,
            shared: true,
            reference: None,
        };
        self.git
            .runtime
            .block_on(
                self.git
                    .cli(scratch.path())?
                    .clone_repository(request, &self.git.cancellation),
            )
            .map_err(|error| format!("the replay's clone failed: {error}"))?;
        let dir = scratch.path().join("replay");
        let cli = self.git.cli(&dir)?;
        for (key, value) in REPLAY_CONFIG {
            self.git
                .set_config(&dir, key, value)
                .map_err(|error| format!("the replay's {error}"))?;
        }
        let checkout = CheckoutRequest::Detach {
            target: reference(before)?,
        };
        self.git
            .runtime
            .block_on(cli.checkout(checkout, &self.git.cancellation))
            .map_err(|error| format!("the replay could not check out {before}: {error}"))?;
        let merge = MergeRequest::NoFastForward {
            theirs: reference(base)?,
            message: format!("Replay {base} into {before}").into(),
        };
        let merged = self
            .git
            .runtime
            .block_on(cli.merge(merge, &self.git.cancellation));
        let replay = GixRepository::open_ignoring_environment(&dir).map_err(text)?;
        match merged {
            Ok(_) => Self::peeled(&replay, "HEAD", "tree").map(Some),
            Err(GitCliError::Failed(result)) => {
                let status = replay
                    .local_status(&StatusOptions {
                        pathspecs: Vec::new(),
                        include_untracked: false,
                        include_ignored: false,
                    })
                    .map_err(text)?;
                if status.unmerged.is_empty() {
                    return Err(format!(
                        "the replay's merge failed: {}",
                        String::from_utf8_lossy(result.output().stderr()).trim()
                    ));
                }
                self.rows_replay(&dir)
            }
            Err(error) => Err(format!("the replay's merge failed: {error}")),
        }
    }

    fn tree(&self, commit: &str) -> Result<String, String> {
        Self::peeled(&self.repository, commit, "tree")
    }
}

/// `checks same`: print `same <before> <head>` or `changed <before> <head>`,
/// both full ids; refuse (exit 1) a commit or target the clone hasn't.
pub fn same(args: &SameArgs) -> Verb {
    let git = LocalGit::open(&args.clone)?;
    let target = git.commit(&args.target, "--target")?;
    let before = git.commit(&args.before, "--before")?;
    let head = git.commit(&args.head, "--head")?;
    let verdict = same::judge(&git, &target, &before, &head)?;
    Ok(Outcome::ok(vec![format!(
        "{} {before} {head}",
        verdict.as_str()
    )]))
}

/// [`larch_core::implement_epic::identity::TreeJudge`] over one bare clone of
/// the target project in a private temporary directory, removed on return.
/// It fetches the PR's head and target with the operator's credentials, and
/// any other commit by its id. A name that is no full commit id is refused
/// before anything is fetched: a ref can move, and one of the clone's own
/// names the candidate itself.
///
/// # Errors
/// The comparison could not be made: a name that is no full commit id, a
/// failed fetch, a commit the project can't give, or an ambiguous merge base.
pub(super) fn first_same(
    source: &ObjectSource,
    pairs: &[(String, String)],
) -> Result<Option<usize>, String> {
    let recorded = match &source.target {
        Target::Branch(_) => None,
        Target::Commit(commit) => Some(commit),
    };
    let named = pairs.iter().flat_map(|(reviewed, head)| [reviewed, head]);
    if let Some(name) = named.chain(recorded).find(|name| !is_full_sha(name)) {
        return Err(format!("`{name}` is no full commit id"));
    }
    // The Git work runs runtimes of its own, so it runs on a thread apart
    // from the forge call's.
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let bare = Bare::fetch(source)?;
                let remote = clone::Git::new(bare.dir());
                let read = |commit: &str| {
                    bare.read(&remote, commit)
                        .ok_or_else(|| format!("{commit} can't be read from {}", source.head_ref))
                };
                let target = bare.target(&remote, source)?;
                let mut commits = Vec::with_capacity(pairs.len());
                for (reviewed, head) in pairs {
                    commits.push((read(reviewed)?, read(head)?));
                }
                let git = LocalGit::open(bare.dir())?;
                for (index, (reviewed, head)) in commits.iter().enumerate() {
                    if same::judge(&git, &target, reviewed, head)? == same::Verdict::Same {
                        return Ok(Some(index));
                    }
                }
                Ok(None)
            })
            .join()
            .map_err(|_| "the tree comparison's Git work panicked".to_owned())?
    })
}
