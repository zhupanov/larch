//! The installation a run keeps (#9735), by the built executable: a verb the
//! run's owner calls after an upgrade is run by the original installation
//! beside it, and refused once that one has changed. `scripts/larch.sh`
//! compares an executable with the run's pin before it runs or installs it.

use assert_cmd::{Command, cargo::cargo_bin};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

/// The name of the loop directory of `a/app#1`.
const LOOP: &str = "loop-github.com_2fa_2fapp_231";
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
    let output = output(sandbox, binary, root, verb);
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn output(sandbox: &Path, binary: &Path, root: &Path, verb: &[&str]) -> std::process::Output {
    Command::new(binary)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", sandbox)
        .env("TMPDIR", sandbox)
        .env("CLAUDE_PLUGIN_ROOT", root)
        .current_dir(sandbox)
        .arg("implement-epic")
        .args(verb)
        .output()
        .expect("run larch")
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

/// [`record_of`] for `a/app#1`.
fn record(sandbox: &Path, key: &str, text: &str) {
    record_of(sandbox, "a/app#1", key, text);
}

/// The record `loop-start` leaves on this machine of the pin `text` of
/// `epic`'s loop `key`: its directory, or its id.
fn record_of(sandbox: &Path, epic: &str, key: &str, text: &str) {
    let hex = |text: &str| larch_core::hex_lower(&Sha256::digest(text));
    let dir = sandbox.join(".local/state/larch/implement-epic/installations");
    let kept = fs::read_to_string(dir.join(hex(epic))).unwrap_or_default();
    let line = format!("{kept}{key}\t{}\n", hex(text));
    put(&dir.join(hex(epic)), line.as_bytes());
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
    let looped = sandbox.join("loop").display().to_string();
    record(&sandbox, &looped, &pinned);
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

/// Put this build's larch at `binary`, afresh.
fn put_larch(binary: &Path) {
    let _ = fs::remove_file(binary);
    fs::copy(cargo_bin("larch"), binary).expect("larch");
}

/// This build as the plugin installed in the sandbox: its root, its script
/// and its executable.
fn plugin_here(sandbox: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let root = sandbox.join("cache").join(VERSION);
    let script = root.join("scripts/larch.sh");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh");
    executable(&script, &fs::read_to_string(source).expect("script"));
    let plugin = format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{VERSION}\"\n}}\n");
    put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
    let binary = root.join("bin/larch");
    fs::create_dir_all(root.join("bin")).expect("bin");
    put_larch(&binary);
    (root, script, binary)
}

/// `loop-start` for `epic` by the plugin's script.
fn start_loop(sandbox: &Path, root: &Path, epic: &str, extra: &[&str]) -> (bool, String) {
    let scratch = sandbox.join("scratch").display().to_string();
    let verb = ["loop-start", "--scratch", &scratch, "--epic", epic];
    let script = root.join("scripts/larch.sh");
    run_alone(sandbox, &script, root, &[&verb, extra].concat())
}

/// `scripts/larch.sh` never runs, asks the version of, or installs an
/// executable in the place of the one a run is held to.
#[test]
fn the_script_compares_the_executable_before_it_runs_or_installs_one() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let (root, script, binary) = plugin_here(&sandbox);
    let install = || put_larch(&binary);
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
    let start = |epic: &str, extra: &[&str]| start_loop(&sandbox, &root, epic, extra);
    // The loop of `loop-start`, its session under way, and an earlier run.
    let own = sandbox.join("scratch/implement-epic").join(LOOP);
    let earlier = sandbox.join("scratch/implement-epic/earlier");
    let pairs = format!("epic\ta/app#1\nloop\t{}\n", own.display());
    put(&earlier.join("run.tsv"), pairs.as_bytes());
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
        for epic in [
            "a/app#1",
            "1",
            "#1",
            "https://github.com/A/App/issues/1",
            "https://github.com/a/app/issues/1/?tab=x#note_2",
        ] {
            let (done, why) = start(epic, &[]);
            // The session under way is ended first, by the kept larch.
            let end = format!("implement-epic loop-end --loop \"{}\"` first", own.display());
            assert!(why.contains("session 1 is not concluded") && why.contains(&end), "{why}");
            let limited = "after an `exhausted` or `unknown` line going on takes a new `--limit <n>` from the operator, and only when it prints none of the three, `/implement-epic a/app#1`";
            assert!(why.contains(limited), "{why}");
            assert_eq!(why.contains("does not say whose epic"), !epic.contains('/'), "{why}");
            refused(epic, (done, why));
        }
        // A stopped run resumes with what its last `loop-end` printed.
        put(&own.join("sessions.tsv"), row("tripwire").as_bytes());
        put(&own.join("resume"), b"/implement-epic a/app#1 /c.md --limit 2\n");
        let (_, why) = start("a/app#1", &[]);
        assert!(why.contains("and `/implement-epic a/app#1 /c.md --limit 2`"), "{why}");
        let (_, why) = start("a/app#1", &["--limit", "5"]);
        assert!(why.contains("and `/implement-epic a/app#1 /c.md --limit 5`"), "{why}");
        let (_, why) = start("a/app#1", &["--continuation", "/d.md"]);
        assert!(why.contains("and `/implement-epic a/app#1 /d.md --limit 2`"), "{why}");
        put(&own.join("sessions.tsv"), row("done").as_bytes());
        refused("continuation", start("a/app#1", &["--continuation", &continuation]));
    }
    // A run that ended holds no executable, nor does withdrawing a grant.
    executable(&binary, &replacement);
    start("a/app#1", &[]);
    assert!(mark.exists(), "a fresh run may take the replacement");
    fs::remove_file(&mark).expect("mark");
    put(&own.join("sessions.tsv"), row("-").as_bytes());
    for epic in ["a/app#11", "a/app2#1", "https://github.com/a/app2/issues/1"] {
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

/// The kept executable alone is no reason to install another.
#[test]
fn the_script_tells_a_broken_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let (root, script, binary) = plugin_here(&sandbox);
    make_run(&sandbox);
    let files = [".claude-plugin/plugin.json", "scripts/larch.sh"];
    let own = sandbox.join("scratch/implement-epic").join(LOOP);
    put(&own.join("epic"), b"a/app#1\n");
    put(&own.join("sessions.tsv"), b"session\n1\ti\tl\tt\tepic\t-\t-\n");
    let held = pin(&root, VERSION, &sha(&binary), &files);
    put(&own.join("installation.tsv"), held.as_bytes());
    let mark = sandbox.join("ran");
    let start = |epic: &str, extra: &[&str]| start_loop(&sandbox, &root, epic, extra);
    let replacement = format!("#!/bin/sh\nprintf x >> \"{}\"\n", mark.display());
    executable(&binary, &replacement);
    assert!(!start("#1", &[]).0 && !mark.exists());

    // The kept executable that fails its checks is never installed over, and
    // a lost manifest gets the same refusal.
    let broken = format!("#!/bin/sh\nprintf x >> \"{}\"\nexit 1\n", mark.display());
    executable(&binary, &broken);
    keep(&sandbox, &pin(&root, VERSION, &sha(&binary), &files));
    let (done, why) = log(&sandbox, &script, &root, "broken");
    assert!(!done && why.contains("refused the run of a/app#1 "), "{why}");
    assert!(why.contains("does not run as the plugin's version"), "{why}");
    fs::remove_file(root.join(".claude-plugin/plugin.json")).expect("manifest");
    let (done, why) = log(&sandbox, &script, &root, "no manifest");
    assert!(!done && why.contains("its plugin manifest cannot be read"), "{why}");
    assert!(why.contains("refused the run of a/app#1"), "{why}");
}

