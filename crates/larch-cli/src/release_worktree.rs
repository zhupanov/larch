//! Worktrees that release commands build in.
//!
//! Most work runs in a temporary worktree that is removed right after. The one
//! exception is the early build: `release prebuild` compiles the release branch
//! commit in a kept worktree while the release PR's CI runs, and `release
//! build-assets` later moves that same worktree to the tagged commit. A build in
//! another directory could not reuse the work, because the compiler flags contain
//! the path.

use std::{
    env, fs, io,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use larch_adapters::{
    CheckoutRequest, GitCli, GitCliPolicy, GitRef, GixRepository, SecureTempDir, TemporaryRoot,
    TokioProcessRunner, WorktreePath, WorktreeRequest,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    IndexFlags, RepositoryRead as _, Revision, StatusOptions, cleanup_cache_sessions_root,
};

use crate::release_build::timed;

/// How long one try at the lock lasts. A child started between fork and exec
/// shares a released lock for a moment.
const LOCK_WAIT: Duration = Duration::from_secs(1);
const CLAIM_POLL: Duration = Duration::from_secs(5);
/// How long a claim waits for a running early build. The rest of the asset job's
/// budget must cover a build from scratch and the signing workflow.
const CLAIM_WAIT: Duration = Duration::from_mins(40);
const BUILD_PREFIX: &str = "build-";
const WORKTREE: &str = "worktree";
const READY: &str = "ready";

/// Git worktree operations on one repository.
pub struct Worktrees<'a> {
    pub repo_root: &'a Path,
    pub runtime: &'a LarchRuntime,
    pub cancellation: &'a Cancellation,
    pub runner: &'a TokioProcessRunner,
}

