//! Typed Git CLI operation requests and fixed argv builders.

#![allow(clippy::unnecessary_wraps)] // GitOperation::arguments is Result for fallible builders
#![allow(clippy::struct_excessive_bools)] // ExactDiffRequest mirrors the Git flag surface

use std::ffi::OsString;

use larch_core::{GitCliOperation, implement_epic::identity::REBUILD_ARGUMENTS};

use super::{
    GitCliInputError, GitCliInputErrorKind, GitConfigKey, GitFilePath, GitPath, GitRef, GitRefspec,
    GitRemote, GitToken, GitUrl, WorktreePath,
};

pub(super) trait GitOperation {
    fn operation(&self) -> GitCliOperation;
    fn arguments(&self) -> Result<Vec<OsString>, GitCliInputError>;
    fn stdin(&self) -> Vec<u8> {
        Vec::new()
    }
}

fn err(kind: GitCliInputErrorKind, message: &str) -> GitCliInputError {
    GitCliInputError::new(kind, message)
}

fn reject_value(value: &OsString) -> Result<(), GitCliInputError> {
    if value.is_empty() {
        return Err(err(GitCliInputErrorKind::Empty, "value must not be empty"));
    }
    if value.as_encoded_bytes().contains(&0) {
        return Err(err(
            GitCliInputErrorKind::NulByte,
            "value must not contain NUL",
        ));
    }
    Ok(())
}

fn push_paths(a: &mut Vec<OsString>, paths: &[GitPath]) -> Result<(), GitCliInputError> {
    if paths.is_empty() {
        return Err(err(
            GitCliInputErrorKind::Empty,
            "at least one path is required",
        ));
    }
    a.push("--".into());
    a.extend(paths.iter().map(|p| p.as_os_str().into()));
    Ok(())
}