/// What a pin of an installation [`two_installed`] makes lists.
const FILES: [&str; 3] = [".claude-plugin/plugin.json", BRIEF, "scripts/larch.sh"];

/// Larch 60.0.0 and 61.0.0 in one plugin cache, each with this script. Their
/// executables check nothing: they note that they ran, print the sandbox's
/// `say` and exit with its `code`.
fn two_installed(sandbox: &Path) -> [PathBuf; 2] {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh");
    let source = fs::read_to_string(source).expect("script");
    ["60.0.0", "61.0.0"].map(|version| {
        let root = sandbox.join("cache").join(version);
        let plugin = format!("{{\n  \"version\": \"{version}\"\n}}\n");
        put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
        put(&root.join(BRIEF), version.as_bytes());
        let target = r#"$(uname -m | sed s/arm64/aarch64/)-$([ "$(uname)" = Darwin ] && echo apple-darwin || echo unknown-linux-gnu)"#;
        let at = sandbox.display();
        let binary = format!(
            "#!/bin/sh\ncase \"$1\" in --version) echo 'larch {version}'; exit;; bootstrap) printf '{{\"schema_version\":1,\"version\":\"{version}\",\"target\":\"%s\"}}\\n' \"{target}\"; exit;; esac\nprintf '%s\\n' \"{version} $CLAUDE_PLUGIN_ROOT $*\" >> \"{at}/ran\"\n[ ! -f \"{at}/say\" ] || cat \"{at}/say\"\n[ ! -f \"{at}/code\" ] || exit \"$(cat \"{at}/code\")\"\n"
        );
        executable(&root.join("bin/larch"), &binary);
        executable(&root.join("scripts/larch.sh"), &source);
        root
    })
}

