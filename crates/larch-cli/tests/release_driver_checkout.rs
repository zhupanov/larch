//! Runs the `/release` fences that decide which source the driver is built from
//! (#9674).
//!
//! The fences come from the skill file, and the real bootstrap decides whether
//! it accepts the driver. Only the network commands and `cargo` are stubbed.

#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use tempfile::TempDir;

const OLD: &str = env!("CARGO_PKG_VERSION");
const NEW: &str = "999.0.0";
const RELEASE_FILES: [&str; 3] = [".claude-plugin/plugin.json", "Cargo.toml", "Cargo.lock"];

const DRIVER: &str = "DRIVER_READY=%s";
const CUT: &str = "release set-version";
const OPEN_PR: &str = "pr create --title";
const MERGE: &str = "merge pr \\";
const STAGE: &str = "release reconcile-notes";
const ASSETS: &str = "release build-assets \\";
const RESTART_STATE: &str = "cannot read release-step7";
const CLEAN_UP: &str = "session local-cleanup";

/// Records the commands that would reach GitHub or start a job. Everything else
/// goes through the real bootstrap, which refuses a driver of another version.
const LARCH_STUB: &str = r#"#!/usr/bin/env bash
if [ "$LARCH_BINARY" != "$CLAUDE_PLUGIN_ROOT/target/release/larch" ] || [ "$CLAUDE_PLUGIN_ROOT" != "$CHECKOUT_ROOT" ]; then
  printf 'larch with another driver: %s\n' "$LARCH_BINARY" >> "$CALLS"
  exit 1
fi
if [ "$1 $2" = "ci wait" ]; then printf 'ACTION=%s\n' "$CI_ACTION"; fi
case "$1 $2" in
  "$FAILING") exit 1 ;;
  "release stage") printf 'SOURCE_COMMIT=a\nRELEASE_COMMIT=b\n' ;;
  "release reconcile-notes")
    printf 'ADDED_PR_COUNT=%s\nADDED_PR_LIST_FILE=x\nPR_LIST_FILE=%s\n' "$ADDED" "$(dirname "$PR_LIST_FILE")/reconciled.tsv"
    ;;
  "release ensure-policy" | "release finish" | "pr create" | "ci wait" | "merge pr" | "bgjob start")
    printf 'larch %s in=%s\n' "$*" "$(pwd -P)" >> "$CALLS"
    ;;
  *) exec "$CLAUDE_PLUGIN_ROOT/scripts/real-larch.sh" "$@" ;;
esac
"#;
/// Puts the driver below `--target-dir`, as the real build does.
const CARGO_STUB: &str = r#"#!/usr/bin/env bash
printf 'cargo %s head=%s\n' "$*" "$(git rev-parse HEAD)" >> "$CALLS"
while [ "$#" -gt 1 ] && [ "$1" != --target-dir ]; do shift; done
cp "$BUILT_LARCH" "$2/release/larch"
"#;
/// An installed pre-commit hook, reduced to its one compiling check.
const COMMIT_HOOK: &str = r#"#!/usr/bin/env bash
[ "${SKIP:-}" = cargo-clippy ]
"#;

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

/// The one Bash fence of the release skill that contains `marker`.
fn fence(marker: &str) -> String {
    let skill = fs::read_to_string(workspace().join(".claude/skills/release/SKILL.md"))
        .expect("release skill");
    let found: Vec<&str> = skill
        .split("```bash\n")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .filter(|body| body.contains(marker))
        .collect();
    assert_eq!(found.len(), 1, "fences with {marker:?}");
    found[0].to_owned()
}

/// Every larch crate that the driver links, in order.
fn driver_crates() -> Vec<String> {
    let mut linked = vec!["larch-cli".to_owned()];
    let mut next = 0;
    while let Some(name) = linked.get(next) {
        let path = workspace().join("crates").join(name).join("Cargo.toml");
        let manifest = fs::read_to_string(path).expect("manifest");
        let manifest: toml::Value = toml::from_str(&manifest).expect("TOML");
        let found = manifest.get("dependencies").and_then(toml::Value::as_table);
        let names = found.into_iter().flat_map(toml::Table::keys);
        for dependency in names.filter(|name| name.starts_with("larch-")) {
            if !linked.contains(dependency) {
                linked.push(dependency.clone());
            }
        }
        next += 1;
    }
    linked.sort();
    linked
}