macro_rules! git_op {
    ($ty:ty, $variant:ident) => {
        impl GitOperation for $ty {
            fn operation(&self) -> GitCliOperation {
                GitCliOperation::$variant
            }
            fn arguments(&self) -> Result<Vec<OsString>, GitCliInputError> {
                self.argv()
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VersionRequest;
impl VersionRequest {
    #[allow(
        clippy::unused_self,
        clippy::missing_const_for_fn,
        clippy::trivially_copy_pass_by_ref
    )] // GitOperation keeps &self for every operation
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(Vec::new())
    }
}
git_op!(VersionRequest, Version);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExactDiffRequest {
    /// Emit `/implement-epic`'s fixed `--no-index` rebuild arguments; run it
    /// with [`super::GitCliPolicy::with_isolated_config`].
    pub no_index: bool,
    pub cached: bool,
    /// Emit `--binary` so binary hunks survive a byte-exact patch capture.
    pub binary: bool,
    /// Emit `--no-ext-diff` so a configured external differ cannot alter bytes.
    pub no_ext_diff: bool,
    /// Emit the fixed `--numstat -z -M50%` machine-readable format.
    pub numstat_z_rename_50: bool,
    /// Fixed unified-context width for callers that need patch text.
    pub unified_context: Option<u16>,
    pub name_only: bool,
    pub name_status: bool,
    pub quiet: bool,
    pub exit_code: bool,
    pub base: Option<GitRef>,
    pub head: Option<GitRef>,
    pub paths: Vec<GitPath>,
}
impl ExactDiffRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        if self.name_only && self.name_status {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "diff cannot request both --name-only and --name-status",
            ));
        }
        let mut a: Vec<OsString> = Vec::new();
        if self.no_index {
            a.extend(REBUILD_ARGUMENTS.iter().map(OsString::from));
        }
        if self.cached {
            a.push("--cached".into());
        }
        if self.binary {
            a.push("--binary".into());
        }
        if self.no_ext_diff {
            a.push("--no-ext-diff".into());
        }
        if self.numstat_z_rename_50 {
            a.extend(["--numstat".into(), "-z".into(), "-M50%".into()]);
        }
        if let Some(context) = self.unified_context {
            a.push(format!("-U{context}").into());
        }
        if self.name_only {
            a.push("--name-only".into());
        }
        if self.name_status {
            a.push("--name-status".into());
        }
        if self.quiet {
            a.push("--quiet".into());
        }
        if self.exit_code {
            a.push("--exit-code".into());
        }
        if let Some(v) = &self.base {
            a.push(v.as_os_str().into());
        }
        if let Some(v) = &self.head {
            a.push(v.as_os_str().into());
        }
        if !self.paths.is_empty() {
            a.push("--".into());
            a.extend(self.paths.iter().map(|p| p.as_os_str().into()));
        }
        Ok(a)
    }
}
git_op!(ExactDiffRequest, ExactDiff);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfigMutationRequest {
    Set { key: GitConfigKey, value: OsString },
    Unset { key: GitConfigKey },
    UnsetAll { key: GitConfigKey },
    Add { key: GitConfigKey, value: OsString },
}
impl ConfigMutationRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = vec!["--local".into()];
        match self {
            Self::Set { key, value } => {
                reject_value(value)?;
                a.push(key.as_os_str().into());
                a.push(value.clone());
            }
            Self::Unset { key } => {
                a.push("--unset".into());
                a.push(key.as_os_str().into());
            }
            Self::UnsetAll { key } => {
                a.push("--unset-all".into());
                a.push(key.as_os_str().into());
            }
            Self::Add { key, value } => {
                reject_value(value)?;
                a.push("--add".into());
                a.push(key.as_os_str().into());
                a.push(value.clone());
            }
        }
        Ok(a)
    }
}
git_op!(ConfigMutationRequest, ConfigMutation);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemoteMutationRequest {
    Add { name: GitRemote, url: GitUrl },
    Remove { name: GitRemote },
    SetUrl { name: GitRemote, url: GitUrl },
    Rename { from: GitRemote, to: GitRemote },
}
impl RemoteMutationRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Add { name, url } => vec![
                "add".into(),
                name.as_os_str().into(),
                url.as_os_str().into(),
            ],
            Self::Remove { name } => vec!["remove".into(), name.as_os_str().into()],
            Self::SetUrl { name, url } => vec![
                "set-url".into(),
                name.as_os_str().into(),
                url.as_os_str().into(),
            ],
            Self::Rename { from, to } => vec![
                "rename".into(),
                from.as_os_str().into(),
                to.as_os_str().into(),
            ],
        })
    }
}
git_op!(RemoteMutationRequest, RemoteMutation);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddRequest {
    pub all: bool,
    pub force: bool,
    pub pathspec_from_file: Option<GitFilePath>,
    pub pathspec_file_nul: bool,
    pub paths: Vec<GitPath>,
}
impl AddRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.all {
            a.push("--all".into());
        }
        if self.force {
            a.push("--force".into());
        }
        if let Some(path) = &self.pathspec_from_file {
            if !self.paths.is_empty() {
                return Err(err(
                    GitCliInputErrorKind::UnsupportedCombination,
                    "pathspec-from-file cannot combine with path arguments",
                ));
            }
            let mut flag = OsString::from("--pathspec-from-file=");
            flag.push(path.as_os_str());
            a.push(flag);
            if self.pathspec_file_nul {
                a.push("--pathspec-file-nul".into());
            }
            return Ok(a);
        }
        if self.pathspec_file_nul {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "--pathspec-file-nul requires --pathspec-from-file",
            ));
        }
        if self.all {
            if !self.paths.is_empty() {
                return Err(err(
                    GitCliInputErrorKind::UnsupportedCombination,
                    "--all cannot combine with path arguments",
                ));
            }
            return Ok(a);
        }
        push_paths(&mut a, &self.paths)?;
        Ok(a)
    }
}
git_op!(AddRequest, Add);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RmRequest {
    pub force: bool,
    pub paths: Vec<GitPath>,
}
impl RmRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.force {
            a.push("--force".into());
        }
        push_paths(&mut a, &self.paths)?;
        Ok(a)
    }
}
git_op!(RmRequest, Rm);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
}
impl ResetMode {
    const fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResetRequest {
    pub mode: ResetMode,
    pub target: GitRef,
    pub paths: Vec<GitPath>,
}
impl ResetRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = vec![self.mode.flag().into(), self.target.as_os_str().into()];
        if !self.paths.is_empty() {
            if self.mode != ResetMode::Mixed {
                return Err(err(
                    GitCliInputErrorKind::UnsupportedCombination,
                    "path-limited reset requires --mixed",
                ));
            }
            a.push("--".into());
            a.extend(self.paths.iter().map(|p| p.as_os_str().into()));
        }
        Ok(a)
    }
}
git_op!(ResetRequest, Reset);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreRequest {
    pub source: Option<GitRef>,
    pub staged: bool,
    pub paths: Vec<GitPath>,
}
impl RestoreRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if let Some(source) = &self.source {
            a.push("--source".into());
            a.push(source.as_os_str().into());
        }
        if self.staged {
            a.push("--staged".into());
        }
        push_paths(&mut a, &self.paths)?;
        Ok(a)
    }
}
git_op!(RestoreRequest, Restore);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckoutRequest {
    Paths {
        ours: bool,
        theirs: bool,
        paths: Vec<GitPath>,
    },
    Branch {
        create: bool,
        force: bool,
        no_track: bool,
        name: GitRef,
        start_point: Option<GitRef>,
    },
    Detach {
        target: GitRef,
    },
}
impl CheckoutRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        match self {
            Self::Paths {
                ours,
                theirs,
                paths,
            } => {
                if *ours && *theirs {
                    return Err(err(
                        GitCliInputErrorKind::UnsupportedCombination,
                        "checkout cannot request both --ours and --theirs",
                    ));
                }
                let mut a = Vec::new();
                if *ours {
                    a.push("--ours".into());
                }
                if *theirs {
                    a.push("--theirs".into());
                }
                push_paths(&mut a, paths)?;
                Ok(a)
            }
            Self::Branch {
                create,
                force,
                no_track,
                name,
                start_point,
            } => {
                let mut a = Vec::new();
                if !*create && *no_track {
                    return Err(err(
                        GitCliInputErrorKind::UnsupportedCombination,
                        "checkout --no-track requires create (-b/-B)",
                    ));
                }
                if *no_track {
                    a.push("--no-track".into());
                }
                if *create {
                    a.push(OsString::from(if *force { "-B" } else { "-b" }));
                } else if *force {
                    return Err(err(
                        GitCliInputErrorKind::UnsupportedCombination,
                        "force branch checkout requires create",
                    ));
                } else if start_point.is_some() {
                    return Err(err(
                        GitCliInputErrorKind::UnsupportedCombination,
                        "checkout start_point requires create (-b/-B)",
                    ));
                }
                a.push(name.as_os_str().into());
                if let Some(start) = start_point {
                    a.push(start.as_os_str().into());
                }
                Ok(a)
            }
            Self::Detach { target } => Ok(vec!["--detach".into(), target.as_os_str().into()]),
        }
    }
}
git_op!(CheckoutRequest, Checkout);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanRequest {
    pub directories: bool,
    pub force: bool,
}
impl CleanRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        if !self.force {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "clean requires --force",
            ));
        }
        let mut a = vec!["--force".into()];
        if self.directories {
            a.push("-d".into());
        }
        Ok(a)
    }
}
git_op!(CleanRequest, Clean);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplyRequest {
    pub patch: GitFilePath,
    pub cached: bool,
    pub index: bool,
    pub check: bool,
}
impl ApplyRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.cached && self.index {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "git apply cannot request both --cached and --index",
            ));
        }
        if self.cached {
            a.push("--cached".into());
        }
        if self.index {
            a.push("--index".into());
        }
        if self.check {
            a.push("--check".into());
        }
        a.push(self.patch.as_os_str().into());
        Ok(a)
    }
}
git_op!(ApplyRequest, Apply);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommitMessage {
    Literal(OsString),
    File(GitFilePath),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommitRequest {
    pub message: Option<CommitMessage>,
    pub amend: bool,
    pub no_edit: bool,
    pub allow_empty: bool,
    pub only: bool,
    pub pathspec_from_file: Option<GitFilePath>,
    pub pathspec_file_nul: bool,
    pub paths: Vec<GitPath>,
}
impl CommitRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.amend {
            a.push("--amend".into());
        }
        if self.allow_empty {
            a.push("--allow-empty".into());
        }
        if self.no_edit {
            a.push("--no-edit".into());
        }
        if self.only {
            a.push("--only".into());
        }
        match &self.message {
            Some(CommitMessage::Literal(message)) => {
                reject_value(message)?;
                a.push("-m".into());
                a.push(message.clone());
            }
            Some(CommitMessage::File(path)) => {
                a.push("--file".into());
                a.push(path.as_os_str().into());
            }
            // `--no-edit` amends with the old message, or concludes a merge
            // with the message the merge prepared.
            None if self.no_edit => {}
            None => {
                return Err(err(
                    GitCliInputErrorKind::UnsupportedCombination,
                    "commit requires a message unless --no-edit",
                ));
            }
        }
        if let Some(path) = &self.pathspec_from_file {
            if !self.paths.is_empty() {
                return Err(err(
                    GitCliInputErrorKind::UnsupportedCombination,
                    "pathspec-from-file cannot combine with path arguments",
                ));
            }
            let mut flag = OsString::from("--pathspec-from-file=");
            flag.push(path.as_os_str());
            a.push(flag);
            if self.pathspec_file_nul {
                a.push("--pathspec-file-nul".into());
            }
        } else if self.pathspec_file_nul {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "--pathspec-file-nul requires --pathspec-from-file",
            ));
        } else if !self.paths.is_empty() {
            a.push("--".into());
            a.extend(self.paths.iter().map(|p| p.as_os_str().into()));
        }
        Ok(a)
    }
}
git_op!(CommitRequest, Commit);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InterpretTrailersRequest {
    pub trailers: Vec<OsString>,
    pub in_place: Option<GitFilePath>,
    pub add_if_different: bool,
    pub add_if_missing: bool,
    /// Commit-message body fed on stdin when `in_place` is unset.
    pub stdin: Vec<u8>,
}
impl InterpretTrailersRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        if self.trailers.is_empty() {
            return Err(err(
                GitCliInputErrorKind::Empty,
                "at least one trailer is required",
            ));
        }
        if self.in_place.is_some() && !self.stdin.is_empty() {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "interpret-trailers cannot combine --in-place with stdin",
            ));
        }
        let mut a = Vec::new();
        if self.add_if_different {
            a.extend(["--if-exists".into(), "addIfDifferent".into()]);
        }
        if self.add_if_missing {
            a.extend(["--if-missing".into(), "add".into()]);
        }
        for trailer in &self.trailers {
            reject_value(trailer)?;
            a.push("--trailer".into());
            a.push(trailer.clone());
        }
        if let Some(path) = &self.in_place {
            a.push("--in-place".into());
            a.push(path.as_os_str().into());
        }
        Ok(a)
    }
}
impl GitOperation for InterpretTrailersRequest {
    fn operation(&self) -> GitCliOperation {
        GitCliOperation::InterpretTrailers
    }
    fn arguments(&self) -> Result<Vec<OsString>, GitCliInputError> {
        self.argv()
    }
    fn stdin(&self) -> Vec<u8> {
        self.stdin.clone()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BranchMutationRequest {
    Create {
        force: bool,
        name: GitRef,
        start_point: Option<GitRef>,
    },
    Delete {
        force: bool,
        name: GitRef,
    },
    SetUpstream {
        name: GitRef,
        upstream: GitRef,
    },
}
impl BranchMutationRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Create {
                force,
                name,
                start_point,
            } => {
                let mut a = Vec::new();
                if *force {
                    a.push("--force".into());
                }
                a.push(name.as_os_str().into());
                if let Some(start) = start_point {
                    a.push(start.as_os_str().into());
                }
                a
            }
            Self::Delete { force, name } => vec![
                OsString::from(if *force { "-D" } else { "-d" }),
                name.as_os_str().into(),
            ],
            Self::SetUpstream { name, upstream } => vec![
                "--set-upstream-to".into(),
                upstream.as_os_str().into(),
                name.as_os_str().into(),
            ],
        })
    }
}
git_op!(BranchMutationRequest, BranchMutation);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorktreeRequest {
    Add {
        branch: Option<GitRef>,
        /// Request a detached checkout instead of a branch-associated worktree.
        detach: bool,
        path: WorktreePath,
        start_point: Option<GitRef>,
    },
    Remove {
        force: bool,
        path: WorktreePath,
    },
}
impl WorktreeRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Add {
                branch,
                detach,
                path,
                start_point,
            } => {
                let mut a = vec!["add".into()];
                if *detach {
                    if branch.is_some() {
                        return Err(err(
                            GitCliInputErrorKind::UnsupportedCombination,
                            "detached worktree cannot create a branch",
                        ));
                    }
                    a.push("--detach".into());
                }
                if let Some(branch) = branch {
                    a.push("-b".into());
                    a.push(branch.as_os_str().into());
                }
                a.push(path.as_os_str().into());
                if let Some(start) = start_point {
                    a.push(start.as_os_str().into());
                }
                a
            }
            Self::Remove { force, path } => {
                let mut a = vec!["remove".into()];
                if *force {
                    a.push("--force".into());
                }
                a.push(path.as_os_str().into());
                a
            }
        })
    }
}
git_op!(WorktreeRequest, Worktree);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitRequest {
    pub directory: Option<GitPath>,
    pub initial_branch: Option<GitRef>,
    /// A repository with no working tree (`--bare`).
    pub bare: bool,
}
impl InitRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.bare {
            a.push("--bare".into());
        }
        if let Some(branch) = &self.initial_branch {
            a.push("--initial-branch".into());
            a.push(branch.as_os_str().into());
        }
        if let Some(directory) = &self.directory {
            a.push(directory.as_os_str().into());
        }
        Ok(a)
    }
}
git_op!(InitRequest, Init);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CloneRequest {
    pub url: GitUrl,
    pub directory: Option<GitPath>,
    /// Create a bare mirror containing all refs (`--mirror`).
    pub mirror: bool,
    /// A throwaway local clone that borrows the source's objects and checks
    /// nothing out (`--shared --no-checkout`).
    pub shared: bool,
    /// A clone beside the new one whose objects save fetching them, copied
    /// in so the new clone needs it no more (`--reference-if-able <path>
    /// --dissociate`).
    pub reference: Option<GitPath>,
}
impl CloneRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.mirror {
            a.push("--mirror".into());
        }
        if self.shared {
            a.extend(["--shared".into(), "--no-checkout".into()]);
        }
        if let Some(reference) = &self.reference {
            a.extend([
                "--reference-if-able".into(),
                reference.as_os_str().into(),
                "--dissociate".into(),
            ]);
        }
        a.push(self.url.as_os_str().into());
        if let Some(directory) = &self.directory {
            a.push(directory.as_os_str().into());
        }
        Ok(a)
    }
}
git_op!(CloneRequest, Clone);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SparseCheckoutRequest {
    Init { cone: bool },
    Set { paths: Vec<GitPath> },
    Disable,
}
impl SparseCheckoutRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Init { cone } => {
                let mut a = vec!["init".into()];
                if *cone {
                    a.push("--cone".into());
                }
                a
            }
            Self::Set { paths } => {
                if paths.is_empty() {
                    return Err(err(
                        GitCliInputErrorKind::Empty,
                        "sparse-checkout set requires paths",
                    ));
                }
                let mut a = vec!["set".into()];
                a.extend(paths.iter().map(|p| p.as_os_str().into()));
                a
            }
            Self::Disable => vec!["disable".into()],
        })
    }
}
git_op!(SparseCheckoutRequest, SparseCheckout);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RebaseRequest {
    Start {
        onto: Option<GitRef>,
        upstream: GitRef,
        branch: Option<GitRef>,
    },
    Continue,
    Skip,
    Abort,
}
impl RebaseRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Start {
                onto,
                upstream,
                branch,
            } => {
                let mut a = Vec::new();
                if let Some(onto) = onto {
                    a.push("--onto".into());
                    a.push(onto.as_os_str().into());
                }
                a.push(upstream.as_os_str().into());
                if let Some(branch) = branch {
                    a.push(branch.as_os_str().into());
                }
                a
            }
            Self::Continue => vec!["--continue".into()],
            Self::Skip => vec!["--skip".into()],
            Self::Abort => vec!["--abort".into()],
        })
    }
}
git_op!(RebaseRequest, Rebase);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeRequest {
    Commit {
        theirs: GitRef,
        no_edit: bool,
        /// Force the `ours` strategy so the first parent's tree survives the
        /// two-parent commit. The only way to build a projection commit whose
        /// tree is the merged tree while recording `stable` as a second parent.
        strategy_ours: bool,
    },
    FastForward {
        target: GitRef,
    },
    /// A merge commit even where a fast-forward would do, with `message`.
    NoFastForward {
        theirs: GitRef,
        message: OsString,
    },
    Abort,
}
impl MergeRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Commit {
                theirs,
                no_edit,
                strategy_ours,
            } => {
                let mut a = Vec::new();
                if *strategy_ours {
                    a.push("-s".into());
                    a.push("ours".into());
                }
                if *no_edit {
                    a.push("--no-edit".into());
                }
                a.push(theirs.as_os_str().into());
                a
            }
            Self::FastForward { target } => {
                vec!["--ff-only".into(), target.as_os_str().into()]
            }
            Self::NoFastForward { theirs, message } => {
                reject_value(message)?;
                vec![
                    "--no-ff".into(),
                    "--no-edit".into(),
                    "-m".into(),
                    message.clone(),
                    theirs.as_os_str().into(),
                ]
            }
            Self::Abort => vec!["--abort".into()],
        })
    }
}
git_op!(MergeRequest, Merge);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullRequest {
    pub remote: GitRemote,
    pub refspec: Option<GitRefspec>,
    /// Refuse a merge commit while synchronizing a checked-out branch.
    pub fast_forward_only: bool,
}
impl PullRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.fast_forward_only {
            a.push("--ff-only".into());
        }
        a.push(self.remote.as_os_str().into());
        if let Some(refspec) = &self.refspec {
            a.push(refspec.as_os_str().into());
        }
        Ok(a)
    }
}
git_op!(PullRequest, Pull);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StashRequest {
    Push {
        message: Option<OsString>,
        include_untracked: bool,
    },
    List,
    Pop,
    Drop,
}
impl StashRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Push {
                message,
                include_untracked,
            } => {
                let mut a = vec!["push".into()];
                if *include_untracked {
                    a.push("-u".into());
                }
                if let Some(message) = message {
                    reject_value(message)?;
                    a.push("-m".into());
                    a.push(message.clone());
                }
                a
            }
            Self::List => vec!["list".into(), "--format=%gD %gs".into()],
            Self::Pop => vec!["pop".into()],
            Self::Drop => vec!["drop".into()],
        })
    }
}
git_op!(StashRequest, Stash);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FetchMode {
    Standard,
    PruneTags,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FetchRequest {
    pub remote: GitRemote,
    pub refspec: Option<GitRefspec>,
    pub quiet: bool,
    /// Skip the tag auto-follow a bounded single-object fetch does not want.
    pub no_tags: bool,
    pub mode: FetchMode,
}
impl FetchRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        if self.no_tags && self.mode == FetchMode::PruneTags {
            return Err(err(
                GitCliInputErrorKind::UnsupportedCombination,
                "fetch cannot combine --no-tags and --tags",
            ));
        }
        let mut a = Vec::new();
        if self.no_tags {
            a.push("--no-tags".into());
        }
        if self.quiet {
            a.push("--quiet".into());
        }
        a.push(self.remote.as_os_str().into());
        if self.mode == FetchMode::PruneTags {
            a.push("--prune".into());
            a.push("--tags".into());
        }
        if let Some(refspec) = &self.refspec {
            a.push(refspec.as_os_str().into());
        }
        Ok(a)
    }
}
git_op!(FetchRequest, Fetch);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForceWithLease {
    Enabled,
    /// Require the remote reference to retain this exact object ID.
    Expecting {
        reference: GitRef,
        oid: GitRef,
    },
    /// Require the remote reference to be absent (empty `<expect>` after the colon).
    ExpectingAbsent {
        reference: GitRef,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitPushTarget {
    Configured(GitRemote),
    Url(GitUrl),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushRequest {
    pub remote: GitPushTarget,
    pub refspecs: Vec<GitRefspec>,
    pub force_with_lease: Option<ForceWithLease>,
    /// Set the upstream to the explicit destination after a successful push.
    pub set_upstream: bool,
    /// Delete destination refs absent from the pushed source set (`--prune`).
    pub prune: bool,
}
impl PushRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        if self.refspecs.is_empty() {
            return Err(err(
                GitCliInputErrorKind::Empty,
                "push requires at least one refspec",
            ));
        }
        let mut a = Vec::new();
        if self.prune {
            a.push("--prune".into());
        }
        if self.set_upstream {
            a.push("--set-upstream".into());
        }
        match &self.force_with_lease {
            Some(ForceWithLease::Enabled) => a.push("--force-with-lease".into()),
            Some(ForceWithLease::Expecting { reference, oid }) => {
                let mut flag = OsString::from("--force-with-lease=");
                flag.push(reference.as_os_str());
                flag.push(":");
                flag.push(oid.as_os_str());
                a.push(flag);
            }
            Some(ForceWithLease::ExpectingAbsent { reference }) => {
                let mut flag = OsString::from("--force-with-lease=");
                flag.push(reference.as_os_str());
                flag.push(":");
                a.push(flag);
            }
            None => {}
        }
        a.push(match &self.remote {
            GitPushTarget::Configured(remote) => remote.as_os_str().into(),
            GitPushTarget::Url(url) => url.as_os_str().into(),
        });
        a.extend(
            self.refspecs
                .iter()
                .map(|refspec| refspec.as_os_str().into()),
        );
        Ok(a)
    }
}
git_op!(PushRequest, Push);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitLsRemoteTarget {
    Configured(GitRemote),
    Url(GitUrl),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LsRemoteRequest {
    pub remote: GitLsRemoteTarget,
    pub patterns: Vec<GitRef>,
    /// Restrict results to `refs/heads/*` (`--heads`).
    pub heads: bool,
    /// Exit 2 when no matching refs are found (`--exit-code`).
    pub exit_code: bool,
}
impl LsRemoteRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a = Vec::new();
        if self.exit_code {
            a.push("--exit-code".into());
        }
        if self.heads {
            a.push("--heads".into());
        }
        a.push(match &self.remote {
            GitLsRemoteTarget::Configured(remote) => remote.as_os_str().into(),
            GitLsRemoteTarget::Url(url) => url.as_os_str().into(),
        });
        a.extend(self.patterns.iter().map(|p| p.as_os_str().into()));
        Ok(a)
    }
}
git_op!(LsRemoteRequest, LsRemote);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TagMutationRequest {
    Create {
        force: bool,
        name: GitRef,
        target: Option<GitRef>,
        message: Option<OsString>,
    },
    Delete {
        name: GitRef,
    },
}
impl TagMutationRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Create {
                force,
                name,
                target,
                message,
            } => {
                let mut a = Vec::new();
                if *force {
                    a.push("--force".into());
                }
                if let Some(message) = message {
                    reject_value(message)?;
                    a.push("-m".into());
                    a.push(message.clone());
                }
                a.push(name.as_os_str().into());
                if let Some(target) = target {
                    a.push(target.as_os_str().into());
                }
                a
            }
            Self::Delete { name } => vec!["--delete".into(), name.as_os_str().into()],
        })
    }
}
git_op!(TagMutationRequest, TagMutation);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmoduleRequest {
    Update {
        init: bool,
        recursive: bool,
    },
    Foreach {
        quiet: bool,
        recursive: bool,
        command: Vec<GitToken>,
    },
}
impl SubmoduleRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(match self {
            Self::Update { init, recursive } => {
                let mut a = vec!["update".into()];
                if *init {
                    a.push("--init".into());
                }
                if *recursive {
                    a.push("--recursive".into());
                }
                a
            }
            Self::Foreach {
                quiet,
                recursive,
                command,
            } => {
                if command.is_empty() {
                    return Err(err(
                        GitCliInputErrorKind::Empty,
                        "submodule foreach requires a command",
                    ));
                }
                let mut a = vec!["foreach".into()];
                if *quiet {
                    a.push("--quiet".into());
                }
                if *recursive {
                    a.push("--recursive".into());
                }
                a.extend(command.iter().map(|t| t.as_os_str().into()));
                a
            }
        })
    }
}
git_op!(SubmoduleRequest, SubmoduleUpdate);