/// The pin of one of [`two_installed`].
fn pin_two(root: &Path) -> String {
    let version = root.file_name().and_then(|name| name.to_str()).expect("version");
    pin(root, version, &sha(&root.join("bin/larch")), &FILES)
}

/// What the executables noted since the last call.
fn ran(sandbox: &Path) -> String {
    let mark = sandbox.join("ran");
    let text = fs::read_to_string(&mark).unwrap_or_default();
    let _ = fs::remove_file(mark);
    text
}

/// The loop directory `name` of `epic` under the scratch directory, pinned to
/// `root` as `loop-start` does, its last session ended with `verdict`.
fn looped(sandbox: &Path, name: &str, epic: &str, root: &Path, verdict: &str) -> PathBuf {
    let dir = sandbox.join("scratch/implement-epic").join(name);
    let text = pin_two(root);
    for (file, text) in [
        ("epic", format!("{epic}\n")),
        ("loop", "l\n".to_owned()),
        ("installation.tsv", text.clone()),
        ("sessions.tsv", format!("session\n1\ti\tl\tt\tepic\t{verdict}\t-\n")),
    ] {
        put(&dir.join(file), text.as_bytes());
    }
    record_of(sandbox, epic, &dir.display().to_string(), &text);
    dir
}

/// The run `name` of `epic` that `of`, a loop [`looped`] made, began, with
/// its copy of the pin; its continuation file.
fn run_of(of: &Path, name: &str, epic: &str) -> String {
    let run = of.with_file_name(name);
    let pairs = format!("epic\t{epic}\nid\ti\nloop\t{}\nloop_id\tl\n", of.display());
    put(&run.join("epic"), format!("{epic}\n").as_bytes());
    put(&run.join("run.tsv"), pairs.as_bytes());
    put(&run.join("continue.md"), b"x\n");
    fs::copy(of.join("installation.tsv"), run.join("installation.tsv")).expect("copy");
    run.join("continue.md").display().to_string()
}

/// The `installation` line that names `root`.
fn handover(root: &Path) -> String {
    let root = root.display();
    format!("installation\t{root}\t{root}/skills/implement-epic/SKILL.md\n")
}