fn write(path: &Path, contents: &str, mode: u32) {
    fs::create_dir_all(path.parent().expect("parent")).expect("directories");
    fs::write(path, contents).expect("file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn version(directory: &Path) -> String {
    let plugin = fs::read(directory.join(RELEASE_FILES[0])).expect("plugin manifest");
    let plugin: serde_json::Value = serde_json::from_slice(&plugin).expect("plugin JSON");
    plugin["version"].as_str().expect("version").to_owned()
}

/// An operator's checkout whose local `main` is one commit behind the release.
struct Fixture {
    _root: TempDir,
    root: PathBuf,
    checkout: PathBuf,
    worktree: PathBuf,
    release_sha: String,
}

impl Fixture {
    fn new() -> Self {
        let temporary = TempDir::new().expect("temporary directory");
        let root = temporary.path().canonicalize().expect("canonical root");
        let checkout = root.join("checkout");
        let hooks = root.join("hooks");
        fs::create_dir(&hooks).expect("hooks");
        git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&root, &["init", "-q", "-b", "main", "checkout"]);
        for (key, value) in [
            ("user.email", "ci@example.test"),
            ("user.name", "Larch CI"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", hooks.to_str().expect("path")),
        ] {
            git(&checkout, &["config", key, value]);
        }
        let source = workspace();
        let copy = |path: &str| {
            let contents = fs::read_to_string(source.join(path)).expect("source file");
            write(&checkout.join(path), &contents, 0o644);
        };
        RELEASE_FILES.into_iter().for_each(copy);
        for member in fs::read_dir(source.join("crates")).expect("crates") {
            let name = member.expect("crate").file_name();
            let manifest = format!("crates/{}/Cargo.toml", name.to_string_lossy());
            if source.join(&manifest).is_file() {
                copy(&manifest);
            }
        }
        let bootstrap =
            fs::read_to_string(source.join("scripts/larch.sh")).expect("bootstrap script");
        write(&checkout.join("scripts/real-larch.sh"), &bootstrap, 0o755);
        write(&checkout.join("scripts/larch.sh"), LARCH_STUB, 0o755);
        write(
            &checkout.join(".gitignore"),
            "/target/\n*.local.rs\n",
            0o644,
        );
        copy("Makefile");
        git(&checkout, &["add", "."]);
        git(&checkout, &["commit", "-qm", "base"]);
        let lagging = git(&checkout, &["rev-parse", "HEAD"]);
        write(&checkout.join("merged.txt"), "merged elsewhere\n", 0o644);
        git(&checkout, &["add", "."]);
        git(&checkout, &["commit", "-qm", "merged elsewhere"]);
        let release_sha = git(&checkout, &["rev-parse", "HEAD"]);
        let origin = root.join("origin.git");
        git(
            &checkout,
            &["remote", "add", "origin", origin.to_str().expect("path")],
        );
        git(&checkout, &["push", "-q", "-u", "origin", "main"]);
        git(&checkout, &["reset", "-q", "--hard", &lagging]);

        write(&hooks.join("pre-commit"), COMMIT_HOOK, 0o755);
        let stale = "#!/bin/sh\necho stale\n";
        write(&checkout.join("target/release/larch"), stale, 0o755);
        write(&root.join("bin/cargo"), CARGO_STUB, 0o755);
        write(&root.join("notes/notes.redacted.md"), "notes\n", 0o644);
        write(&root.join("notes/prs.tsv"), "1\tone\n", 0o644);
        Self {
            worktree: root.join(format!("cache/larch/release-worktree/v{NEW}")),
            _root: temporary,
            root,
            checkout,
            release_sha,
        }
    }

    fn run(&self, script: &str, driver_source: &str) -> Output {
        self.run_with(script, driver_source, &[])
    }

    fn run_with(&self, script: &str, driver_source: &str, extra: &[(&str, &str)]) -> Output {
        let path = env::join_paths(
            std::iter::once(self.root.join("bin"))
                .chain(env::split_paths(&env::var_os("PATH").expect("PATH"))),
        )
        .expect("PATH");
        Command::new("bash")
            .args(["-c", script])
            .current_dir(&self.checkout)
            .env("PATH", path)
            .env("CALLS", self.root.join("calls"))
            .env("NEW_VERSION", NEW)
            .env("REPO", "zhupanov/larch")
            .env("PR_NUMBER", "7")
            .env("RELEASE_SHA", &self.release_sha)
            .env("DRIVER_SOURCE", driver_source)
            .env("CHECKOUT_ROOT", &self.checkout)
            .env("BUILT_LARCH", env!("CARGO_BIN_EXE_larch"))
            .env("CARGO_TARGET_DIR", self.root.join("elsewhere"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("REAL_PATH", env::var_os("PATH").expect("PATH"))
            .env("BASELINE_TAG", "v1.0.0")
            .env("CI_ACTION", "merge")
            .env("ADDED", "0")
            .env("FAILING", "none")
            .envs(extra.iter().copied())
            .env("PR_LIST_FILE", self.root.join("notes/prs.tsv"))
            .output()
            .expect("bash runs")
    }

    /// Run one fence in its own shell, as the skill does.
    fn succeed(&self, marker: &str) -> String {
        let output = self.run(&fence(marker), &self.release_sha);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn driver(&self) -> PathBuf {
        self.checkout.join("target/release/larch")
    }

    /// The recorded commands since the last call.
    fn calls(&self) -> Vec<String> {
        let path = self.root.join("calls");
        let calls = fs::read_to_string(&path).unwrap_or_default();
        let _absent = fs::remove_file(path);
        calls.lines().map(str::to_owned).collect()
    }

    fn head(&self) -> String {
        git(&self.checkout, &["rev-parse", "HEAD"])
    }

    /// The one build command, which leaves only larch's crates unoptimized.
    fn assert_built_at(&self, call: &str, commit: &str) {
        let unoptimized: Vec<String> = driver_crates()
            .iter()
            .map(|name| format!("--config profile.release.package.{name}.opt-level=0"))
            .collect();
        let unoptimized = unoptimized.join(" ");
        let expected = format!(
            "cargo build --quiet --locked --release --package larch-cli --target-dir {}/target {unoptimized} head={commit}",
            self.checkout.display()
        );
        assert_eq!(call, expected);
    }

    /// The recovery record of the candidate, by file suffix.
    fn record(&self, suffix: &str) -> PathBuf {
        self.root
            .join(format!("cache/larch/release-notes/v{NEW}{suffix}"))
    }

    /// Build the driver and commit the candidate. Returns that commit.
    fn cut(&self) -> String {
        self.succeed(DRIVER);
        self.succeed(CUT);
        git(&self.worktree, &["rev-parse", "HEAD"])
    }

    /// Put the release commit on `origin/main`, as the merged PR does.
    fn merge(&self, commit: &str) {
        let target = format!("{commit}:refs/heads/main");
        git(&self.checkout, &["push", "-q", "origin", &target]);
    }
}

#[test]
fn the_release_branch_is_cut_beside_a_checkout_that_keeps_its_driver() {
    let release = Fixture::new();
    let commit = release.cut();

    assert_eq!(release.head(), release.release_sha);
    assert_eq!(version(&release.checkout), OLD);
    assert_eq!(version(&release.worktree), NEW);
    assert_eq!(
        git(&release.worktree, &["rev-parse", "HEAD^"]),
        release.release_sha
    );
    assert_eq!(git(&release.worktree, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&release.worktree, &["diff", "--name-only", "HEAD^"]),
        ".claude-plugin/plugin.json\nCargo.lock\nCargo.toml"
    );
    // The one build is at the release's source, before the driver runs.
    let calls = release.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    release.assert_built_at(&calls[0], &release.release_sha);
    assert!(calls[1].starts_with("larch release ensure-policy "));
    assert!(calls[2].contains(&format!("release prebuild --commit {commit} ")));

    // Opening the PR can be repeated without another early build.
    let worktree = format!("in={}", release.worktree.display());
    release.succeed(OPEN_PR);
    let calls = release.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("larch pr create ") && calls[0].ends_with(&worktree));

    release.succeed(MERGE);
    let calls = release.calls();
    assert!(calls[0].starts_with("larch ci wait "), "{calls:?}");
    assert!(calls[1].starts_with("larch merge pr ") && calls[1].ends_with(&worktree));
}

#[test]
fn an_earlier_candidate_and_its_record_are_left_alone() {
    let release = Fixture::new();
    let candidate = release.cut();
    let record = format!("BASELINE_TAG=v1.0.0\nRELEASE_SHA={}\n", release.release_sha);
    let read = |suffix| fs::read_to_string(release.record(suffix)).expect("record");
    assert_eq!(read(".env"), record);
    assert_eq!(read("-prs.tsv"), "1\tone\n");
    assert_eq!(read("-notes.redacted.md"), "notes\n");

    // A second attempt at the same version, after `main` moved.
    write(&release.root.join("notes/prs.tsv"), "2\ttwo\n", 0o644);
    let output = release.run_with(&fence(CUT), "", &[("RELEASE_SHA", &candidate)]);

    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("CANDIDATE_"), "{stdout}");
    assert_eq!(read(".env"), record);
    assert_eq!(read("-prs.tsv"), "1\tone\n");
    let branch = format!("release/v{NEW}");
    assert_eq!(git(&release.checkout, &["rev-parse", &branch]), candidate);
}

/// A record without its `.env` file is incomplete, so an abandoned candidate's
/// record cannot pass for that of the next one.
#[test]
fn a_failed_copy_leaves_no_complete_record_of_an_abandoned_candidate() {
    let release = Fixture::new();
    release.cut();
    let worktree = release.worktree.to_str().expect("path");
    let remove = ["worktree", "remove", "--force", worktree];
    git(&release.checkout, &remove);
    let branch = format!("release/v{NEW}");
    git(&release.checkout, &["branch", "-q", "-D", &branch]);
    write(&release.root.join("bin/cp"), "#!/bin/sh\nexit 1\n", 0o755);

    let output = release.run(&fence(CUT), "");

    assert!(!output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.ends_with("CANDIDATE_BRANCH_CREATED=true\n"),
        "{stdout}"
    );
    assert!(!release.record(".env").exists());
}

#[test]
fn a_failed_ci_wait_does_not_reach_the_merge() {
    let release = Fixture::new();
    release.cut();
    for extra in [("FAILING", "ci wait"), ("CI_ACTION", "bail")] {
        let _earlier = release.calls();
        let output = release.run_with(&fence(MERGE), "", &[extra]);
        assert!(!output.status.success());
        let calls = release.calls();
        assert!(
            !calls.iter().any(|call| call.contains("merge pr")),
            "{calls:?}"
        );
    }
}

#[test]
fn a_failed_stage_does_not_reach_the_asset_job() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    let _build = release.calls();
    for failing in ["release stage", "release reconcile-notes"] {
        let output = release.run_with(&fence(STAGE), "", &[("FAILING", failing)]);
        assert!(!output.status.success(), "{failing}: {output:?}");
        let output = release.run(&fence(ASSETS), "");
        assert!(!output.status.success(), "{failing}: {output:?}");
        assert_eq!(release.calls(), Vec::<String>::new());
    }

    release.succeed(STAGE);
    release.succeed(ASSETS);
    let calls = release.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("release build-assets ") && calls[0].contains("--source-commit b "));
}

