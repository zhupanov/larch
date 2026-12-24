//! Build, test, and package one tagged release on the operator's Mac.
//!
//! The release workflow signs this archive but does not compile it, so every
//! check that needs a Mac runs here. The build sees a fixed environment: no
//! ambient compiler flag, credential, or larch variable reaches it, and local
//! paths are remapped out of the executable.

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use larch_adapters::{
    runtime::{Cancellation, ChildProcess as _, LarchRuntime, shutdown_child},
    spawn_release_cargo,
};

use crate::{release_assets, release_worktree::require_private};

const TARGET: &str = "aarch64-apple-darwin";
const DEPLOYMENT_TARGET: &str = "11.0";
/// How long a `cargo` call may take to end after it is asked to stop. Then it is
/// killed. The background job runner kills this process 2 s after asking it to
/// stop.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// The only ambient variables the build may see.
const INHERITED: [&str; 8] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "TMPDIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
];

pub struct BuildIdentity<'a> {
    pub version: &'a str,
    pub tag: &'a str,
    /// The tagged projection commit, which is the commit that gets built.
    pub projection_commit: &'a str,
    /// The projection's first parent: the merged release commit on `main`.
    pub merged_commit: &'a str,
}

/// One packaged archive and the metadata fragment that names its digest.
pub struct BuiltArchive {
    pub name: String,
    pub archive: Vec<u8>,
    pub fragment: String,
}

/// Compile in `worktree` the tests and the release executable, and run nothing.
///
/// Cargo reuses this work when [`build`] runs in the same directory with the
/// same environment, so both take them from the same functions. The early build
/// has no `identity`, because the release commits do not exist yet. Only
/// `larch-cli` reads them, so only that crate has to be compiled again once they
/// do. With an `identity`, this compiles everything `build` will need, and so
/// proves that work from an early build is usable.
///
/// # Errors
/// Returns a message when the host is not an Apple Silicon Mac, a compile fails,
/// `cancellation` fires, or `worktree` is not a checkout of the identity's
/// tagged commit.
pub fn compile(
    worktree: &Path,
    identity: Option<&BuildIdentity<'_>>,
    cancellation: &Cancellation,
) -> Result<(), String> {
    require_apple_silicon()?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let mut environment = base_environment(ambient);
    let roots = local_roots(worktree, ambient)?;
    if let Some(identity) = identity {
        release_assets::verify_candidate_checkout(
            worktree,
            identity.tag,
            identity.projection_commit,
        )?;
    }
    let mut tests = test_arguments();
    tests.push("--no-run");
    cargo(
        "early build: test compile",
        worktree,
        &tests,
        &environment,
        cancellation,
    )?;
    environment.extend(remap_environment(&roots));
    if let Some(identity) = identity {
        environment.extend(commit_environment(identity));
    }
    cargo(
        "early build: release compile",
        worktree,
        &build_arguments(),
        &environment,
        cancellation,
    )
}

fn require_apple_silicon() -> Result<(), String> {
    if (env::consts::OS, env::consts::ARCH) == ("macos", "aarch64") {
        Ok(())
    } else {
        Err("release assets must be built on an Apple Silicon Mac".to_owned())
    }
}

/// Build the archive from `worktree`, a clean checkout of the tagged commit.
///
/// # Errors
/// Returns a message when the host is not an Apple Silicon Mac, the checkout is
/// not the tagged commit, `cancellation` fires, or any test, build, or executable
/// check fails.
pub fn build(
    worktree: &Path,
    identity: &BuildIdentity<'_>,
    cancellation: &Cancellation,
) -> Result<BuiltArchive, String> {
    require_apple_silicon()?;
    release_assets::verify_candidate_checkout(worktree, identity.tag, identity.projection_commit)?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let environment = base_environment(ambient);
    let roots = local_roots(worktree, ambient)?;

    cargo(
        "tests",
        worktree,
        &test_arguments(),
        &environment,
        cancellation,
    )?;
    let mut build_environment = environment.clone();
    build_environment.extend(remap_environment(&roots));
    build_environment.extend(commit_environment(identity));
    cargo(
        "release compile",
        worktree,
        &build_arguments(),
        &build_environment,
        cancellation,
    )?;

    timed("executable checks and packaging", || {
        check_and_package(worktree, identity, &environment, &roots)
    })
}

