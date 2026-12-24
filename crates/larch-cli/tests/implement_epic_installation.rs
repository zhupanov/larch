//! The installation a run keeps (#9735), by the built executable: a verb the
//! run's owner calls after an upgrade is run by the original installation
//! beside it, and refused once that one has changed. `scripts/larch.sh`
//! compares an executable with the run's pin before it runs or installs it.

use assert_cmd::{Command, cargo::cargo_bin};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use tempfile::TempDir;

const BRIEF: &str = "skills/implement-epic/references/v2/own.md";

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    fs::write(path, bytes).expect("file");
}

fn sha(path: &Path) -> String {
    larch_core::hex_lower(&Sha256::digest(fs::read(path).expect("file")))
}

/// Log `text` for step `s1` of the run with the executable at `binary` of
/// the plugin at `root`; whether it did, and its stderr.
fn log(sandbox: &Path, binary: &Path, root: &Path, text: &str) -> (bool, String) {
    run(sandbox, binary, root, &["log", "--step", "s1", "--phase", "note", "--text", text])
}

/// Run a verb of the run with `binary`, larch's executable or its script.
fn run(sandbox: &Path, binary: &Path, root: &Path, verb: &[&str]) -> (bool, String) {
    let run = sandbox.join("run").display().to_string();
    run_alone(sandbox, binary, root, &[verb, &["--run", &run]].concat())
}

