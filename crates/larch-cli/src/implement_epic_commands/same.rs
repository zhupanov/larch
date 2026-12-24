//! `checks same` (#9190): whether a conflict's resolution after agreement
//! leaves a PR's change as agreed, judged in the owner's clone.
//!
//! The rules live in [`larch_core::implement_epic::same`]. This verb reads
//! commits and merge bases through the typed repository port, runs the diffs
//! through larch's git runner with no system or user configuration, and
//! replays the merge in a throwaway `--shared --no-checkout` clone, so the
//! owner's clone is never touched.

use super::{
    Outcome, Verb,
    rows::{self, Git},
};
use clap::Args;
use larch_adapters::{
    CheckoutRequest, CloneRequest, CommitRequest, ConfigMutationRequest, ExactDiffRequest,
    GitCliError, GitConfigKey, GitPath, GitRef, GitUrl, GixRepository, MergeRequest,
};
use larch_core::{
    RepositoryRead as _, Revision, StatusOptions,
    implement_epic::same::{self, SameGit},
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

/// Larch's git runner, config-isolated, over the owner's clone.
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
            repository: GixRepository::open(&clone)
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

impl LocalGit {
    /// A replay's conflict handed to `rows` (#9195): the conflicted `.md`
    /// paths, with nothing logged. When `rows` leaves nothing unmerged, the
    /// replay commits with `git commit --no-edit` and its tree is the
    /// answer; `None` when a conflict is left or no conflicted path is
    /// Markdown.
    fn rows_replay(&self, dir: &Path, replay: &GixRepository) -> Result<Option<String>, String> {
        let markdown = rows::markdown(&rows::unmerged_paths(dir)?);
        if markdown.is_empty() || rows::merge_rows(dir, &markdown, None)?.1 != 0 {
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
        Self::peeled(replay, "HEAD", "tree").map(Some)
    }
}

fn reference(name: &str) -> Result<GitRef, String> {
    GitRef::new(name).map_err(text)
}

impl SameGit for LocalGit {
    fn merge_base(&self, left: &str, right: &str) -> Result<String, String> {
        let id = |name: &str| {
            self.repository
                .resolve_revision(&Revision::new(name))
                .map_err(|error| format!("cannot read {name}: {error}"))
        };
        self.repository
            .merge_base(&id(left)?, &id(right)?)
            .map(|id| id.to_hex())
            .map_err(|error| format!("no merge base of {left} and {right}: {error}"))
    }

    fn diff(&self, base: &str, head: &str, context: u16) -> Result<Vec<u8>, String> {
        let request = ExactDiffRequest {
            no_index: false,
            cached: false,
            binary: false,
            no_ext_diff: true,
            numstat_z_rename_50: false,
            unified_context: Some(context),
            name_only: false,
            name_status: false,
            quiet: false,
            exit_code: false,
            base: Some(reference(base)?),
            head: Some(reference(head)?),
            paths: Vec::new(),
        };
        let result = self
            .git
            .runtime
            .block_on(
                self.git
                    .cli(&self.clone)?
                    .exact_diff(request, &self.git.cancellation),
            )
            .map_err(|error| format!("the diff of {base} and {head} failed: {error}"))?;
        if result.truncated() {
            return Err(format!(
                "the diff of {base} and {head} is too large to read"
            ));
        }
        Ok(result.output().stdout().to_vec())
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
            let request = ConfigMutationRequest::Set {
                key: GitConfigKey::new(key).map_err(text)?,
                value: value.into(),
            };
            self.git
                .runtime
                .block_on(cli.config_mutation(request, &self.git.cancellation))
                .map_err(|error| format!("the replay's {key} could not be set: {error}"))?;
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
        let replay = GixRepository::open(&dir).map_err(text)?;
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
                self.rows_replay(&dir, &replay)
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