/// [`start_loop`], its stdout and its stderr.
fn start_said(sandbox: &Path, root: &Path, epic: &str, extra: &[&str]) -> (String, String) {
    let scratch = sandbox.join("scratch").display().to_string();
    let verb = ["loop-start", "--scratch", &scratch, "--epic", epic];
    let said = output(sandbox, &root.join("scripts/larch.sh"), root, &[&verb, extra].concat());
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (text(&said.stdout), text(&said.stderr))
}

/// After an upgrade, the upgrade's script runs the kept installation alone,
/// one that checks nothing itself included, once it has compared all of it.
#[test]
fn the_script_runs_only_the_kept_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let script = new.join("scripts/larch.sh");
    make_run(&sandbox);
    let pinned = pin_two(&old);
    keep(&sandbox, &pinned);
    let ran = || ran(&sandbox);
    let looped = sandbox.join("loop").display().to_string();
    let end = ["loop-end", "--loop", &looped];
    let (done, why) = run_alone(&sandbox, &script, &new, &end);
    assert!(!done && why.contains("no record that `loop-start` wrote"), "{why}");
    assert_eq!(ran(), "");
    record(&sandbox, &looped, &pinned);
    // Handed over from the upgrade, or guarded by its script: the same run.
    for root in [&new, &old] {
        let (done, why) = run_alone(&sandbox, &script, root, &end);
        assert!(done, "{why}");
        let text = ran();
        assert!(text.starts_with(&format!("60.0.0 {} ", old.display())), "{text}");
        for (file, text) in [(BRIEF, "x"), ("skills/added.md", "x")] {
            let file = old.join(file);
            let before = fs::read(&file).ok();
            put(&file, text.as_bytes());
            let (done, why) = run_alone(&sandbox, &script, root, &end);
            assert!(!done && why.contains("has changed: an installed file"), "{why}");
            assert_eq!(ran(), "", "nothing ran");
            match before {
                Some(before) => put(&file, &before),
                None => fs::remove_file(&file).expect("added"),
            }
        }
    }
    let (done, why) = log(&sandbox, &script, &new, "by the owner");
    assert!(done && ran().starts_with("60.0.0 "), "{why}");

    // An earlier run's copy needs its loop's id, recorded, and its session.
    let later = pinned.replace("60.0.0", "61.0.0");
    put(&sandbox.join("loop/installation.tsv"), later.as_bytes());
    put(&sandbox.join("loop/loop"), b"later\n");
    let pairs = format!("epic\ta/app#1\nid\ti\nloop\t{looped}\nloop_id\tl\n");
    put(&sandbox.join("run/run.tsv"), pairs.as_bytes());
    record(&sandbox, "l", &pinned);
    assert!(!log(&sandbox, &script, &new, "no session").0 && ran().is_empty());
    put(&sandbox.join("loop/sessions.tsv"), b"session\n1\ti\tl\tt\tepic\tdone\t-\n");
    let (done, why) = log(&sandbox, &script, &new, "an earlier run");
    assert!(done && ran().starts_with("60.0.0 "), "{why}");
}

/// A run's copy that names the running installation itself needs the record
/// of its loop's id as well.
#[test]
fn an_unrecorded_copy_never_chooses_the_running_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &new, "-");
    run_of(&own, "earlier", "a/app#1");
    let run = own.with_file_name("earlier");
    let pinned = pin_two(&old);
    put(&run.join("installation.tsv"), pinned.as_bytes());
    put(&own.join("loop"), b"later\n");
    let run = run.display().to_string();
    let show = || run_alone(&sandbox, &old.join("scripts/larch.sh"), &old, &["show", "--run", &run]);
    let (done, why) = show();
    assert!(!done && why.contains("no record that `loop-start` wrote"), "{why}");
    assert_eq!(ran(&sandbox), "");
    record(&sandbox, "l", &pinned);
    let (done, why) = show();
    assert!(done && ran(&sandbox).starts_with("60.0.0 "), "{why}");
}