/// The recorded notes and PR list always cover the same PRs. Otherwise a resumed
/// release would drop the ones that merged during the run.
#[test]
fn recorded_notes_and_pr_list_change_together() {
    let release = Fixture::new();
    release.cut();
    let read = |suffix| fs::read_to_string(release.record(suffix)).expect("record");
    let added = [("ADDED", "1")];
    let reconciled = "1\tone\n2\ttwo\n";
    write(
        &release.root.join("notes/reconciled.tsv"),
        reconciled,
        0o644,
    );

    let output = release.run_with(&fence(STAGE), "", &added);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(read("-notes.redacted.md"), "notes\n");
    assert_eq!(read("-prs.tsv"), "1\tone\n");

    write(&release.root.join("notes/notes.md"), "notes\ntwo\n", 0o644);
    // A copy that fails halfway, as on a full disk.
    let copy = release.root.join("bin/cp");
    let partial = "#!/bin/sh\nhead -c 2 \"$1\" > \"$2\"\nexit 1\n";
    write(&copy, partial, 0o755);
    let _earlier = release.calls();
    let output = release.run(&fence(ASSETS), "");
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(release.calls(), Vec::<String>::new());
    assert_eq!(read("-notes.redacted.md"), "notes\n");
    assert_eq!(read("-prs.tsv"), "1\tone\n");
    fs::remove_file(copy).expect("remove");

    release.succeed(ASSETS);
    assert_eq!(read("-notes.redacted.md"), "notes\ntwo\n");
    assert_eq!(read("-prs.tsv"), reconciled);
}