#[cfg(test)]
mod tests {
    use super::{ExactDiffRequest, GitOperation as _};
    use crate::git::GitRef;

    #[test]
    fn numstat_diff_pins_nul_and_rename_semantics() {
        let request = ExactDiffRequest {
            cached: false,
            binary: false,
            no_ext_diff: true,
            no_index: false,
            numstat_z_rename_50: true,
            unified_context: None,
            name_only: false,
            name_status: false,
            quiet: false,
            exit_code: false,
            base: Some(GitRef::new("base").expect("base")),
            head: Some(GitRef::new("head").expect("head")),
            paths: Vec::new(),
        };
        assert_eq!(
            request.arguments().expect("argv"),
            ["--no-ext-diff", "--numstat", "-z", "-M50%", "base", "head"]
                .map(std::ffi::OsString::from)
        );
    }
}

/// `git merge-file -p` of three files for `implement-epic rows` (#9194). With
/// `diff3`, the re-merge's fixed `--diff3 --marker-size=32 -L ours -L base -L
/// theirs` options come first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeFileRequest {
    pub diff3: bool,
    pub ours: GitPath,
    pub base: GitPath,
    pub theirs: GitPath,
}
impl MergeFileRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a: Vec<OsString> = vec!["-p".into()];
        if self.diff3 {
            a.extend(
                [
                    "--diff3",
                    "--marker-size=32",
                    "-L",
                    "ours",
                    "-L",
                    "base",
                    "-L",
                    "theirs",
                ]
                .map(OsString::from),
            );
        }
        a.extend([&self.ours, &self.base, &self.theirs].map(|p| p.as_os_str().into()));
        Ok(a)
    }
}
git_op!(MergeFileRequest, MergeFile);