/// A limit whose continuation the epic never got goes on with the
/// installation of the continuation's run, with no argument that names it.
#[test]
fn a_limit_with_an_unwritten_continuation_keeps_its_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &old, "limit");
    let file = run_of(&own, "earlier", "a/app#1");
    let start = |root: &Path| start_said(&sandbox, root, "a/app#1", &[]);
    put(&own.join("resume"), format!("/implement-epic a/app#1 {file}\n").as_bytes());
    assert_eq!(start(&new).0, handover(&old));
    let binary = old.join("bin/larch");
    let build = fs::read_to_string(&binary).expect("build");
    executable(&binary, &format!("{build}# replaced\n"));
    for replaced in [true, false] {
        if !replaced {
            fs::remove_file(&binary).expect("removed");
        }
        for root in [&old, &new] {
            let (said, why) = start(root);
            assert!(said.is_empty() && why.contains("needs larch 60.0.0"), "{said}{why}");
            assert!(why.contains(&format!("`/implement-epic a/app#1 {file}`")), "{why}");
            assert_eq!(ran(&sandbox), "", "nothing ran");
            assert_eq!(binary.exists(), replaced, "nothing is installed");
        }
    }
    // With the continuation on the epic, the run is over.
    put(&own.join("resume"), b"/implement-epic a/app#1\n");
    let (_, why) = start(&new);
    assert!(ran(&sandbox).starts_with("61.0.0 "), "{why}");
}

/// The `resume` line of a release that keeps none is kept by this script.
#[test]
fn the_script_keeps_the_resume_line_of_an_earlier_release() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &old, "-");
    let at = own.display().to_string();
    let resume = own.join("resume");
    let kept = || fs::read_to_string(&resume).unwrap_or_default();
    // Handed over from the upgrade, or guarded by its script.
    for root in [&new, &old] {
        let end = || output(&sandbox, &new.join("scripts/larch.sh"), root, &["loop-end", "--loop", &at]);
        let command = "/implement-epic a/app#1 /c d.md --limit 2";
        let said = format!("stop\ttripwire\tx\nresume\t{command}\ntable\n\n\n");
        put(&sandbox.join("say"), said.as_bytes());
        let ended = end();
        assert!(ended.status.success(), "{ended:?}");
        assert_eq!(ended.stdout, said.as_bytes());
        assert_eq!(kept(), format!("{command}\n"));
        assert!(ran(&sandbox).starts_with("60.0.0 "));
        // A failed one keeps no command of an earlier stop.
        put(&sandbox.join("code"), b"7");
        let ended = end();
        assert_eq!(ended.status.code(), Some(7), "{ended:?}");
        assert_eq!(ended.stdout, said.as_bytes());
        assert_eq!(kept(), "");
        fs::remove_file(sandbox.join("code")).expect("code");
        end();
        put(&sandbox.join("say"), b"start\t/next.md\n");
        assert!(end().status.success());
        assert_eq!(fs::read_to_string(&resume).expect("resume"), "", "no command");
        // One that can't be kept is still printed.
        fs::remove_file(&resume).expect("resume");
        fs::create_dir(&resume).expect("unwritable");
        put(&sandbox.join("say"), said.as_bytes());
        let ended = end();
        assert!(ended.status.success() && ended.stdout == said.as_bytes(), "{ended:?}");
        assert!(String::from_utf8_lossy(&ended.stderr).contains("cannot be written"), "{ended:?}");
        fs::remove_dir(&resume).expect("resume");
        end();
        ran(&sandbox);
    }
    // The run it stopped resumes with what it printed.
    looped(&sandbox, LOOP, "a/app#1", &old, "tripwire");
    put(&old.join(BRIEF), b"changed");
    for (given, tail) in [
        (&[][..], "/c d.md --limit 2"),
        (&["--limit", "5"], "/c d.md --limit 5"),
        (&["--continuation", "/e.md"], "/e.md --limit 2"),
    ] {
        let (_, why) = start_said(&sandbox, &new, "a/app#1", given);
        assert!(why.contains(&format!("`/implement-epic a/app#1 {tail}`")), "{why}");
    }
}