#[test]
fn the_driver_is_never_built_from_uncommitted_or_unmerged_source() {
    let release = Fixture::new();
    let head = release.head();
    let refuse = |source: &str, reason: &str| {
        let output = release.run(&fence(DRIVER), source);
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        assert_eq!(release.calls(), Vec::<String>::new());
    };

    write(&release.checkout.join("stray.rs"), "\n", 0o644);
    refuse(&release.release_sha, "uncommitted changes");
    fs::remove_file(release.checkout.join("stray.rs")).expect("remove");

    git(
        &release.checkout,
        &[
            "commit",
            "-q",
            "--no-verify",
            "--allow-empty",
            "-m",
            "local",
        ],
    );
    refuse(&release.head(), "not a commit of origin/main");
    git(&release.checkout, &["reset", "-q", "--hard", &head]);

    // `git status` shows neither an ignored source file nor a hidden change.
    let ignored = release.checkout.join("crates/rule.local.rs");
    write(&ignored, "\n", 0o644);
    refuse(&release.release_sha, "uncommitted changes");
    fs::remove_file(ignored).expect("remove");
    for (hide, show) in [
        ("--assume-unchanged", "--no-assume-unchanged"),
        ("--skip-worktree", "--no-skip-worktree"),
    ] {
        git(&release.checkout, &["update-index", hide, "Makefile"]);
        refuse(&release.release_sha, "Git does not check the files above");
        git(&release.checkout, &["update-index", show, "Makefile"]);
    }

    // A hook of the checkout can add source too.
    let hook = release.root.join("hooks/post-checkout");
    write(&hook, "#!/bin/sh\ntouch generated.rs\n", 0o755);
    refuse(&release.release_sha, "uncommitted changes");
    fs::remove_file(hook).expect("remove");
    fs::remove_file(release.checkout.join("generated.rs")).expect("remove");

    // A search that fails is not one without a match.
    let grep = release.root.join("bin/grep");
    write(&grep, "#!/bin/sh\nexit 2\n", 0o755);
    refuse(&release.release_sha, "Git does not check the files above");
    fs::remove_file(grep).expect("remove");

    // A status that cannot be read is not a clean one.
    write(
        &release.root.join("bin/git"),
        "#!/usr/bin/env bash\n[ \"$1\" != status ] || exit 1\nPATH=\"$REAL_PATH\" exec git \"$@\"\n",
        0o755,
    );
    refuse(&release.release_sha, "");
}