/// [`run`] for a verb that names no `--run`.
fn run_alone(sandbox: &Path, binary: &Path, root: &Path, verb: &[&str]) -> (bool, String) {
    let output = Command::new(binary)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", sandbox)
        .env("TMPDIR", sandbox)
        .env("CLAUDE_PLUGIN_ROOT", root)
        .current_dir(sandbox)
        .arg("implement-epic")
        .args(verb)
        .output()
        .expect("run larch");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn executable(path: &Path, script: &str) {
    put(path, script.as_bytes());
    let mut mode = fs::metadata(path).expect("mode").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
    fs::set_permissions(path, mode).expect("executable");
}

/// A protocol-2 run with step `s1`, and the loop its `run.tsv` names.
fn make_run(sandbox: &Path) {
    let state = "step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\n";
    let looped = format!("epic\ta/app#1\nloop\t{}\n", sandbox.join("loop").display());
    for (name, text) in [
        ("run/epic", "a/app#1\n"),
        ("run/session", "1 20260101T000000Z\n"),
        ("run/protocol", "2\n"),
        ("run/state.tsv", state),
        ("run/run.tsv", &looped),
        ("loop/epic", "a/app#1\n"),
        ("loop/protocol", "2\n"),
    ] {
        put(&sandbox.join(name), text.as_bytes());
    }
    fs::create_dir_all(sandbox.join("run/steps/s1")).expect("step");
}

/// The pin of the installation of `version` at `root`, holding `files`.
fn pin(root: &Path, version: &str, executable: &str, files: &[&str]) -> String {
    let files = files.iter().fold(String::new(), |all, path| {
        all + &format!("file\t{}\t{path}\n", sha(&root.join(path)))
    });
    format!(
        "installation\t1\nroot\t{}\nversion\t{version}\nprojection\t-\nsource\t-\nexecutable\t{executable}\n{files}",
        root.display()
    )
}

/// Hold the run of `epic` in `<sandbox>/run` to the installation this build's
/// larch runs at `<sandbox>/plugin`, for `CLAUDE_PLUGIN_ROOT`.
pub fn hold_run(sandbox: &Path, epic: &str) {
    let sandbox = fs::canonicalize(sandbox).expect("sandbox");
    let root = sandbox.join("plugin");
    put(&root.join(BRIEF), b"x\n");
    keep(
        &sandbox,
        &pin(&root, "-", &sha(&cargo_bin("larch")), &[BRIEF]),
    );
    put(&sandbox.join("loop/epic"), format!("{epic}\n").as_bytes());
    let looped = format!("loop\t{}\n", sandbox.join("loop").display());
    put(&sandbox.join("run/run.tsv"), looped.as_bytes());
}

/// Keep `text` as the loop's pin and the run's copy of it.
fn keep(sandbox: &Path, text: &str) {
    for dir in ["loop", "run"] {
        put(&sandbox.join(dir).join("installation.tsv"), text.as_bytes());
    }
}

/// The record `loop-start` leaves of the pin `text` on this machine.
fn record(sandbox: &Path, text: &str) {
    let name = larch_core::hex_lower(&Sha256::digest(text));
    let dir = sandbox.join(".local/state/larch/implement-epic/installations");
    put(&dir.join(name), b"");
}

#[test]
fn an_upgrade_runs_the_original_and_a_changed_one_stops() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let larch = cargo_bin("larch");
    let [old, new] = ["60.0.0", "61.0.0"].map(|version| {
        let root = sandbox.join("cache").join(version);
        let plugin = format!("{{\"name\": \"larch\", \"version\": \"{version}\"}}\n");
        put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
        put(&root.join(BRIEF), version.as_bytes());
        root
    });
    // The original's executable says that it ran before it goes on.
    let original = old.join("bin/larch");
    let mark = sandbox.join("ran");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$CLAUDE_PLUGIN_ROOT $*\" >> \"{}\"\n",
        mark.display()
    );
    executable(&original, &script);
    make_run(&sandbox);

    // No pin anywhere: refused, whatever runs.
    let (done, why) = log(&sandbox, &larch, &new, "unpinned");
    assert!(!done && why.contains("no installation record"), "{why}");

    let files = [".claude-plugin/plugin.json", BRIEF];
    let pinned = pin(&old, "60.0.0", &sha(&original), &files);
    // A run's copy, or a loop's pin `loop-start` never wrote, runs nothing.
    put(&sandbox.join("run/installation.tsv"), pinned.as_bytes());
    let (done, why) = log(&sandbox, &larch, &new, "forged copy");
    assert!(!done && why.contains("the loop's own installation record is missing"), "{why}");
    keep(&sandbox, &pinned);
    let (done, why) = log(&sandbox, &larch, &new, "forged pin");
    assert!(!done && why.contains("no record that `loop-start` wrote"), "{why}");
    assert!(!mark.exists(), "nothing ran");
    record(&sandbox, &pinned);
    let (done, why) = log(&sandbox, &larch, &new, "after the upgrade");
    assert!(done, "{why}");
    let ran = fs::read_to_string(&mark).expect("the original ran");
    assert!(ran.starts_with(&format!("{} implement-epic log", old.display())), "{ran}");
    assert!(ran.contains("after the upgrade"), "{ran}");

    put(&old.join(BRIEF), b"changed");
    let (done, why) = log(&sandbox, &larch, &new, "changed");
    assert!(!done && why.contains(&format!("has changed: {BRIEF}")), "{why}");
    assert_eq!(fs::read_to_string(&mark).expect("mark"), ran, "nothing ran");
    put(&old.join(BRIEF), b"60.0.0");

    // The pinned one itself does the work, until its own files change.
    keep(&sandbox, &pin(&old, "60.0.0", &sha(&larch), &files));
    let (done, why) = log(&sandbox, &larch, &old, "by itself");
    assert!(done, "{why}");
    let logged = fs::read_to_string(sandbox.join("run/steps/s1/log.md")).expect("log");
    assert!(logged.contains("by itself"), "{logged}");
    put(&old.join(BRIEF), b"changed");
    let (done, why) = log(&sandbox, &larch, &old, "changed");
    assert!(!done && why.contains(&format!("(changed: {BRIEF})")), "{why}");
}