/// The restoration a refusal names runs in the shell that got the refusal.
#[test]
fn the_restoration_command_names_its_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    looped(&sandbox, LOOP, "a/app#1", &old, "tripwire");
    let rejected = old.join("bin/larch");
    let mark = sandbox.join("rejected");
    executable(&rejected, &format!("#!/bin/sh\nprintf x >> \"{}\"\n", mark.display()));
    let refused = || start_said(&sandbox, &old, "a/app#1", &[]).1;
    let why = refused();
    let at = new.display();
    let command = format!(
        "CLAUDE_PLUGIN_ROOT=\"{at}\" env -u LARCH_BINARY \"{at}/scripts/larch.sh\" implement-epic approvals restore"
    );
    assert!(why.contains(&format!("`{command}`")), "{why}");
    Command::new("/bin/sh")
        .env("CLAUDE_PLUGIN_ROOT", &old)
        .env("LARCH_BINARY", &rejected)
        .args(["-c", &command])
        .assert()
        .success();
    assert_eq!(ran(&sandbox), format!("61.0.0 {at} implement-epic approvals restore\n"));
    assert!(!mark.exists(), "the rejected executable ran");
    // One with no script or no executable that may run is not named.
    for file in ["scripts/larch.sh", "bin/larch"] {
        let bytes = fs::read_to_string(new.join(file)).expect("file");
        fs::remove_file(new.join(file)).expect("file");
        put(&new.join(file), bytes.as_bytes());
        let why = refused();
        assert!(why.contains("`implement-epic approvals restore` with any larch"), "{why}");
        executable(&new.join(file), &bytes);
    }
}

/// The run of a continuation, its `run.tsv` and its loop are of the epic, or
/// its loop's pin chooses nothing.
#[test]
fn a_continuation_follows_its_own_epics_loop_alone() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let one = looped(&sandbox, LOOP, "a/app#1", &new, "done");
    let two = looped(&sandbox, "loop-github.com_2fb_2fapp_232", "b/app#2", &old, "done");
    let mine = run_of(&one, "one", "a/app#1");
    let theirs = run_of(&two, "two", "b/app#2");
    let start = |epic: &str, file: &str| start_said(&sandbox, &new, epic, &["--continuation", file]);
    assert_eq!(start("b/app#2", &theirs).0, handover(&old));
    assert_eq!(ran(&sandbox), "");
    // Another epic's run is larch's to refuse, by the running installation.
    for (epic, file) in [("a/app#1", &mine), ("a/app#1", &theirs), ("b/app#2", &mine)] {
        let (said, why) = start(epic, file);
        assert_eq!(said, "", "{why}");
        assert!(ran(&sandbox).starts_with("61.0.0 "), "{epic} {file}: {why}");
    }
    let run = one.with_file_name("one");
    let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
    for (from, to) in [
        (one.display().to_string(), two.display().to_string()),
        ("a/app#1".to_owned(), "b/app#2".to_owned()),
        (format!("loop\t{}\n", one.display()), String::new()),
    ] {
        put(&run.join("run.tsv"), pairs.replace(&from, &to).as_bytes());
        let (said, why) = start("a/app#1", &mine);
        assert_eq!(said, "");
        assert!(why.contains("do not name the same epic"), "{why}");
        assert_eq!(ran(&sandbox), "", "nothing ran");
    }
}

