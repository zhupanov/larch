//! The panel's one snapshot of larch's source, and each reviewer's clone of
//! it.
//!
//! `<run>/panel/source` is a repository that holds the snapshot's commit: a
//! shared clone of the larch checkout that has it, or a fetch of that one
//! commit from upstream. With no commit to be had, `<run>/panel/shipped` holds
//! a copy of the installed plugin's text instead. `<run>/panel/snapshot`
//! records which, once for the audit, and every later call reads the record.

use crate::{
    implement_commit_route_commands::repo_root_of,
    implement_epic_commands::{
        bindings,
        clone::{Git, failed, git_ref},
        version::Identity,
        write_atomic,
    },
};
use larch_adapters::{
    CheckoutRequest, CloneRequest, FetchMode, FetchRequest, GitPath, GitRefspec, GitRemote, GitUrl,
    GixRepository, InitRequest, RemoteMutationRequest,
};
use larch_core::{
    RepositoryRead as _, Revision, StatusOptions,
    audit_epic_run::{
        panel::{Origin, PANEL_DIR, SNAPSHOT_FILE, Snapshot, shipped},
        read::skill_part,
        settings,
    },
    implement_epic::version::UNKNOWN,
};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const SOURCE: &str = "source";
const SHIPPED: &str = "shipped";
const CLONE: &str = "clone";

/// The tree one reviewer reads.
pub struct Tree {
    pub clone: PathBuf,
    /// The staged head: the commit, or the shipped tree's hash.
    pub head: String,
    pub shipped: bool,
}

/// Where a snapshot may come from.
pub struct Sources {
    /// The installed plugin.
    pub root: PathBuf,
    /// The directory the audit runs in.
    pub cwd: PathBuf,
    /// The installed release's version and source commit, `-` when unknown.
    pub version: String,
    pub source: String,
    /// What larch's upstream repository is fetched from.
    pub upstream: String,
}

impl Sources {
    /// This process's.
    ///
    /// # Errors
    /// Refuses with no plugin directory, or a malformed upstream setting.
    pub fn here() -> Result<Self, String> {
        let root = bindings::env("CLAUDE_PLUGIN_ROOT")
            .filter(|root| !root.is_empty())
            .ok_or("CLAUDE_PLUGIN_ROOT is unset, so no installed larch is known")?;
        let upstream = settings::read(
            bindings::env,
            skill_part::UPSTREAM_SETTING,
            skill_part::DEFAULT_UPSTREAM.to_owned(),
            "owner/repo",
            skill_part::upstream,
        )?;
        let larch = Identity::running();
        Ok(Self {
            root: PathBuf::from(root),
            cwd: env::current_dir().map_err(|error| format!("no working directory: {error}"))?,
            version: larch.version,
            source: larch.source,
            upstream: format!("https://github.com/{upstream}.git"),
        })
    }
}

/// The tree of the reviewer whose directory is `dir`, made at its first call,
/// of the audit's snapshot, taken at the audit's first.
///
/// # Errors
/// Refuses a tree that is no longer the snapshot's, and names what could not
/// be read or written.
pub async fn reviewer_tree(run: &Path, dir: &Path) -> Result<Tree, String> {
    let panel = run.join(PANEL_DIR);
    let snapshot = match recorded(&panel)? {
        Some(snapshot) => snapshot,
        None => take(&panel, &Sources::here()?).await?,
    };
    tree_of(&panel, dir, &snapshot).await
}

