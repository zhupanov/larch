//! The installation a run keeps (#9735), by the built executable: a verb the
//! run's owner calls after an upgrade is run by the original installation
//! beside it, and refused once that one has changed.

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
    let output = Command::new(binary)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", sandbox)
        .env("TMPDIR", sandbox)
        .env("CLAUDE_PLUGIN_ROOT", root)
        .current_dir(sandbox)
        .args(["implement-epic", "log", "--step", "s1", "--phase", "note"])
        .args(["--text", text, "--run"])
        .arg(sandbox.join("run"))
        .output()
        .expect("run larch");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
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
    put(&original, script.as_bytes());
    let mut mode = fs::metadata(&original).expect("mode").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
    fs::set_permissions(&original, mode).expect("executable");

    let run = sandbox.join("run");
    let state = "step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\n";
    for (name, text) in [
        ("epic", "a/app#1\n"),
        ("session", "1 20260101T000000Z\n"),
        ("protocol", "2\n"),
        ("state.tsv", state),
    ] {
        put(&run.join(name), text.as_bytes());
    }
    fs::create_dir_all(run.join("steps/s1")).expect("step");
    let looped = format!("epic\ta/app#1\nloop\t{}\n", sandbox.join("loop").display());
    put(&run.join("run.tsv"), looped.as_bytes());

    // No pin anywhere: refused, whatever runs.
    let (done, why) = log(&sandbox, &larch, &new, "unpinned");
    assert!(!done && why.contains("no installation record"), "{why}");

    let pin = |executable: &str| {
        let files = [".claude-plugin/plugin.json", BRIEF]
            .map(|path| format!("file\t{}\t{path}\n", sha(&old.join(path))))
            .concat();
        format!(
            "installation\t1\nroot\t{}\nversion\t60.0.0\nprojection\t-\nsource\t-\nexecutable\t{executable}\n{files}",
            old.display()
        )
    };
    put(&run.join("installation.tsv"), pin(&sha(&original)).as_bytes());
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
    put(&run.join("installation.tsv"), pin(&sha(&larch)).as_bytes());
    let (done, why) = log(&sandbox, &larch, &old, "by itself");
    assert!(done, "{why}");
    let logged = fs::read_to_string(run.join("steps/s1/log.md")).expect("log");
    assert!(logged.contains("by itself"), "{logged}");
    put(&old.join(BRIEF), b"changed");
    let (done, why) = log(&sandbox, &larch, &old, "changed");
    assert!(!done && why.contains(&format!("(changed: {BRIEF})")), "{why}");
}