/// A full reference or a URL is matched with its host, and a number, whose
/// project this script does not resolve, never chooses an installation.
#[test]
fn a_number_never_chooses_an_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let other = looped(&sandbox, "loop-github.com_2fb_2fapp_231", "b/app#1", &old, "tripwire");
    let start = |epic: &str| start_said(&sandbox, &new, epic, &[]);
    let refused = |epic: &str, named: &str| {
        let (said, why) = start(epic);
        assert_eq!(said, "", "{why}");
        assert!(why.starts_with(&format!("refused the run of {named} ")), "{why}");
        assert!(why.contains("the full reference or the URL"), "{why}");
        assert_eq!(ran(&sandbox), "", "nothing ran");
    };
    let git = sandbox.join(".git");
    let table = sandbox.join("tools-config.toml");
    for own_loop in [false, true] {
        if own_loop {
            looped(&sandbox, LOOP, "a/app#1", &new, "tripwire");
        }
        // No origin, an origin, a table of epic homes, a linked worktree.
        refused("1", "b/app#1");
        put(&git.join("config"), b"[remote \"origin\"]\n\turl = git@github.com:a/app.git\n");
        refused("#1", "b/app#1");
        put(&table, b"[larch-epics]\nepic_repo = \"a/app\"\n");
        refused("01", "b/app#1");
        fs::remove_dir_all(&git).expect("git");
        put(&git, b"gitdir: /elsewhere/.git/worktrees/x\n");
        refused("1", "b/app#1");
        fs::remove_file(&git).expect("git");
        fs::remove_file(&table).expect("table");
        // The full reference says which.
        for epic in ["a/app#1", "https://github.com/a/app/issues/1", "2", "&1"] {
            let (_, why) = start(epic);
            assert!(ran(&sandbox).starts_with("61.0.0 "), "{epic}: {why}");
        }
        assert_eq!(start("b/app#1").0, handover(&old));
    }
    // A number goes on with the running installation when that is the one.
    fs::remove_dir_all(other).expect("other");
    let (_, why) = start("1");
    assert!(ran(&sandbox).starts_with("61.0.0 "), "{why}");

    // One reference on two hosts.
    looped(&sandbox, "loop-one.test_2fg_2fsub_261", "g/sub&1", &old, "tripwire");
    looped(&sandbox, "loop-two.test_3a8443_2fg_2fsub_261", "g/sub&1", &new, "tripwire");
    refused("g/sub&1", "g/sub&1");
    refused("&1", "g/sub&1");
    assert_eq!(start("https://one.test/groups/g/sub/-/epics/1").0, handover(&old));
    for url in ["https://Two.test:8443/groups/g/sub/-/work_items/1/", "https://three.test/groups/g/sub/-/epics/1"] {
        let (_, why) = start(url);
        assert!(ran(&sandbox).starts_with("61.0.0 "), "{url}: {why}");
    }
}

/// #9795: a `loop-end` that succeeds prints the `terminal` line last, once,
/// when it ends the invocation, and none when the loop goes on.
#[test]
fn loop_end_prints_the_terminal_command_of_the_end() {
    let row = |n: u32, verdict: &str| {
        let first = "20260102T030405Z-0001";
        format!("{n}\t20260102T03040{n}Z-0001\t{first}\t2026-01-02T03:04:05.678Z\tepic\t{verdict}\t-\n")
    };
    let head = "session\tid\tloop\tlaunched\tcontinuation\tverdict\twhy\n";
    for (rows, first, terminal) in [
        (row(5, "-"), "start\tbroken\t", None),
        (
            row(5, "broken") + &row(6, "-"),
            "stop\tbroken\t",
            Some("terminal\tlifecycle-failure"),
        ),
    ] {
        let temp = TempDir::new().expect("sandbox");
        let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
        make_run(&sandbox);
        hold_run(&sandbox, "a/app#1");
        put(&sandbox.join("loop/sessions.tsv"), format!("{head}{rows}").as_bytes());
        let looped = sandbox.join("loop").display().to_string();
        let end = ["loop-end", "--loop", &looped];
        let ended = output(&sandbox, &cargo_bin("larch"), &sandbox.join("plugin"), &end);
        assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stderr));
        let printed = String::from_utf8(ended.stdout).expect("text");
        assert!(printed.starts_with(first), "{printed}");
        let named = printed.lines().filter(|line| line.starts_with("terminal\t"));
        assert_eq!(Vec::from_iter(named), Vec::from_iter(terminal), "{printed}");
        assert!(terminal.is_none_or(|line| printed.lines().last() == Some(line)), "{printed}");
    }
}