/// The fixed `-U0` word diff of two token files for `implement-epic rows`
/// (#9194): `git diff --no-index` with its options pinned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WordDiffRequest {
    pub old: GitPath,
    pub new: GitPath,
}
impl WordDiffRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let mut a: Vec<OsString> = [
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--text",
            "--inter-hunk-context=0",
            "--diff-algorithm=myers",
            "-U0",
            "--",
        ]
        .map(OsString::from)
        .to_vec();
        a.extend([&self.old, &self.new].map(|p| p.as_os_str().into()));
        Ok(a)
    }
}
git_op!(WordDiffRequest, ExactDiff);

/// `git range-diff` of a PR's own commits from two heads for `implement-epic
/// lift-carry` (#9202): `<old base>..<old head>` against `<new base>..<new
/// head>`, with color and notes off.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RangeDiffRequest {
    pub old_base: GitRef,
    pub old_head: GitRef,
    pub new_base: GitRef,
    pub new_head: GitRef,
}
impl RangeDiffRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        let range = |base: &GitRef, head: &GitRef| {
            let mut range = base.as_os_str().to_os_string();
            range.push("..");
            range.push(head.as_os_str());
            range
        };
        Ok(vec![
            "--no-color".into(),
            "--no-notes".into(),
            range(&self.old_base, &self.old_head),
            range(&self.new_base, &self.new_head),
        ])
    }
}
git_op!(RangeDiffRequest, RangeDiff);

/// `git merge-tree --write-tree` of two commits for `implement-epic
/// lift-carry` (#9202): the merged tree, then the conflicted paths, each
/// NUL-terminated, with no messages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTreeRequest {
    pub first: GitRef,
    pub second: GitRef,
}
impl MergeTreeRequest {
    fn argv(&self) -> Result<Vec<OsString>, GitCliInputError> {
        Ok(vec![
            "--write-tree".into(),
            "--name-only".into(),
            "--no-messages".into(),
            "-z".into(),
            self.first.as_os_str().into(),
            self.second.as_os_str().into(),
        ])
    }
}
git_op!(MergeTreeRequest, MergeTree);