/// The version this build's executable reports.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `scripts/larch.sh` never runs, asks the version of, or installs an
/// executable in the place of the one a run is held to.
#[test]
fn the_script_compares_the_executable_before_it_runs_or_installs_one() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let root = sandbox.join("cache").join(VERSION);
    let script = root.join("scripts/larch.sh");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh");
    executable(&script, &fs::read_to_string(source).expect("script"));
    let plugin = format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{VERSION}\"\n}}\n");
    put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
    let binary = root.join("bin/larch");
    fs::create_dir_all(root.join("bin")).expect("bin");
    let install = || {
        let _ = fs::remove_file(&binary);
        fs::copy(cargo_bin("larch"), &binary).expect("larch");
    };
    install();
    make_run(&sandbox);
    let files = [".claude-plugin/plugin.json", "scripts/larch.sh"];
    keep(&sandbox, &pin(&root, VERSION, &sha(&binary), &files));
    let (done, why) = log(&sandbox, &script, &root, "the original");
    assert!(done, "{why}");

    let mark = sandbox.join("ran");
    let replacement = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\necho \"larch {VERSION}\"\n",
        mark.display()
    );
    let run_dir = sandbox.join("run");
    let step = format!("{}/steps/s1", run_dir.display());
    let looped = format!("--loop={}", sandbox.join("loop").display());
    let start = |epic: &str, extra: &[&str]| {
        let scratch = sandbox.join("scratch").display().to_string();
        let mut verb = vec!["loop-start", "--scratch", &scratch, "--epic", epic];
        verb.extend(extra);
        run_alone(&sandbox, &script, &root, &verb)
    };
    // The loop of `loop-start`, its session under way, and an earlier run.
    let own = sandbox.join("scratch/implement-epic/loop-x");
    let earlier = sandbox.join("scratch/implement-epic/earlier");
    let row = |verdict: &str| format!("session\n1\ti\tl\tt\tepic\t{verdict}\t-\n");
    for dir in [&own, &earlier] {
        put(&dir.join("epic"), b"a/app#1\n");
        fs::copy(run_dir.join("installation.tsv"), dir.join("installation.tsv")).expect("pin");
    }
    put(&earlier.join("deep/continue.md"), b"x\n");
    let continuation = earlier.join("deep/continue.md").display().to_string();
    for replaced in [true, false] {
        if replaced {
            executable(&binary, &replacement);
        } else {
            fs::remove_file(&binary).expect("removed");
        }
        let refused = |what: &str, (done, why): (bool, String)| {
            assert!(!done, "{what} ran");
            assert!(why.starts_with("refused the run of "), "{what}: {why}");
            let needs = format!("it needs larch {VERSION} (executable ");
            assert!(why.contains(&needs), "{what}: {why}");
            assert!(why.contains("approvals restore`"), "{what}: {why}");
            assert!(why.contains("claude --plugin-dir"), "{what}: {why}");
            assert!(!mark.exists(), "{what} ran the replacement");
            assert_eq!(binary.exists(), replaced, "{what} installed one");
        };
        refused("log", log(&sandbox, &script, &root, "replaced"));
        for verb in [
            vec!["settle", "--dir", &step, "--round", "1"],
            vec!["reports", "--step-dir", &step],
            vec!["loop-end", &looped],
        ] {
            refused(verb[0], run_alone(&sandbox, &script, &root, &verb));
        }
        put(&own.join("sessions.tsv"), row("-").as_bytes());
        for epic in ["a/app#1", "1", "#1", "https://forge.test/A/App/issues/1"] {
            refused(epic, start(epic, &[]));
        }
        put(&own.join("sessions.tsv"), row("done").as_bytes());
        refused("continuation", start("a/app#1", &["--continuation", &continuation]));
    }
    // A run that ended holds no executable, nor does withdrawing a grant.
    executable(&binary, &replacement);
    start("a/app#1", &[]);
    assert!(mark.exists(), "a fresh run may take the replacement");
    fs::remove_file(&mark).expect("mark");
    put(&own.join("sessions.tsv"), row("-").as_bytes());
    for epic in ["a/app#11", "a/app2#1", "https://forge.test/a/app2/issues/1"] {
        start(epic, &[]);
        assert!(mark.exists(), "{epic} is another epic");
        fs::remove_file(&mark).expect("mark");
    }
    run_alone(&sandbox, &script, &root, &["loop-hold", &looped, "--words", "x"]);
    assert!(mark.exists(), "loop-hold works with any larch");
    install();
    let (done, why) = log(&sandbox, &script, &root, "restored");
    assert!(done, "{why}");
}