/// Check the compiled release executable, sign it for this Mac, and package it.
fn check_and_package(
    worktree: &Path,
    identity: &BuildIdentity<'_>,
    environment: &[(OsString, OsString)],
    roots: &[(String, &'static str)],
) -> Result<BuiltArchive, String> {
    let binary = worktree.join("target").join(TARGET).join("release/larch");
    let path = binary
        .to_str()
        .ok_or_else(|| "release worktree path is not UTF-8".to_owned())?;
    let architectures = capture(worktree, "lipo", &["-archs", path], environment)?;
    if architectures.trim() != "arm64" {
        return Err(format!(
            "release executable architecture is {}, not arm64",
            architectures.trim()
        ));
    }
    let load_commands = capture(worktree, "otool", &["-l", path], environment)?;
    if minimum_macos(&load_commands) != Some(DEPLOYMENT_TARGET) {
        return Err(format!(
            "release executable does not target macOS {DEPLOYMENT_TARGET}"
        ));
    }
    let bytes = fs::read(&binary).map_err(|error| error.to_string())?;
    if let Some(root) = embedded_root(&bytes, roots) {
        return Err(format!("release executable embeds the local path {root}"));
    }
    run(
        worktree,
        "codesign",
        &["--force", "--sign", "-", "--timestamp=none", path],
        environment,
    )?;
    run(
        worktree,
        "codesign",
        &["--verify", "--verbose=2", path],
        environment,
    )?;
    package(worktree, &binary, identity)
}

/// Return the archive kept below `root` for exactly this release, or `build` one
/// and keep it.
///
/// A kept archive must pass every check that needs no build: identity, target,
/// size, digest, archive layout, and license.
///
/// # Errors
/// Returns only an error from `build`. An archive that cannot be kept is a
/// warning.
pub fn kept_or_built(
    root: &Path,
    identity: &BuildIdentity<'_>,
    license: &[u8],
    build: impl FnOnce() -> Result<BuiltArchive, String>,
) -> Result<BuiltArchive, String> {
    let directory = kept_directory(root, identity);
    if directory.exists() {
        let kept = require_private(root).and_then(|()| {
            release_assets::read_packaged(
                &directory,
                identity.version,
                identity.tag,
                identity.projection_commit,
                TARGET,
                license,
            )
        });
        match kept {
            Ok((name, archive, fragment)) => {
                eprintln!("release build: using the archive finished earlier for this commit");
                return Ok(BuiltArchive {
                    name,
                    archive,
                    fragment,
                });
            }
            Err(error) => eprintln!("release build: cannot use the kept archive: {error}"),
        }
    }
    let finished = build()?;
    if let Err(error) = keep(root, &directory, &finished) {
        eprintln!("release build: the finished archive was not kept: {error}");
    }
    Ok(finished)
}

/// Each tagged commit has its own directory, so one release never replaces or
/// deletes the archive of another.
fn kept_directory(root: &Path, identity: &BuildIdentity<'_>) -> PathBuf {
    root.join(format!("archive-{}", identity.projection_commit))
}

/// Put a complete directory in place at once.
fn keep(root: &Path, directory: &Path, finished: &BuiltArchive) -> Result<(), String> {
    require_private(root)?;
    let new = tempfile::tempdir_in(root).map_err(|error| error.to_string())?;
    release_assets::write_packaged(
        new.path(),
        &finished.name,
        &finished.archive,
        &finished.fragment,
    )?;
    if directory.exists() {
        fs::remove_dir_all(directory).map_err(|error| error.to_string())?;
    }
    fs::rename(new.path(), directory).map_err(|error| error.to_string())
}

/// Delete the archive kept below `root` for this release, if any.
pub fn forget_kept(root: &Path, identity: &BuildIdentity<'_>) {
    let directory = kept_directory(root, identity);
    if directory.exists()
        && let Err(error) = require_private(root)
            .and_then(|()| fs::remove_dir_all(&directory).map_err(|error| error.to_string()))
    {
        eprintln!("release build: {}: {error}", directory.display());
    }
}

fn package(
    worktree: &Path,
    binary: &Path,
    identity: &BuildIdentity<'_>,
) -> Result<BuiltArchive, String> {
    let output_dir = worktree.join("target/release-assets");
    let (name, fragment) = release_assets::package(&release_assets::PackageArguments {
        version: identity.version.to_owned(),
        tag: identity.tag.to_owned(),
        source_commit: identity.projection_commit.to_owned(),
        target: TARGET.to_owned(),
        binary: binary.to_path_buf(),
        license: worktree.join("LICENSE"),
        output_dir: output_dir.clone(),
    })?;
    let archive = fs::read(output_dir.join(&name)).map_err(|error| error.to_string())?;
    Ok(BuiltArchive {
        name,
        archive,
        fragment,
    })
}

fn test_arguments() -> Vec<&'static str> {
    vec![
        "test",
        "--locked",
        "--package",
        "larch-test-support",
        "--package",
        "larch-adapters",
        "--package",
        "larch-cli",
        "--target",
        TARGET,
    ]
}

fn build_arguments() -> Vec<&'static str> {
    vec![
        "build",
        "--locked",
        "--release",
        "--package",
        "larch-cli",
        "--target",
        TARGET,
    ]
}