#[test]
fn a_failed_build_leaves_no_driver_to_run() {
    let release = Fixture::new();
    write(
        &release.root.join("bin/cargo"),
        "#!/usr/bin/env bash\nexit 1\n",
        0o755,
    );

    let output = release.run(&fence(DRIVER), &release.release_sha);

    assert!(!output.status.success());
    assert!(!release.driver().exists());
}

#[test]
fn a_resumed_release_rebuilds_the_driver_at_the_chosen_source() {
    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    git(&release.checkout, &["checkout", "-q", "main"]);
    let _cut = release.calls();

    for (source, expected) in [(&release.release_sha, OLD), (&merged, NEW)] {
        write(&release.driver(), "replaced\n", 0o755);
        let output = release.run(&fence(DRIVER), source);
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("DRIVER_READY={source}"))
        );
        let calls = release.calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        release.assert_built_at(&calls[0], source);
        assert_eq!(release.head(), *source);
        assert_eq!(version(&release.checkout), expected);
        assert_ne!(fs::read(release.driver()).expect("driver"), b"replaced\n");
    }
}

#[test]
fn the_restart_state_is_printed_for_a_later_shell() {
    let release = Fixture::new();
    release.succeed(DRIVER);
    let state = "MARKETPLACE_RECONCILED=false\nNEW_VERSION_INSTALLED=true\nRESTART_REQUIRED=true\n";
    write(&release.root.join("notes/release-step7.env"), state, 0o644);

    assert_eq!(release.succeed(RESTART_STATE), state);
}

