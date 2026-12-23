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
    path::Path,
    process::{Command, Stdio},
};

use crate::release_assets;

const TARGET: &str = "aarch64-apple-darwin";
const DEPLOYMENT_TARGET: &str = "11.0";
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

/// Build the archive from `worktree`, a clean checkout of the tagged commit.
///
/// # Errors
/// Returns a message when the host is not an Apple Silicon Mac, the checkout is
/// not the tagged commit, or any test, build, or executable check fails.
pub fn build(worktree: &Path, identity: &BuildIdentity<'_>) -> Result<BuiltArchive, String> {
    if (env::consts::OS, env::consts::ARCH) != ("macos", "aarch64") {
        return Err("release assets must be built on an Apple Silicon Mac".to_owned());
    }
    release_assets::verify_candidate_checkout(worktree, identity.tag, identity.projection_commit)?;
    let ambient = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let environment = base_environment(ambient);
    let roots = local_roots(worktree, ambient)?;

    run(worktree, "cargo", &test_arguments(), &environment)?;
    let mut build_environment = environment.clone();
    build_environment.extend(release_environment(identity, &roots));
    run(worktree, "cargo", &build_arguments(), &build_environment)?;

    let binary = worktree.join("target").join(TARGET).join("release/larch");
    let path = binary
        .to_str()
        .ok_or_else(|| "release worktree path is not UTF-8".to_owned())?;
    let architectures = capture(worktree, "lipo", &["-archs", path], &environment)?;
    if architectures.trim() != "arm64" {
        return Err(format!(
            "release executable architecture is {}, not arm64",
            architectures.trim()
        ));
    }
    let load_commands = capture(worktree, "otool", &["-l", path], &environment)?;
    if minimum_macos(&load_commands) != Some(DEPLOYMENT_TARGET) {
        return Err(format!(
            "release executable does not target macOS {DEPLOYMENT_TARGET}"
        ));
    }
    let bytes = fs::read(&binary).map_err(|error| error.to_string())?;
    if let Some(root) = embedded_root(&bytes, &roots) {
        return Err(format!("release executable embeds the local path {root}"));
    }
    run(
        worktree,
        "codesign",
        &["--force", "--sign", "-", "--timestamp=none", path],
        &environment,
    )?;
    run(
        worktree,
        "codesign",
        &["--verify", "--verbose=2", path],
        &environment,
    )?;
    package(worktree, &binary, identity)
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

fn release_environment(
    identity: &BuildIdentity<'_>,
    roots: &[(String, &'static str)],
) -> Vec<(OsString, OsString)> {
    let flags = |prefix: &str, separator: &str| {
        roots
            .iter()
            .map(|(root, replacement)| format!("{prefix}{root}={replacement}"))
            .collect::<Vec<_>>()
            .join(separator)
    };
    vec![
        (
            "LARCH_RELEASE_PROJECTION_COMMIT".into(),
            identity.projection_commit.into(),
        ),
        (
            "LARCH_RELEASE_SOURCE_COMMIT".into(),
            identity.merged_commit.into(),
        ),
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
        let environment = release_environment(&IDENTITY, &roots);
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