impl Worktrees<'_> {
    fn git(&self, directory: &Path) -> Result<GitCli<'_, TokioProcessRunner>, String> {
        let policy =
            GitCliPolicy::new(directory.to_path_buf()).map_err(|error| error.to_string())?;
        Ok(GitCli::new(self.runner, policy))
    }

    fn change(&self, request: WorktreeRequest, cancellation: &Cancellation) -> Result<(), String> {
        self.runtime
            .block_on(self.git(self.repo_root)?.worktree(request, cancellation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn add(&self, path: &Path, commit: &str) -> Result<(), String> {
        let request = WorktreeRequest::Add {
            branch: None,
            detach: true,
            path: WorktreePath::new(path.to_path_buf()).map_err(|error| error.to_string())?,
            start_point: Some(GitRef::new(commit).map_err(|error| error.to_string())?),
        };
        self.change(request, self.cancellation)
    }

    /// Remove a worktree, also after a cancellation. Git's own time limit
    /// still applies.
    fn remove(&self, path: &Path) -> Result<(), String> {
        let request = WorktreeRequest::Remove {
            force: true,
            path: WorktreePath::new(path.to_path_buf()).map_err(|error| error.to_string())?,
        };
        self.change(request, &Cancellation::new())
    }

    /// Check out the tagged commit, if the early commit has the merged sources.
    ///
    /// Cargo alone cannot be trusted across different sources: a crate that
    /// lists its modules with `automod::dir!` is not compiled again when a file
    /// is added. The tagged commit adds only the generated `plugin/`, which
    /// `release stage` proves, so equal trees mean equal compiler input.
    fn move_to_tagged(
        &self,
        worktree: &Path,
        early: &str,
        commits: ReleaseCommits<'_>,
    ) -> Result<(), String> {
        let repository = GixRepository::open(self.repo_root).map_err(|error| error.to_string())?;
        let tree = |commit: &str| {
            repository
                .resolve_revision(&Revision::new(format!("{commit}^{{tree}}").into_bytes()))
                .map_err(|error| error.to_string())
        };
        if tree(early)? != tree(commits.merged)? {
            return Err("the merged commit has other files than the early build".to_owned());
        }
        let target = GitRef::new(commits.tagged).map_err(|error| error.to_string())?;
        self.runtime
            .block_on(
                self.git(worktree)?
                    .checkout(CheckoutRequest::Detach { target }, self.cancellation),
            )
            .map_err(|error| error.to_string())?;
        require_pristine(worktree)
    }

    /// Run `operate` in a detached temporary worktree checked out at `commit`.
    ///
    /// The worktree is always removed, whether or not `operate` succeeds.
    pub fn with_temporary<T>(
        &self,
        commit: &str,
        prefix: &str,
        operate: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        let temporary_root =
            TemporaryRoot::resolve(Some(&env::temp_dir())).map_err(|error| error.to_string())?;
        let temporary =
            SecureTempDir::create(&temporary_root, prefix).map_err(|error| error.to_string())?;
        let worktree = temporary.path().join("worktree");
        let result = self
            .add(&worktree, commit)
            .and_then(|()| operate(&worktree));
        if result.is_err() && !worktree.exists() {
            return result;
        }
        let removed = self.remove(&worktree).map_err(|error| {
            // The temporary directory is reclaimed on drop, but a failed removal
            // leaves the repository's worktree administrative entry behind; name
            // the path so an operator can `git worktree prune` it.
            format!(
                "failed to remove temporary release worktree {}: {error}",
                worktree.display()
            )
        });
        if let (Err(_), Err(error)) = (&result, &removed) {
            eprintln!("release build: {error}");
        }
        // Surface an operation failure first; otherwise a cleanup failure fails closed.
        result.and_then(|value| removed.map(|()| value))
    }
}

/// Where release commands keep work between runs, one directory per user.
pub fn release_cache_root() -> PathBuf {
    cleanup_cache_sessions_root(
        env::var_os("XDG_CACHE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
    .with_file_name("release-build")
}

/// Create `root` for this user alone, or prove that it already is.
///
/// # Errors
/// Returns a message for a link, a directory others can enter, or a failure.
pub fn require_private(root: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
        .map_err(|error| failed(root, &error))?;
    let metadata = fs::symlink_metadata(root).map_err(|error| failed(root, &error))?;
    if metadata.is_dir() && metadata.mode() & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(format!("{} is not a private directory", root.display()))
    }
}

/// The commits of a release: the tagged one, and its first parent on `main`.
#[derive(Clone, Copy)]
pub struct ReleaseCommits<'a> {
    pub tagged: &'a str,
    pub merged: &'a str,
}

/// The early build, held under an exclusive system lock on its root.
///
/// Every early build gets a new directory below the root, so a compiler that
/// outlived its killed parent can never write into a later one. The `ready` file
/// names the compiled commit. It exists only while a complete early build waits
/// to be claimed.
pub struct EarlyBuild<'a> {
    worktrees: &'a Worktrees<'a>,
    root: &'a Path,
    directory: PathBuf,
    _lock: fs::File,
}

impl<'a> EarlyBuild<'a> {
    /// Replace any earlier early build with one of `commit` made by `compile`.
    ///
    /// # Errors
    /// Returns a message when another process holds the early build, or when the
    /// checkout or `compile` fails. A failure leaves no early build behind.
    pub fn create(
        root: &'a Path,
        worktrees: &'a Worktrees<'a>,
        commit: &str,
        compile: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        let lock =
            lock(root)?.ok_or_else(|| "another process is using the early build".to_owned())?;
        discard_all(root, worktrees)?;
        let directory = tempfile::Builder::new()
            .prefix(BUILD_PREFIX)
            .tempdir_in(root)
            .map_err(|error| failed(root, &error))?
            .keep();
        let build = Self {
            worktrees,
            root,
            directory,
            _lock: lock,
        };
        let ready = build.directory.join(READY);
        let made = worktrees
            .add(&build.worktree(), commit)
            .and_then(|()| compile(&build.worktree()))
            .and_then(|()| fs::write(&ready, commit).map_err(|error| failed(&ready, &error)));
        if made.is_err() {
            build.discard();
        }
        made
    }

    /// Take the early build, if a usable one exists, and move it to the tagged
    /// commit. `compile` must succeed there again, which proves the compiled
    /// output usable.
    ///
    /// While another process holds the early build, `wait` runs between tries,
    /// for [`CLAIM_WAIT`] at most. Without a usable early build this returns
    /// `None`, and the caller builds from scratch elsewhere.
    ///
    /// # Errors
    /// Returns only an error from `wait`.
    pub fn claim(
        root: &'a Path,
        worktrees: &'a Worktrees<'a>,
        commits: ReleaseCommits<'_>,
        compile: impl FnOnce(&Path) -> Result<(), String>,
        mut wait: impl FnMut(Duration) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut waited = Duration::ZERO;
        let lock = timed("early build: wait", || {
            loop {
                match lock(root) {
                    Ok(Some(lock)) => return Ok(Some(lock)),
                    Ok(None) if waited < CLAIM_WAIT => {
                        if waited.is_zero() {
                            eprintln!("release build: waiting for the early build to finish");
                        }
                        wait(CLAIM_POLL)?;
                        waited += CLAIM_POLL + LOCK_WAIT;
                    }
                    Ok(None) => {
                        eprintln!("release build: the early build is still running, not waiting");
                        return Ok(None);
                    }
                    Err(error) => {
                        eprintln!("release build: cannot use the early build: {error}");
                        return Ok(None);
                    }
                }
            }
        })?;
        let Some(lock) = lock else {
            return Ok(None);
        };
        let usable = take_ready(root).and_then(|(directory, early)| {
            let worktree = directory.join(WORKTREE);
            worktrees.move_to_tagged(&worktree, &early, commits)?;
            compile(&worktree)?;
            Ok(directory)
        });
        match usable {
            Ok(directory) => Ok(Some(Self {
                worktrees,
                root,
                directory,
                _lock: lock,
            })),
            Err(error) => {
                eprintln!("release build: no usable early build: {error}");
                // Still under the lock: this removes every early build below
                // the root, and nobody else may have started one.
                discard_or_warn(root, worktrees);
                drop(lock);
                Ok(None)
            }
        }
    }

    /// Run `operate` in the claimed worktree, then remove it either way.
    ///
    /// # Errors
    /// Returns the error of `operate`. A failed removal is only a warning: the
    /// next early build removes what is left.
    pub fn finish<T>(self, operate: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
        let result = operate(&self.worktree());
        self.discard();
        result
    }

    fn worktree(&self) -> PathBuf {
        self.directory.join(WORKTREE)
    }

    fn discard(&self) {
        discard_or_warn(self.root, self.worktrees);
    }
}

fn failed(path: &Path, error: &io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Try briefly to lock `root`. `None` means another process holds it.
fn lock(root: &Path) -> Result<Option<fs::File>, String> {
    require_private(root)?;
    let path = root.join("lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| failed(&path, &error))?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(failed(&path, &error)),
        }
    }
}

/// The directories of all early builds below `root`, live or left behind.
///
/// Links are not followed, here or in an entry, so nothing outside is touched.
fn builds(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root).map_err(|error| failed(root, &error))? {
        let entry = entry.map_err(|error| failed(root, &error))?;
        let kind = entry.file_type().map_err(|error| failed(root, &error))?;
        if kind.is_dir()
            && !entry.path().join(WORKTREE).is_symlink()
            && entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(BUILD_PREFIX.as_bytes())
        {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Consume the `ready` file. Returns its directory and the compiled commit.
fn take_ready(root: &Path) -> Result<(PathBuf, String), String> {
    for directory in builds(root)? {
        let ready = directory.join(READY);
        if ready.is_file() {
            let commit = fs::read_to_string(&ready).map_err(|error| failed(&ready, &error))?;
            fs::remove_file(&ready).map_err(|error| failed(&ready, &error))?;
            return Ok((directory, commit));
        }
    }
    Err("none completed".to_owned())
}

fn discard_all(root: &Path, worktrees: &Worktrees<'_>) -> Result<(), String> {
    for directory in builds(root)? {
        // Git refuses when the worktree is gone or belongs to another clone.
        // That clone then drops its own record when it prunes worktrees.
        let _refused = worktrees.remove(&directory.join(WORKTREE));
        fs::remove_dir_all(&directory).map_err(|error| failed(&directory, &error))?;
    }
    Ok(())
}

fn discard_or_warn(root: &Path, worktrees: &Worktrees<'_>) {
    if let Err(error) = discard_all(root, worktrees) {
        eprintln!("release build: the early build was not removed: {error}");
    }
}

/// Require a checkout with nothing in it but its commit and `target/`.
///
/// A new worktree is like this by construction, so a reused one must prove it.
fn require_pristine(worktree: &Path) -> Result<(), String> {
    let status = GixRepository::open(worktree)
        .and_then(|repository| {
            repository.local_status(&StatusOptions {
                pathspecs: Vec::new(),
                include_untracked: true,
                include_ignored: true,
            })
        })
        .map_err(|error| error.to_string())?;
    let stray = status.ignored.iter().any(|entry| {
        let path = entry.path.as_bytes();
        path != b"target" && !path.starts_with(b"target/")
    });
    // Git reports no change in a file that carries one of these flags.
    let unchecked = status
        .tracked
        .iter()
        .any(|entry| entry.flags != IndexFlags::default());
    if status.is_dirty() || stray || unchecked {
        return Err("its checkout holds files that are not in the tagged commit".to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        os::unix::fs::{PermissionsExt as _, symlink},
        process::Command,
        time::SystemTime,
    };

    struct Fixture {
        directory: tempfile::TempDir,
        runtime: LarchRuntime,
        cancellation: Cancellation,
        runner: TokioProcessRunner,
        /// The release branch commit.
        early: String,
        /// The squash-merged commit: the same files under another identity.
        merged: String,
        /// The tagged commit: `merged` plus a tracked `plugin/`, which the
        /// ignore file names.
        tagged: String,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().expect("directory");
            let repo = directory.path().join("repo");
            fs::create_dir(&repo).expect("repository directory");
            git(&repo, &["init", "--quiet", "--initial-branch=main"]);
            git(&repo, &["config", "user.email", "test@example.invalid"]);
            git(&repo, &["config", "user.name", "Larch Test"]);
            fs::write(repo.join(".gitignore"), "/target/\n/plugin/\n").expect("ignore file");
            fs::write(repo.join("same.rs"), "same\n").expect("source");
            git(&repo, &["add", "--all"]);
            git(&repo, &["commit", "--quiet", "-m", "release"]);
            let early = git(&repo, &["rev-parse", "HEAD"]);
            let empty = ["commit", "--quiet", "--allow-empty", "-m", "squash merge"];
            git(&repo, &empty);
            let merged = git(&repo, &["rev-parse", "HEAD"]);
            fs::create_dir(repo.join("plugin")).expect("plugin directory");
            fs::write(repo.join("plugin/plugin.json"), "{}\n").expect("projection");
            git(&repo, &["add", "--all", "--force"]);
            git(&repo, &["commit", "--quiet", "-m", "projection"]);
            let tagged = git(&repo, &["rev-parse", "HEAD"]);
            Self {
                directory,
                runtime: LarchRuntime::new().expect("runtime"),
                cancellation: Cancellation::new(),
                runner: TokioProcessRunner::default(),
                early,
                merged,
                tagged,
            }
        }

        fn repo(&self) -> PathBuf {
            self.directory.path().join("repo")
        }

        fn root(&self) -> PathBuf {
            self.directory.path().join("cache/release-build")
        }

        fn commits(&self) -> ReleaseCommits<'_> {
            ReleaseCommits {
                tagged: &self.tagged,
                merged: &self.merged,
            }
        }

        /// The worktree of the one early build that exists.
        fn worktree(&self) -> PathBuf {
            let found = builds(&self.root()).expect("early builds");
            assert_eq!(found.len(), 1);
            found[0].join(WORKTREE)
        }

        fn worktrees<'a>(&'a self, repo_root: &'a Path) -> Worktrees<'a> {
            Worktrees {
                repo_root,
                runtime: &self.runtime,
                cancellation: &self.cancellation,
                runner: &self.runner,
            }
        }

        /// Only the root's `lock` file and the main worktree are left.
        fn assert_nothing_left(&self) {
            let left: Vec<_> = fs::read_dir(self.root())
                .expect("early build root")
                .map(|entry| entry.expect("entry").file_name())
                .collect();
            assert_eq!(left, ["lock"]);
            let list = git(&self.repo(), &["worktree", "list", "--porcelain"]);
            assert_eq!(list.matches("worktree ").count(), 1, "{list}");
        }
    }

    fn git(directory: &Path, arguments: &[&str]) -> String {
        let output = Command::new("git") // lint-subprocess-via-runner: ok test-only Git fixture builds and inspects release worktrees
            .arg("-C")
            .arg(directory)
            .args(arguments)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn compile(worktree: &Path) -> Result<(), String> {
        fs::create_dir_all(worktree.join("target/release")).map_err(|error| error.to_string())?;
        fs::write(worktree.join("target/release/library"), "compiled")
            .map_err(|error| error.to_string())
    }

    fn no_wait(_: Duration) -> Result<(), String> {
        Err("nothing holds the early build".to_owned())
    }

    fn modified(path: &Path) -> SystemTime {
        fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .expect("modification time")
    }

    #[test]
    fn a_claimed_early_build_moves_to_the_tagged_commit_and_is_used_once() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let worktree = fixture.worktree();
        assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), fixture.early);
        let before = modified(&worktree.join("same.rs"));

        let claimed = EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("usable early build");
        claimed
            .finish(|used| {
                assert_eq!(used, worktree);
                assert_eq!(git(used, &["rev-parse", "HEAD"]), fixture.tagged);
                assert!(used.join("plugin/plugin.json").is_file());
                assert!(used.join("target/release/library").is_file());
                // Cargo compares modification times, so an unchanged source
                // must keep its own.
                assert_eq!(modified(&used.join("same.rs")), before);
                Ok(())
            })
            .expect("finish");
        fixture.assert_nothing_left();
        assert!(
            EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                .expect("claim")
                .is_none()
        );
    }

    #[test]
    fn an_early_build_is_removed_when_its_use_fails() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let claimed = EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("usable early build");
        assert_eq!(
            claimed.finish(|_| Err::<(), _>("cargo test failed".to_owned())),
            Err("cargo test failed".to_owned())
        );
        fixture.assert_nothing_left();
    }

    #[test]
    fn a_missing_failed_or_interrupted_early_build_is_not_used() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let claim = || {
            EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                .expect("claim")
                .is_some()
        };
        assert!(!claim());

        EarlyBuild::create(&root, &worktrees, &fixture.early, |_| {
            Err("compile failed".to_owned())
        })
        .expect_err("failed compile");
        fixture.assert_nothing_left();
        assert!(!claim());

        // A killed process leaves its worktree but never the `ready` file.
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let worktree = fixture.worktree();
        fs::remove_file(worktree.with_file_name(READY)).expect("unfinished");
        assert!(!claim());
        fixture.assert_nothing_left();

        // A compiler that outlived it never meets a later early build.
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        assert_ne!(fixture.worktree(), worktree);
    }

    #[test]
    fn an_early_build_of_other_sources_or_with_unusable_output_is_not_used() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        fs::write(repo.join("moved.rs"), "main moved\n").expect("source");
        git(&repo, &["add", "moved.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "main moved"]);
        let moved = ReleaseCommits {
            merged: &git(&repo, &["rev-parse", "HEAD"]),
            ..fixture.commits()
        };
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let unused = |_: &Path| panic!("the sources differ");
        let claimed = EarlyBuild::claim(&root, &worktrees, moved, unused, no_wait);
        assert!(claimed.expect("claim").is_none());
        fixture.assert_nothing_left();

        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        let damaged = |_: &Path| Err("damaged target".to_owned());
        let claimed = EarlyBuild::claim(&root, &worktrees, fixture.commits(), damaged, no_wait);
        assert!(claimed.expect("claim").is_none());
        fixture.assert_nothing_left();
    }

    #[test]
    fn an_early_build_with_foreign_files_is_not_used() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        for (path, kind) in [
            ("same.rs", "modified"),
            ("untracked.rs", "untracked"),
            ("plugin/ignored.json", "ignored"),
        ] {
            EarlyBuild::create(&root, &worktrees, &fixture.early, |worktree| {
                let file = worktree.join(path);
                fs::create_dir_all(file.parent().expect("parent"))
                    .and_then(|()| fs::write(file, "foreign\n"))
                    .map_err(|error| error.to_string())
            })
            .expect("early build");
            assert!(
                EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                    .expect("claim")
                    .is_none(),
                "{kind}"
            );
            fixture.assert_nothing_left();
        }
        for flag in ["--assume-unchanged", "--skip-worktree"] {
            EarlyBuild::create(&root, &worktrees, &fixture.early, |worktree| {
                git(worktree, &["update-index", flag, "same.rs"]);
                fs::write(worktree.join("same.rs"), "hidden\n").map_err(|error| error.to_string())
            })
            .expect("early build");
            assert!(
                EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                    .expect("claim")
                    .is_none(),
                "{flag}"
            );
            fixture.assert_nothing_left();
        }
    }

    #[test]
    fn a_running_early_build_is_waited_for_and_never_shared() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");

        let running = lock(&root).expect("lock");
        assert!(running.is_some());
        EarlyBuild::create(&root, &worktrees, &fixture.early, |_| {
            panic!("two builds share a directory")
        })
        .expect_err("held");
        assert_eq!(
            EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, |_| {
                Err("cancelled".to_owned())
            })
            .err(),
            Some("cancelled".to_owned())
        );

        let running = Cell::new(running);
        let waits = Cell::new(0);
        let claimed = EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, |_| {
            waits.set(waits.get() + 1);
            drop(running.take());
            Ok(())
        })
        .expect("claim");
        assert!(claimed.is_some());
        assert_ne!(waits.get(), 0);
    }

    #[test]
    fn a_new_early_build_replaces_one_that_was_left_behind() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("abandoned");
        // Someone deletes the directory, which leaves Git's own record of it.
        fs::remove_dir_all(fixture.worktree()).expect("delete");
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("replacement");

        // Another clone's early build is replaced too.
        let other = fixture.directory.path().join("other");
        git(
            fixture.directory.path(),
            &["clone", "--quiet", "repo", "other"],
        );
        let others = fixture.worktrees(&other);
        EarlyBuild::create(&root, &others, &fixture.early, compile).expect("other clone");
        let claimed = EarlyBuild::claim(&root, &others, fixture.commits(), compile, no_wait)
            .expect("claim")
            .expect("usable early build");
        claimed.finish(|_| Ok(())).expect("finish");
        assert_eq!(builds(&root).expect("early builds").len(), 0);
    }

    #[test]
    fn a_failed_checkout_leaves_no_worktree_behind() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        // Git has made and recorded the worktree when this hook fails.
        let hooks = repo.join(".git/hooks");
        git(
            &repo,
            &["config", "core.hooksPath", &hooks.to_string_lossy()],
        );
        let hook = hooks.join("post-checkout");
        fs::create_dir_all(&hooks).expect("hooks");
        fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("mode");
        let unused = |_: &Path| -> Result<(), String> { panic!("no checkout") };
        fixture
            .worktrees(&repo)
            .with_temporary(&fixture.tagged, "larch-test-", unused)
            .expect_err("failed hook");
        assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1);
    }

    #[test]
    fn a_shared_or_linked_cache_directory_is_not_used() {
        let fixture = Fixture::new();
        let repo = fixture.repo();
        let worktrees = fixture.worktrees(&repo);
        let shared = fixture.directory.path().join("shared");
        fs::create_dir(&shared).expect("shared directory");
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).expect("mode");
        let private = fixture.directory.path().join("private");
        require_private(&private).expect("private directory");
        let linked = fixture.directory.path().join("linked");
        symlink(&private, &linked).expect("link");
        for root in [shared, linked] {
            EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect_err("refused");
            assert!(
                EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                    .expect("claim")
                    .is_none()
            );
        }
    }

    #[test]
    fn links_below_the_cache_directory_are_not_followed() {
        let fixture = Fixture::new();
        let (repo, root) = (fixture.repo(), fixture.root());
        let worktrees = fixture.worktrees(&repo);
        let foreign = fixture.directory.path().join("foreign");
        fs::create_dir(&foreign).expect("foreign directory");
        fs::write(foreign.join(READY), &fixture.early).expect("foreign file");
        require_private(&root).expect("root");
        symlink(&foreign, root.join("build-linked")).expect("link");
        fs::create_dir(root.join("build-inner")).expect("directory");
        fs::write(root.join("build-inner").join(READY), &fixture.early).expect("ready");
        symlink(&foreign, root.join("build-inner").join(WORKTREE)).expect("link");
        assert!(
            EarlyBuild::claim(&root, &worktrees, fixture.commits(), compile, no_wait)
                .expect("claim")
                .is_none()
        );
        EarlyBuild::create(&root, &worktrees, &fixture.early, compile).expect("early build");
        assert!(foreign.join(READY).is_file());
        assert_eq!(fs::read_dir(&foreign).expect("foreign").count(), 1);
    }
}