fn base_environment(ambient: impl Fn(&str) -> Option<OsString>) -> Vec<(OsString, OsString)> {
    let mut environment: Vec<(OsString, OsString)> = INHERITED
        .iter()
        .filter_map(|name| ambient(name).map(|value| (OsString::from(name), value)))
        .collect();
    for (name, value) in [
        ("SOURCE_DATE_EPOCH", "0"),
        ("MACOSX_DEPLOYMENT_TARGET", DEPLOYMENT_TARGET),
        ("CARGO_INCREMENTAL", "0"),
    ] {
        environment.push((name.into(), value.into()));
    }
    environment
}

/// Local directories that must not appear in the executable, each with its
/// neutral replacement. rustc and clang both apply the last match, so the more
/// specific directories follow the home directory.
fn local_roots(
    worktree: &Path,
    ambient: impl Fn(&str) -> Option<OsString>,
) -> Result<Vec<(String, &'static str)>, String> {
    let mut roots = Vec::new();
    for (name, replacement) in [
        ("HOME", "/build/home"),
        ("CARGO_HOME", "/build/cargo"),
        ("RUSTUP_HOME", "/build/rustup"),
    ] {
        if let Some(value) = ambient(name) {
            push_root(&mut roots, Path::new(&value), replacement)?;
        }
    }
    if roots.is_empty() {
        return Err("HOME is required to build release assets".to_owned());
    }
    push_root(&mut roots, worktree, "/build/larch")?;
    Ok(roots)
}