/// The recorded snapshot, if one is.
fn recorded(panel: &Path) -> Result<Option<Snapshot>, String> {
    let path = panel.join(SNAPSHOT_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => Snapshot::parse(&text)
            .map(Some)
            .ok_or_else(|| format!("{} is no snapshot record", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Take the audit's snapshot, or read the one another call took meanwhile.
///
/// The first call holds a file lock until its record is there. The system
/// drops the lock of a call that dies, and the next one starts afresh.
///
/// # Errors
/// Names what could not be written, nothing being recorded.
pub async fn take(panel: &Path, sources: &Sources) -> Result<Snapshot, String> {
    let path = panel.join(".snapshot.lock");
    let named = |error: io::Error| format!("{}: {error}", path.display());
    let lock = fs::File::create(&path).map_err(named)?;
    lock.lock().map_err(named)?;
    if let Some(snapshot) = recorded(panel)? {
        return Ok(snapshot);
    }
    let snapshot = match commit(&panel.join(SOURCE), sources).await {
        Ok(snapshot) => snapshot,
        Err(why) => {
            let to = panel.join(SHIPPED);
            clear(&to)?;
            shipped::copy(&sources.root, &to)?;
            Snapshot::Shipped {
                version: sources.version.clone(),
                why,
            }
        }
    };
    write_atomic(&panel.join(SNAPSHOT_FILE), &snapshot.render())?;
    Ok(snapshot)
}

/// Remove a directory an earlier call left half made.
fn clear(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(format!("{}: {error}", dir.display()))
        }
        _ => Ok(()),
    }
}

/// The root of the larch development checkout that holds `dir`. A release's
/// tree has no Rust source, so an installed release's clone is none.
fn larch_checkout(dir: &Path) -> Option<PathBuf> {
    repo_root_of(dir).filter(|root| {
        root.join("crates/larch-core/Cargo.toml").is_file()
            && root.join("skills/implement-epic/SKILL.md").is_file()
    })
}

/// Make `source` hold the commit the installed larch was cut from.
///
/// # Errors
/// Says why there is no such commit to be had.
async fn commit(source: &Path, sources: &Sources) -> Result<Snapshot, String> {
    clear(source)?;
    let installed = larch_checkout(&sources.root).filter(|root| {
        // A plugin that only lies in some larch checkout is not that checkout.
        matches!((root.canonicalize(), sources.root.canonicalize()), (Ok(top), Ok(plugin)) if top == plugin)
    });
    let sha = match &installed {
        Some(root) => resolve(root, "HEAD")?,
        None if sources.source == UNKNOWN => {
            return Err("no source commit is known for the installed larch".to_owned());
        }
        None => sources.source.clone(),
    };
    let checkout = installed
        .or_else(|| larch_checkout(&sources.cwd))
        .filter(|root| resolve(root, &sha).is_ok_and(|found| found == sha));
    let snapshot = |origin, dirty| Snapshot::Commit {
        sha: sha.clone(),
        origin,
        dirty,
    };
    if let Some(root) = checkout {
        shared_clone(&root, source).await?;
        verified(source, &sha)?;
        return Ok(snapshot(Origin::Checkout, dirty(&root)?));
    }
    fetch(source, &sources.upstream, &sha).await?;
    verified(source, &sha)?;
    Ok(snapshot(Origin::Upstream, false))
}

/// The commit `revision` names in the repository at `dir`.
fn resolve(dir: &Path, revision: &str) -> Result<String, String> {
    GixRepository::open(dir)
        .map_err(|error| format!("{} is no git repository: {error}", dir.display()))?
        .resolve_revision(&Revision::new(revision))
        .map(|id| id.to_hex())
        .map_err(|error| format!("{revision} does not resolve: {error}"))
}

/// Refuse a repository in which git doesn't resolve `sha` as that commit.
fn verified(dir: &Path, sha: &str) -> Result<(), String> {
    let found = resolve(dir, &format!("{sha}^{{commit}}"))?;
    if found == sha {
        Ok(())
    } else {
        Err(format!("{sha} resolves to another commit, {found}"))
    }
}

/// Whether the checkout at `dir` has an uncommitted edit, a new file included.
fn dirty(dir: &Path) -> Result<bool, String> {
    let status = GixRepository::open(dir)
        .and_then(|repository| {
            repository.local_status(&StatusOptions {
                pathspecs: Vec::new(),
                include_untracked: true,
                include_ignored: false,
            })
        })
        .map_err(|error| format!("cannot read {}'s status: {error}", dir.display()))?;
    Ok(!status.tree_to_index.is_empty()
        || !status.index_to_worktree.is_empty()
        || !status.unmerged.is_empty()
        || !status.untracked.is_empty())
}

/// `git clone --shared --no-checkout <from> <to>`.
async fn shared_clone(from: &Path, to: &Path) -> Result<(), String> {
    let (Some(parent), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(format!("{} names no directory", to.display()));
    };
    let git = Git::new(parent);
    let request = CloneRequest {
        url: GitUrl::new(from.as_os_str()).map_err(|error| error.to_string())?,
        directory: Some(GitPath::new(name).map_err(|error| error.to_string())?),
        mirror: false,
        shared: true,
    };
    git.cli()?
        .clone_repository(request, &git.cancellation)
        .await
        .map_err(|error| failed(&format!("clone {}", from.display()), &error))?;
    Ok(())
}

/// Fetch `sha` alone from `url`, by its full id, into a new repository at
/// `dir`, as a branch, so that a clone of it has the commit.
async fn fetch(dir: &Path, url: &str, sha: &str) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let git = Git::new(dir);
    let cli = git.cli()?;
    let init = InitRequest {
        directory: None,
        initial_branch: Some(git_ref("snapshot")?),
        bare: false,
    };
    cli.init(init, &git.cancellation)
        .await
        .map_err(|error| failed("make a repository", &error))?;
    let remote = GitRemote::new("origin").map_err(|error| error.to_string())?;
    let add = RemoteMutationRequest::Add {
        name: remote.clone(),
        url: GitUrl::new(url).map_err(|error| error.to_string())?,
    };
    cli.remote_mutation(add, &git.cancellation)
        .await
        .map_err(|error| failed("add larch's upstream", &error))?;
    let request = FetchRequest {
        remote,
        refspec: Some(
            // Not `refs/heads/`: git refuses any object but a commit there,
            // and `verified` says which it was.
            GitRefspec::new(format!("{sha}:refs/remotes/origin/snapshot"))
                .map_err(|error| error.to_string())?,
        ),
        quiet: true,
        no_tags: true,
        mode: FetchMode::Standard,
    };
    cli.fetch(request, &git.cancellation)
        .await
        .map_err(|error| failed(&format!("fetch {sha} from {url}"), &error))?;
    Ok(())
}

/// The reviewer's tree in `dir`, made whole under another name and renamed
/// into place, so that one half made is never read.
async fn tree_of(panel: &Path, dir: &Path, snapshot: &Snapshot) -> Result<Tree, String> {
    let clone = dir.join(CLONE);
    let making = dir.join(format!(".{CLONE}-{}", std::process::id()));
    let made = clone.exists();
    if !made {
        clear(&making)?;
    }
    let (head, shipped) = match snapshot {
        Snapshot::Commit { sha, .. } => {
            if !made {
                shared_clone(&panel.join(SOURCE), &making).await?;
                let git = Git::new(&making);
                let request = CheckoutRequest::Detach {
                    target: git_ref(sha)?,
                };
                git.cli()?
                    .checkout(request, &git.cancellation)
                    .await
                    .map_err(|error| failed(&format!("check out {sha}"), &error))?;
            }
            (sha.clone(), false)
        }
        Snapshot::Shipped { version, .. } => {
            let from = panel.join(SHIPPED);
            if !made {
                shipped::copy(&from, &making)?;
            }
            (shipped::head(version, &from)?, true)
        }
    };
    if !made {
        fs::rename(&making, &clone).map_err(|error| format!("{}: {error}", clone.display()))?;
    }
    let found = match snapshot {
        Snapshot::Commit { .. } => resolve(&clone, "HEAD")?,
        Snapshot::Shipped { version, .. } => shipped::head(version, &clone)?,
    };
    if found != head {
        return Err(format!(
            "{} is at {found}, not at the snapshot's {head}",
            clone.display()
        ));
    }
    Ok(Tree {
        clone,
        head,
        shipped,
    })
}

#[cfg(test)]
mod tests;