#[test]
fn cleanup_removes_the_worktree_and_branch_and_then_needs_no_driver() {
    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    write(&release.worktree.join("target/left"), "ignored\n", 0o644);

    let stdout = release.succeed(CLEAN_UP);

    assert!(
        stdout.ends_with(
            "CLEANUP_SUCCESS=true\nCURRENT_BRANCH=main\nBRANCH_DELETED=true\nCLEANUP_RC=0\n"
        ),
        "{stdout}"
    );
    assert!(!release.worktree.exists());
    assert_eq!(
        git(&release.checkout, &["branch", "--list", "release/*"]),
        ""
    );
    assert_eq!(release.head(), merged);
    // This is why the skill finishes its driver commands before the cleanup.
    assert_eq!(version(&release.checkout), NEW);
    let refused = release.run(
        "CLAUDE_PLUGIN_ROOT=\"$PWD\" LARCH_BINARY=\"$PWD/target/release/larch\" scripts/larch.sh kv get --key A",
        "",
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("not an executable for plugin version")
    );
}

#[test]
fn cleanup_handles_a_vanished_worktree_and_keeps_uncommitted_work() {
    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    fs::remove_dir_all(&release.worktree).expect("purged temporary directory");
    assert!(release.succeed(CLEAN_UP).contains("BRANCH_DELETED=true"));

    let release = Fixture::new();
    let merged = release.cut();
    release.merge(&merged);
    write(&release.worktree.join("repair.rs"), "work\n", 0o644);
    let output = release.run(&fence(CLEAN_UP), "");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("was not removed"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("BRANCH_DELETED=false"));
    assert!(release.worktree.join("repair.rs").exists());
}

/// Cargo cannot see a file added to a directory that `automod::dir!` lists. An
/// executable without the new module would then count as fresh.
#[test]
fn cargo_watches_every_module_directory_of_the_driver() {
    let mut watched = 0;
    for member in fs::read_dir(workspace().join("crates")).expect("crates") {
        let member = member.expect("crate").path();
        let Ok(library) = fs::read_to_string(member.join("src/lib.rs")) else {
            continue;
        };
        for rest in library.split("automod::dir!(\"").skip(1) {
            let directory = rest.split('"').next().expect("directory");
            let script = fs::read_to_string(member.join("build.rs")).expect("build script");
            assert!(script.contains(&format!("cargo:rerun-if-changed={directory}\"")));
            watched += 1;
        }
    }
    assert!(watched > 0);
}