/// Record a directory under both its given and its resolved spelling.
fn push_root(
    roots: &mut Vec<(String, &'static str)>,
    directory: &Path,
    replacement: &'static str,
) -> Result<(), String> {
    let resolved = directory
        .canonicalize()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    for path in [directory, resolved.as_path()] {
        let text = path
            .to_str()
            .ok_or_else(|| "a local build path is not UTF-8".to_owned())?
            .trim_end_matches('/');
        if text.is_empty() || text.contains(char::is_whitespace) {
            return Err(format!("unsupported local build path: {text:?}"));
        }
        if !roots.iter().any(|(root, _)| root == text) {
            roots.push((text.to_owned(), replacement));
        }
    }
    Ok(())
}

fn commit_environment(identity: &BuildIdentity<'_>) -> [(OsString, OsString); 2] {
    [
        (
            "LARCH_RELEASE_PROJECTION_COMMIT".into(),
            identity.projection_commit.into(),
        ),
        (
            "LARCH_RELEASE_SOURCE_COMMIT".into(),
            identity.merged_commit.into(),
        ),
    ]
}

fn remap_environment(roots: &[(String, &'static str)]) -> [(OsString, OsString); 2] {
    let flags = |prefix: &str, separator: &str| {
        roots
            .iter()
            .map(|(root, replacement)| format!("{prefix}{root}={replacement}"))
            .collect::<Vec<_>>()
            .join(separator)
    };
    [
        (
            "CARGO_ENCODED_RUSTFLAGS".into(),
            flags("--remap-path-prefix=", "\u{1f}").into(),
        ),
        ("CFLAGS".into(), flags("-ffile-prefix-map=", " ").into()),
    ]
}

/// Read the minimum macOS version from `otool -l` output.
fn minimum_macos(load_commands: &str) -> Option<&str> {
    let mut found = false;
    for line in load_commands.lines() {
        let mut fields = line.split_ascii_whitespace();
        match (fields.next(), fields.next()) {
            (Some("cmd"), Some("LC_BUILD_VERSION" | "LC_VERSION_MIN_MACOSX")) => found = true,
            (Some("minos" | "version"), Some(version)) if found => return Some(version),
            _ => {}
        }
    }
    None
}

fn embedded_root<'a>(binary: &[u8], roots: &'a [(String, &'static str)]) -> Option<&'a str> {
    roots.iter().map(|(root, _)| root.as_str()).find(|root| {
        binary
            .windows(root.len())
            .any(|window| window == root.as_bytes())
    })
}

fn command(
    worktree: &Path,
    program: &str,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> Command {
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok cargo and the Apple toolchain are true external build products whose long uncapped output the bounded runner cannot carry
    command
        .args(arguments)
        .current_dir(worktree)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    command
}

/// Run `operate` and report how long it took.
pub fn timed<T>(label: &str, operate: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let start = Instant::now();
    let result = operate();
    let outcome = if result.is_ok() { "done" } else { "failed" };
    let seconds = start.elapsed().as_secs_f64();
    say(&format!("{label}: {outcome} after {seconds:.1} s"));
    result
}

/// Print one line. A closed stderr must not end a build that has a step running.
fn say(line: &str) {
    let _closed = writeln!(io::stderr(), "release build: {line}");
}

/// Run one `cargo` call with its output on stderr and report how long it took.
///
/// A failure or `cancellation` stops the call with every process below it. After
/// a cancellation, no call starts.
fn cargo(
    label: &str,
    worktree: &Path,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
    cancellation: &Cancellation,
) -> Result<(), String> {
    if cancellation.is_cancelled() {
        return Err("the build was cancelled".to_owned());
    }
    say(&format!("{label}: started"));
    let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
    timed(label, || {
        runtime.block_on(async {
            let mut child = spawn_release_cargo(worktree, arguments, environment)
                .map_err(|error| format!("{label} could not start: {error}"))?;
            let failure = tokio::select! {
                biased;
                status = child.wait() => match status {
                    Ok(status) if status.success() => return Ok(()),
                    Ok(status) => format!("{label} failed: {status}"),
                    Err(error) => format!("{label} failed: {error}"),
                },
                () = cancellation.cancelled() => "the build was cancelled".to_owned(),
            };
            Err(match shutdown_child(&mut child, STOP_GRACE).await {
                Ok(_) => failure,
                Err(error) => format!("{failure}; {label} may still be running: {error}"),
            })
        })
    })
}

/// Run one step with its output on stderr, which keeps stdout for result rows.
fn run(
    worktree: &Path,
    program: &str,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> Result<(), String> {
    let label = format!("{program} {}", arguments[0]);
    eprintln!("release build: {label}");
    let status = command(worktree, program, arguments, environment)
        .stdout(std::io::stderr())
        .status()
        .map_err(|error| format!("{label} could not start: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{label} failed: {status}"))
    }
}

fn capture(
    worktree: &Path,
    program: &str,
    arguments: &[&str],
    environment: &[(OsString, OsString)],
) -> Result<String, String> {
    let output = command(worktree, program, arguments, environment)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("{program} could not start: {error}"))?;
    if !output.status.success() {
        return Err(format!("{program} failed: {}", output.status));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("{program} output is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        os::unix::fs::{PermissionsExt as _, symlink},
    };

    const IDENTITY: BuildIdentity<'static> = BuildIdentity {
        version: "1.2.3",
        tag: "v1.2.3",
        projection_commit: "1111111111111111111111111111111111111111",
        merged_commit: "2222222222222222222222222222222222222222",
    };

    fn value<'a>(environment: &'a [(OsString, OsString)], name: &str) -> Option<&'a str> {
        environment
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.to_str())
    }

    /// Make a `cargo` of this script and return an environment that finds it.
    fn fake_cargo(directory: &Path, script: &str) -> Vec<(OsString, OsString)> {
        let cargo = directory.join("cargo");
        fs::write(&cargo, format!("#!/bin/bash\n{script}\n")).expect("cargo");
        fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).expect("mode");
        let mut path = directory.as_os_str().to_owned();
        path.push(":/usr/bin:/bin");
        vec![("PATH".into(), path)]
    }

    #[test]
    fn a_cargo_call_sees_only_its_own_environment_and_never_starts_after_a_cancellation() {
        let directory = tempfile::tempdir().expect("directory");
        let seen = directory.path().join("seen");
        let environment = fake_cargo(directory.path(), "/usr/bin/env > seen; exit $(cat code)");
        let cancellation = Cancellation::new();
        let call = || cargo("tests", directory.path(), &[], &environment, &cancellation);
        fs::write(directory.path().join("code"), "0").expect("code");
        assert_eq!(call(), Ok(()));
        let names = fs::read_to_string(&seen).expect("environment");
        assert!(names.contains("PATH=") && !names.contains("HOME="));

        fs::write(directory.path().join("code"), "3").expect("code");
        assert_eq!(call(), Err("tests failed: exit status: 3".to_owned()));

        fs::remove_file(&seen).expect("remove");
        cancellation.cancel();
        assert_eq!(call(), Err("the build was cancelled".to_owned()));
        assert!(!seen.exists());
    }

    #[test]
    fn a_cancelled_cargo_call_stops_with_every_process_below_it() {
        let directory = tempfile::tempdir().expect("directory");
        let children = directory.path().join("children");
        // One child in the call's process group and one in its own group. Both
        // end by themselves, so a failed test leaves nothing behind for long.
        let environment = fake_cargo(
            directory.path(),
            "sleep 120 & a=$!; set -m; sleep 120 & \
             ps -o pgid= -p $a > groups; ps -o pgid= -p $! >> groups; \
             echo \"$a $!\" > new; mv new children; wait",
        );
        let cancellation = Cancellation::new();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(60);
                while !children.exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                cancellation.cancel();
            });
            cargo("tests", directory.path(), &[], &environment, &cancellation)
        });
        assert_eq!(result, Err("the build was cancelled".to_owned()));
        let groups = fs::read_to_string(directory.path().join("groups")).expect("groups");
        let groups: Vec<_> = groups.split_whitespace().collect();
        assert!(groups.len() == 2 && groups[0] != groups[1], "{groups:?}");
        let children = fs::read_to_string(&children).expect("children");
        assert_eq!(children.split_whitespace().count(), 2);
        for child in children.split_whitespace() {
            let child = nix::unistd::Pid::from_raw(child.parse().expect("process id"));
            let deadline = Instant::now() + Duration::from_secs(20);
            while nix::sys::signal::kill(child, None).is_ok() {
                assert!(Instant::now() < deadline, "{child} outlived its call");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn the_build_environment_drops_ambient_flags_credentials_and_larch_state() {
        // Every variable is set, so only the allowlist can keep one out.
        let environment = base_environment(|name| Some(format!("ambient-{name}").into()));
        let names: Vec<&str> = environment
            .iter()
            .filter_map(|(name, _)| name.to_str())
            .collect();
        assert_eq!(
            names,
            [
                "PATH",
                "HOME",
                "USER",
                "LOGNAME",
                "LANG",
                "TMPDIR",
                "CARGO_HOME",
                "RUSTUP_HOME",
                "SOURCE_DATE_EPOCH",
                "MACOSX_DEPLOYMENT_TARGET",
                "CARGO_INCREMENTAL",
            ]
        );
        assert_eq!(
            value(&environment, "MACOSX_DEPLOYMENT_TARGET"),
            Some("11.0")
        );

        let command = command(Path::new("/"), "cargo", &["build"], &environment);
        assert_eq!(command.get_envs().count(), names.len());
    }

    #[test]
    fn the_release_build_stamps_both_commits_and_remaps_every_local_root() {
        let home = tempfile::tempdir().expect("home");
        let worktree = tempfile::tempdir().expect("worktree");
        let ambient = |name: &str| (name == "HOME").then(|| home.path().as_os_str().to_owned());
        let roots = local_roots(worktree.path(), ambient).expect("roots");
        let mut environment = Vec::from(remap_environment(&roots));
        environment.extend(commit_environment(&IDENTITY));
        assert_eq!(
            value(&environment, "LARCH_RELEASE_PROJECTION_COMMIT"),
            Some(IDENTITY.projection_commit)
        );
        assert_eq!(
            value(&environment, "LARCH_RELEASE_SOURCE_COMMIT"),
            Some(IDENTITY.merged_commit)
        );
        let rust = value(&environment, "CARGO_ENCODED_RUSTFLAGS").expect("rust flags");
        let c = value(&environment, "CFLAGS").expect("C flags");
        for (directory, replacement) in [
            (home.path(), "/build/home"),
            (worktree.path(), "/build/larch"),
        ] {
            for spelling in [
                directory.to_owned(),
                directory.canonicalize().expect("path"),
            ] {
                let mapping = format!("{}={replacement}", spelling.display());
                assert!(rust.contains(&format!("--remap-path-prefix={mapping}")));
                assert!(c.contains(&format!("-ffile-prefix-map={mapping}")));
            }
        }
        local_roots(worktree.path(), |_| None).expect_err("HOME is required");
    }

    #[test]
    fn a_finished_archive_is_reused_only_for_its_own_commit_and_unchanged() {
        let directory = tempfile::tempdir().expect("directory");
        let root = directory.path().join("cache");
        let binary = directory.path().join("larch");
        fs::write(&binary, "#!/bin/sh\nprintf 'larch 1.2.3\\n'\n").expect("binary");
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("mode");
        fs::write(directory.path().join("LICENSE"), "license\n").expect("license");
        let builds = Cell::new(0);
        let get = |identity: &BuildIdentity<'_>| {
            let built = kept_or_built(&root, identity, b"license\n", || {
                builds.set(builds.get() + 1);
                package(directory.path(), &binary, identity)
            })
            .expect("archive");
            (built.name, built.archive, built.fragment)
        };
        let first = get(&IDENTITY);
        assert_eq!(get(&IDENTITY), first);
        assert_eq!(builds.get(), 1);

        // The kept bytes no longer match their digest.
        let kept = kept_directory(&root, &IDENTITY).join(&first.0);
        fs::write(&kept, b"other").expect("damage");
        assert_eq!(get(&IDENTITY), first);
        assert_eq!(builds.get(), 2);

        // The tag moved to another commit.
        let retagged = BuildIdentity {
            projection_commit: IDENTITY.merged_commit,
            ..IDENTITY
        };
        assert_ne!(get(&retagged).2, first.2);
        assert_eq!(builds.get(), 3);
        assert_eq!(get(&IDENTITY), first);
        assert_eq!(builds.get(), 3);

        forget_kept(&root, &retagged);
        get(&retagged);
        assert_eq!(builds.get(), 4);

        // A failed build keeps nothing.
        forget_kept(&root, &IDENTITY);
        kept_or_built(&root, &IDENTITY, b"license\n", || {
            Err("cargo test failed".to_owned())
        })
        .err()
        .expect("failure");
        assert!(!kept_directory(&root, &IDENTITY).exists());
    }

    #[test]
    fn nothing_is_read_written_or_deleted_through_a_linked_cache_directory() {
        let directory = tempfile::tempdir().expect("directory");
        let elsewhere = directory.path().join("elsewhere");
        let foreign = kept_directory(&elsewhere, &IDENTITY).join("file");
        fs::create_dir_all(foreign.parent().expect("parent")).expect("foreign directory");
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).expect("mode");
        fs::write(&foreign, "foreign").expect("foreign file");
        let root = directory.path().join("cache");
        symlink(&elsewhere, &root).expect("link");
        let archive = kept_or_built(&root, &IDENTITY, b"license\n", || {
            Ok(BuiltArchive {
                name: "larch.tar.gz".to_owned(),
                archive: b"archive".to_vec(),
                fragment: "fragment".to_owned(),
            })
        });
        assert_eq!(archive.expect("archive").archive, b"archive");
        forget_kept(&root, &IDENTITY);
        assert_eq!(fs::read(&foreign).expect("foreign file"), b"foreign");
        assert_eq!(fs::read_dir(&elsewhere).expect("directory").count(), 1);
    }

    #[test]
    fn an_executable_that_embeds_a_local_root_is_found() {
        let roots = vec![("/Users/someone".to_owned(), "/build/home")];
        assert_eq!(
            embedded_root(b"\0panic at /Users/someone/src\0", &roots),
            Some("/Users/someone")
        );
        assert_eq!(embedded_root(b"\0/build/home/src\0", &roots), None);
    }

    #[test]
    fn minimum_macos_reads_only_the_version_load_command() {
        let output = "  cmd LC_SOURCE_VERSION\n version 9.9\n  cmd LC_BUILD_VERSION\n cmdsize 32\n platform 1\n minos 11.0\n sdk 26.0\n";
        assert_eq!(minimum_macos(output), Some("11.0"));
        assert_eq!(minimum_macos("  cmd LC_UUID\n version 9.9\n"), None);
    }
}
