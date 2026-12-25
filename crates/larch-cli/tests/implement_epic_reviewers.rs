//! `larch implement-epic reviewers` (#9176) against fake `codex`, `cursor`
//! and `claude` programs first on `PATH`, no real one reachable.
#![cfg(unix)]

use assert_cmd::Command as AssertCommand;
use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
use std::{
    fmt::Write as _,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const CODEX_OK: &str = "echo 'Logged in using ChatGPT'";
const CODEX_MODELS: &str =
    r#"echo '{"models":[{"slug":"gpt-6.1-astra"},{"slug":"gpt-6.3-astra"}]}'"#;
const CURSOR_OK: &str = "echo 'Logged in as fixture'";
const CURSOR_MODELS: &str = "printf 'Available models\\n\\ncomposer-2.5 - Composer 2.5\\ncomposer-2.5-fast - Composer 2.5 Fast\\n'";
const CLAUDE_OK: &str = r#"echo '{"loggedIn": true, "authMethod": "claude.ai"}'"#;

const ALL_OK: [&str; 8] = [
    "reviewer codex ok gpt-6.3-astra",
    "reviewer cursor ok composer-2.5",
    "reviewer opus ok claude-opus-5-6",
    "reviewer fable ok claude-fable-5-2",
    "billing codex subscription",
    "billing cursor subscription",
    "billing opus metered",
    "billing fable metered",
];

/// A sandbox: fake CLIs in `bin`, an empty `home`, a private `tmp`.
struct Panel {
    root: TempDir,
}

impl Panel {
    /// Every CLI installed, logged in, its pins listed.
    fn new() -> Self {
        let panel = Self::bare();
        panel.codex(CODEX_OK, CODEX_MODELS);
        panel.cursor(CURSOR_OK, CURSOR_MODELS);
        panel.claude(CLAUDE_OK);
        panel
    }

    /// No CLI installed.
    fn bare() -> Self {
        let root = TempDir::new().expect("sandbox");
        for dir in ["bin", "home", "tmp"] {
            fs::create_dir_all(root.path().join(dir)).expect("sandbox dir");
        }
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A fake CLI whose `<first> <second>` arguments pick a branch; every
    /// call is recorded in `home/calls`, and the names of its variables in
    /// `home/variables`.
    fn fake(&self, name: &str, branches: &[(&str, &str)]) {
        let mut body =
            format!("#!/bin/sh\necho \"{name} $*\" >> \"$HOME/calls\"\necho \"{name}\" $(env | cut -d= -f1 | sort) >> \"$HOME/variables\"\ncase \"$1 $2\" in\n");
        for (arguments, script) in branches {
            let _ = write!(body, "\"{arguments}\")\n{script}\n;;\n");
        }
        body.push_str("*) echo \"unexpected $*\" >&2; exit 64;;\nesac\n");
        let path = self.path("bin").join(name);
        fs::write(&path, body).expect("fake");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("fake mode");
    }

    fn codex(&self, status: &str, models: &str) {
        self.fake(
            "codex",
            &[("login status", status), ("debug models", models)],
        );
    }

    fn cursor(&self, status: &str, models: &str) {
        self.fake(
            "cursor",
            &[("agent status", status), ("agent models", models)],
        );
    }

    fn claude(&self, status: &str) {
        self.fake("claude", &[("auth status", status)]);
    }

    /// Run each fake once outside the probe, then forget the calls: macOS
    /// may take longer than 0.2 s to start a script the first time.
    fn warm(&self) {
        for (name, arguments) in [
            ("codex", ["debug", "models"]),
            ("cursor", ["agent", "status"]),
            ("cursor", ["agent", "models"]),
            ("claude", ["auth", "status"]),
        ] {
            Command::new(self.path("bin").join(name))
                .args(arguments)
                .env("HOME", self.path("home"))
                .stdout(Stdio::null())
                .status()
                .expect("warm a fake");
        }
        fs::remove_file(self.path("home").join("calls")).expect("forget the calls");
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.path("bin").join(name)).expect("remove fake");
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.path("home").join("calls")).unwrap_or_default()
    }

    fn environment(&self) -> Vec<(&'static str, String)> {
        let bin = self.path("bin");
        vec![
            ("PATH", format!("{}:/usr/bin:/bin", bin.display())),
            ("HOME", self.path("home").display().to_string()),
            ("TMPDIR", self.path("tmp").display().to_string()),
            ("CURSOR_API_KEY", "fixture-cursor-credential".to_owned()),
        ]
    }

    fn command(&self) -> AssertCommand {
        let mut command = AssertCommand::cargo_bin("larch").expect("larch binary");
        command
            .env_clear()
            .envs(self.environment())
            .current_dir(self.root.path())
            .args(["implement-epic", "reviewers"]);
        command
    }

    /// Run with extra settings; the exit code and stdout lines.
    fn run(&self, settings: &[(&str, &str)]) -> (i32, Vec<String>, String) {
        let output = self
            .command()
            .envs(settings.iter().copied())
            .output()
            .expect("run reviewers");
        let lines = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        (
            output.status.code().unwrap_or(-1),
            lines,
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

fn with(lines: &[&str], index: usize, line: &str) -> Vec<String> {
    let mut lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    line.clone_into(&mut lines[index]);
    lines
}

#[test]
fn every_cli_installed_logged_in_and_listed_is_ok() {
    let panel = Panel::new();
    let (code, lines, stderr) = panel.run(&[]);
    assert_eq!(
        (code, lines),
        (0, ALL_OK.map(str::to_owned).to_vec()),
        "{stderr}"
    );
    let calls = panel.calls();
    for call in [
        "codex login status",
        "codex debug models",
        "cursor agent status",
        "cursor agent models",
        "claude auth status",
    ] {
        assert!(calls.contains(call), "{call}: {calls}");
    }
    // Opus and Fable are one claude, asked once.
    assert_eq!(calls.matches("claude auth status").count(), 1, "{calls}");
}

/// #9785: whatever the operator's shell holds, a probe's process has only the
/// allowed variables and its own login's.
#[test]
fn a_probe_has_only_the_allowed_variables_and_its_own_login() {
    let ambient = [
        ("USER", "fixture"),
        ("LOGNAME", "fixture"),
        ("LANG", "C"),
        ("LC_ALL", "C"),
        ("SSH_AUTH_SOCK", "/tmp/sentinel-agent"),
        ("SSH_AGENT_PID", "4242"),
        ("SHELL", "/bin/sentinel-shell"),
        ("TERM", "sentinel-term"),
        ("GPG_TTY", "sentinel-tty"),
        ("GH_TOKEN", "sentinel-forge"),
        ("GITLAB_TOKEN", "sentinel-forge"),
        ("ANTHROPIC_API_KEY", "sentinel-anthropic"),
    ];
    for (openai, codex_calls) in [(" ", 2), ("sentinel-openai", 1)] {
        let panel = Panel::new();
        let settings: Vec<_> = ambient.into_iter().chain([("OPENAI_API_KEY", openai)]).collect();
        let (code, lines, stderr) = panel.run(&settings);
        assert_eq!((code, &lines[..4]), (0, &ALL_OK.map(str::to_owned)[..4]), "{stderr}");
        let recorded = fs::read_to_string(panel.path("home").join("variables")).expect("calls");
        for (name, own, calls) in [
            ("codex", &["CODEX_HOME"][..], codex_calls),
            (
                "cursor",
                &["CURSOR_API_KEY", "CURSOR_CONFIG_DIR", "NO_OPEN_BROWSER"],
                2,
            ),
            ("claude", &[], 1),
        ] {
            let mut want = vec!["HOME", "LANG", "LC_ALL", "LOGNAME", "PATH", "TMPDIR", "USER"];
            want.extend(own);
            want.sort_unstable();
            let had: Vec<Vec<&str>> = recorded
                .lines()
                .filter_map(|line| line.strip_prefix(name))
                .map(|variables| {
                    let mut variables: Vec<_> = variables
                        .split_whitespace()
                        // What the shell and macOS set themselves.
                        .filter(|name| {
                            !["PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"]
                                .contains(name)
                        })
                        .collect();
                    variables.sort_unstable();
                    variables
                })
                .collect();
            assert_eq!(had, vec![want; calls], "{name}");
        }
    }
}

#[test]
fn a_cli_not_installed_is_unavailable_and_the_others_ok() {
    for (name, index) in [("codex", 0), ("cursor", 1)] {
        let panel = Panel::new();
        panel.remove(name);
        let (code, lines, stderr) = panel.run(&[]);
        let line = format!("reviewer {name} unavailable not installed: no {name} on PATH");
        assert_eq!((code, lines), (0, with(&ALL_OK, index, &line)), "{stderr}");
    }
    let panel = Panel::new();
    panel.remove("claude");
    let (code, lines, _) = panel.run(&[]);
    let mut expected = with(
        &ALL_OK,
        2,
        "reviewer opus unavailable not installed: no claude on PATH",
    );
    expected[3] = "reviewer fable unavailable not installed: no claude on PATH".to_owned();
    assert_eq!((code, lines), (0, expected));
}

#[test]
fn a_cli_not_logged_in_says_why_in_its_own_words() {
    let panel = Panel::new();
    panel.codex("echo 'Not logged in' >&2; exit 1", CODEX_MODELS);
    let (code, lines, _) = panel.run(&[]);
    let line = "reviewer codex unavailable not logged in (codex login status): Not logged in";
    assert_eq!((code, lines), (0, with(&ALL_OK, 0, line)));
    // larch's auth retry budget: five attempts, then the reason.
    assert_eq!(panel.calls().matches("codex login status").count(), 5);
    assert!(!panel.calls().contains("codex debug models"));

    // A Cursor status that exits 0 but says it is logged out.
    let panel = Panel::new();
    panel.cursor(
        "printf '\\n\\033[31mNot logged in\\033[0m\\nRun cursor agent login\\n'",
        CURSOR_MODELS,
    );
    let (code, lines, _) = panel.run(&[("LARCH_EXTERNAL_AUTH_RETRIES", "1")]);
    let line = "reviewer cursor unavailable not logged in (cursor agent status): Not logged in";
    assert_eq!((code, lines), (0, with(&ALL_OK, 1, line)));
    assert_eq!(panel.calls().matches("cursor agent status").count(), 1);

    // A failing Cursor status.
    let panel = Panel::new();
    panel.cursor(
        "echo 'Error: authentication required' >&2; exit 1",
        CURSOR_MODELS,
    );
    let (code, lines, _) = panel.run(&[]);
    let line = "reviewer cursor unavailable not logged in (cursor agent status): \
                Error: authentication required";
    assert_eq!((code, lines), (0, with(&ALL_OK, 1, line)));

    let panel = Panel::new();
    panel.claude(r#"echo '{"loggedIn": false}'; exit 1"#);
    let (code, lines, _) = panel.run(&[]);
    let mut expected = with(
        &ALL_OK,
        2,
        r#"reviewer opus unavailable not logged in (claude auth status): {"loggedIn": false}"#,
    );
    expected[3] = expected[2].replace("opus", "fable");
    assert_eq!((code, lines), (0, expected));

    // A first line longer than 160 characters is cut.
    let panel = Panel::new();
    let long = "x".repeat(300);
    panel.codex(&format!("echo '{long}'; exit 1"), CODEX_MODELS);
    let (_, lines, _) = panel.run(&[("LARCH_EXTERNAL_AUTH_RETRIES", "1")]);
    assert_eq!(
        lines[0],
        format!(
            "reviewer codex unavailable not logged in (codex login status): {}",
            &long[..160]
        )
    );
}

#[test]
fn a_pinned_model_missing_from_the_list_makes_its_cli_unavailable() {
    let panel = Panel::new();
    panel.cursor(
        CURSOR_OK,
        "printf '\\033[1mAvailable models\\033[0m\\n\\033[32mcomposer-2.5-fast\\033[0m - Fast\\n\\033[32mcomposer-3\\033[0m - Next\\n'",
    );
    let (code, lines, _) = panel.run(&[]);
    let line =
        "reviewer cursor unavailable the pinned composer-2.5 is not listed by cursor agent models";
    assert_eq!((code, lines), (0, with(&ALL_OK, 1, line)));

    let panel = Panel::new();
    panel.codex(CODEX_OK, r#"echo '{"models":[{"slug":"gpt-6.2-astra"}]}'"#);
    let (code, lines, _) = panel.run(&[]);
    let line =
        "reviewer codex unavailable the pinned gpt-6.3-astra is not listed by codex debug models";
    assert_eq!((code, lines), (0, with(&ALL_OK, 0, line)));
}

#[test]
fn a_codex_without_debug_models_is_unavailable() {
    let panel = Panel::new();
    panel.codex(
        CODEX_OK,
        "echo \"error: unrecognized subcommand 'debug'\" >&2; echo >&2; echo 'Usage: codex' >&2; exit 2",
    );
    let (code, lines, _) = panel.run(&[]);
    let line = "reviewer codex unavailable codex debug models failed: \
                error: unrecognized subcommand 'debug'";
    assert_eq!((code, lines), (0, with(&ALL_OK, 0, line)));
}

/// A fake `codex debug models` whose one model carries `bytes` of padding,
/// as codex-cli 0.177's per-model instructions do (#9430).
fn padded_codex_models(bytes: usize) -> String {
    format!(
        "printf '{{\"models\":[{{\"slug\":\"gpt-6.3-astra\",\"pad\":\"'; \
         head -c {bytes} /dev/zero | tr '\\0' x; printf '\"}}]}}\\n'"
    )
}

#[test]
fn a_codex_model_list_of_a_megabyte_is_read_whole() {
    let panel = Panel::new();
    panel.codex(CODEX_OK, &padded_codex_models(1024 * 1024));
    let (code, lines, _) = panel.run(&[]);
    assert_eq!((code, lines), (0, ALL_OK.map(str::to_owned).to_vec()));
}

#[test]
fn a_codex_model_list_past_its_cap_says_so() {
    let panel = Panel::new();
    panel.codex(CODEX_OK, &padded_codex_models(17 * 1024 * 1024));
    let (code, lines, _) = panel.run(&[]);
    let line = "reviewer codex unavailable codex debug models failed: its output passed 16 MiB";
    assert_eq!((code, lines), (0, with(&ALL_OK, 0, line)));
}

#[test]
fn newer_codex_models_of_the_pinned_family_follow_its_ok_line() {
    let panel = Panel::new();
    panel.codex(
        CODEX_OK,
        r#"echo '{"models":[{"slug":"gpt-6.3-astra"},{"slug":"gpt-6.10-astra"},{"slug":"gpt-6.1-astra"},{"slug":"gpt-7-terra"},{"slug":"gpt-6.4-astra"}]}'"#,
    );
    let (code, lines, _) = panel.run(&[]);
    let mut expected: Vec<String> = ALL_OK.map(str::to_owned).to_vec();
    expected.insert(1, "newer codex gpt-6.4-astra".to_owned());
    expected.insert(2, "newer codex gpt-6.10-astra".to_owned());
    assert_eq!((code, lines), (0, expected));
}

#[test]
fn codex_billing_follows_the_openai_key() {
    let panel = Panel::new();
    let (_, lines, _) = panel.run(&[("OPENAI_API_KEY", "fixture-openai-credential")]);
    assert_eq!(lines[0], "reviewer codex ok gpt-6.3-astra");
    assert_eq!(lines[4], "billing codex metered");
    // The key is Codex's login, so no status command runs.
    assert!(!panel.calls().contains("codex login status"));
    let (_, lines, _) = panel.run(&[("OPENAI_API_KEY", " ")]);
    assert_eq!(lines[4], "billing codex subscription");
}

/// Whether `pid` is gone within 5 seconds (an orphan is reaped by init).
fn gone(pid: i32) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

const SLEEPER: &str = "sleep 600 & echo $! > \"$HOME/child\"; wait";
const DEAF: &str =
    "trap '' TERM; echo $$ > \"$HOME/self\"; sleep 600 & echo $! > \"$HOME/child\"; wait";

/// The process id a fake wrote to `home/<name>`, once its whole line is there.
fn recorded(panel: &Panel, name: &str) -> Option<i32> {
    let text = fs::read_to_string(panel.path("home").join(name)).ok()?;
    text.strip_suffix('\n')?.parse().ok()
}

/// Whether the Codex status `status` of `panel` has recorded each of `names`.
/// Every process it did record must be gone.
fn all_recorded_and_gone(panel: &Panel, status: &str, names: &[&str]) -> bool {
    let mut all = true;
    for name in names {
        match recorded(panel, name) {
            Some(pid) => assert!(gone(pid), "{name} lives: {status}"),
            None => all = false,
        }
    }
    all
}

/// Probe a Codex whose status is `status` with limits of 2 seconds and more,
/// until it has recorded each of `names` within one. On a loaded machine the
/// limit can come before the fake is up: that probe proves no kill, so another
/// is made with twice the time. The processes any probe recorded must be gone,
/// and the next CLI probed all the same.
fn assert_cut_off(status: &str, names: &[&str]) {
    for seconds in [2, 4, 8, 16, 32, 64] {
        let panel = Panel::new();
        panel.codex(status, CODEX_MODELS);
        panel.warm();
        let limit = seconds.to_string();
        let started = Instant::now();
        let (code, lines, _) = panel.run(&[
            ("LARCH_IMPLEMENT_EPIC_PROBE_SECONDS", &limit),
            ("LARCH_IMPLEMENT_EPIC_GRACE_SECONDS", "0.2"),
        ]);
        let elapsed = started.elapsed();
        let all_recorded = all_recorded_and_gone(&panel, status, names);
        // Well before the sleeps end on their own.
        assert!(elapsed < Duration::from_secs(400));
        let line =
            format!("reviewer codex unavailable codex login status timed out after {seconds}s");
        assert_eq!((code, &lines[0]), (0, &line), "{status}");
        let late = lines[1..].iter().any(|line| line.contains("timed out"));
        if !all_recorded || late {
            continue;
        }
        assert_eq!(lines, with(&ALL_OK, 0, &line), "{status}");
        return;
    }
    panic!("the fakes were never up within the limit: {status}");
}

#[test]
fn a_probe_past_its_limit_is_killed_with_what_it_started() {
    // The settings of the acceptance: the Codex status is cut at 0.2 s, KILL
    // 0.2 s after TERM. A loaded host may take that long to start a fake at
    // all, so only the Codex line is exact here, and a kill is looked at only
    // when the fake has recorded a process.
    let line = "reviewer codex unavailable codex login status timed out after 0.2s";
    let cases: [(&str, &[&str]); 2] = [(SLEEPER, &["child"]), (DEAF, &["self", "child"])];
    for (status, names) in cases {
        let panel = Panel::new();
        panel.codex(status, CODEX_MODELS);
        panel.warm();
        let started = Instant::now();
        let (code, lines, _) = panel.run(&[
            ("LARCH_IMPLEMENT_EPIC_PROBE_SECONDS", "0.2"),
            ("LARCH_IMPLEMENT_EPIC_GRACE_SECONDS", "0.2"),
        ]);
        let elapsed = started.elapsed();
        all_recorded_and_gone(&panel, status, names);
        assert_eq!((code, lines[0].as_str()), (0, line), "{status}");
        assert!(elapsed < Duration::from_secs(10));
        assert_cut_off(status, names);
    }
    let panel = Panel::new();
    panel.codex(&format!("sleep 0.2; {CODEX_OK}"), CODEX_MODELS);
    let (code, lines, _) = panel.run(&[("LARCH_IMPLEMENT_EPIC_PROBE_SECONDS", "60")]);
    assert_eq!((code, lines), (0, ALL_OK.map(str::to_owned).to_vec()));
}

#[test]
fn a_probe_whose_helper_keeps_its_output_open_is_cut_off() {
    // The status exits at once, but the helper it leaves behind holds its
    // stdout: the limit covers the wait for the pipes too. The helper is
    // recorded last, once the status has answered.
    assert_cut_off(
        &format!("sleep 600 & {CODEX_OK}; echo $! > \"$HOME/child\""),
        &["child"],
    );
}

#[test]
fn read_through_a_pipe_it_ends_when_its_probes_end() {
    // assert_cmd reads stdout and stderr through pipes.
    let panel = Panel::new();
    let started = Instant::now();
    let output = panel
        .command()
        .env("LARCH_IMPLEMENT_EPIC_PROBE_SECONDS", "60")
        .output()
        .expect("piped run");
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 8);
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn with_run_each_line_is_logged_with_its_utc_time() {
    let panel = Panel::new();
    let run = panel.path("run");
    fs::create_dir_all(&run).expect("run");
    fs::write(run.join("epic"), "o/r#1\n").expect("epic");
    // #9212: a run directory with no `protocol` file is protocol 1's.
    fs::write(run.join("protocol"), "2\n").expect("protocol");
    crate::implement_epic_installation::hold_run(panel.root.path(), "o/r#1");
    let output = panel
        .command()
        .env("CLAUDE_PLUGIN_ROOT", panel.path("plugin"))
        .arg("--run")
        .arg(&run)
        .output()
        .expect("run");
    assert!(output.status.success());
    let log = fs::read_to_string(run.join("reviewers.log")).expect("reviewers.log");
    let logged: Vec<&str> = log.lines().collect();
    assert_eq!(logged.len(), ALL_OK.len());
    for (entry, line) in logged.iter().zip(ALL_OK) {
        let (time, rest) = entry
            .strip_prefix("- ")
            .and_then(|entry| entry.split_once(' '))
            .expect("- <time> <line>");
        assert_eq!(rest, line);
        assert_eq!(time.len(), "2026-12-14T00:00:00Z".len(), "{time}");
        assert!(time.ends_with('Z') && time.as_bytes()[10] == b'T', "{time}");
    }
}

fn refused(panel: &Panel, settings: &[(&str, &str)], run: Option<&Path>, needle: &str) {
    let mut command = panel.command();
    command.envs(settings.iter().copied());
    if let Some(run) = run {
        command.arg("--run").arg(run);
    }
    let output = command.output().expect("run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{needle}: {stderr}");
    assert!(output.stdout.is_empty(), "{needle}");
    assert!(
        stderr.starts_with("refused ") && stderr.contains(needle),
        "{needle}: {stderr}"
    );
    assert_eq!(panel.calls(), "", "nothing probed: {needle}");
}

#[test]
fn a_broken_table_or_setting_is_refused_with_nothing_probed() {
    let panel = Panel::new();
    let table = panel.path("reviewers.tsv");
    let header = "role\tcli\tmodel\teffort\n";
    for (text, needle) in [
        (
            "role\tcli\tmodel\n",
            "line 1: the header is not `role cli model effort`",
        ),
        (
            "# c\nrole\tcli\tmodel\teffort\nreview\tcodex\tgpt-6.3-astra\n",
            "line 3: a row needs 4 non-empty fields",
        ),
        ("vote\tcodex\tgpt-6.3-astra\thigh\n", "`vote` is no role"),
        ("review\tgemini\tgemini-9\thigh\n", "`gemini` is no CLI"),
        (
            "review\tcursor\tcomposer-2.5-fast\t-\n",
            "`composer-2.5-fast` is a dearer -fast mode",
        ),
        (
            "review\tcodex\tgpt-6.3-astra\thigh\nreview\tcodex\tgpt-6.3-astra\tlow\n",
            "line 3: review codex is pinned twice",
        ),
    ] {
        let text = if text.starts_with("role") || text.starts_with('#') {
            text.to_owned()
        } else {
            format!("{header}{text}")
        };
        fs::write(&table, text).expect("table");
        refused(
            &panel,
            &[(
                "LARCH_IMPLEMENT_EPIC_REVIEWERS",
                table.to_str().expect("path"),
            )],
            None,
            needle,
        );
    }
    // Every fault at once.
    fs::write(
        &table,
        format!("{header}vote\tgemini\tcomposer-2.5-fast\t-\n"),
    )
    .expect("table");
    refused(
        &panel,
        &[(
            "LARCH_IMPLEMENT_EPIC_REVIEWERS",
            table.to_str().expect("path"),
        )],
        None,
        "`vote` is no role (review, discuss, check); line 2: `gemini` is no CLI \
         (codex, cursor, opus, fable); line 2: `composer-2.5-fast` is a dearer -fast mode",
    );
    for value in ["0", "abc"] {
        refused(
            &panel,
            &[("LARCH_IMPLEMENT_EPIC_PROBE_SECONDS", value)],
            None,
            "LARCH_IMPLEMENT_EPIC_PROBE_SECONDS must be a number of seconds above 0",
        );
    }
    refused(
        &panel,
        &[("LARCH_IMPLEMENT_EPIC_GRACE_SECONDS", "-1")],
        None,
        "LARCH_IMPLEMENT_EPIC_GRACE_SECONDS must be a number of seconds above 0",
    );
    refused(
        &panel,
        &[],
        Some(&panel.path("home")),
        "is no run directory",
    );
    refused(
        &panel,
        &[(
            "LARCH_IMPLEMENT_EPIC_REVIEWERS",
            panel.path("missing.tsv").to_str().expect("path"),
        )],
        None,
        "missing.tsv",
    );
    // Blank keeps the shipped table.
    let (code, lines, _) = panel.run(&[("LARCH_IMPLEMENT_EPIC_REVIEWERS", " ")]);
    assert_eq!((code, lines), (0, ALL_OK.map(str::to_owned).to_vec()));
}

#[test]
fn a_cli_the_table_does_not_pin_is_unavailable_unprobed() {
    let panel = Panel::new();
    let table = panel.path("reviewers.tsv");
    fs::write(
        &table,
        "role\tcli\tmodel\teffort\nreview\tcursor\tcomposer-2.5\t-\nreview\topus\tclaude-opus-5-6\thigh\n",
    )
    .expect("table");
    let (code, lines, _) = panel.run(&[(
        "LARCH_IMPLEMENT_EPIC_REVIEWERS",
        table.to_str().expect("path"),
    )]);
    let mut expected = with(
        &ALL_OK,
        0,
        "reviewer codex unavailable reviewers.tsv pins no model for it",
    );
    expected[3] = "reviewer fable unavailable reviewers.tsv pins no model for it".to_owned();
    assert_eq!((code, lines), (0, expected));
    assert!(!panel.calls().contains("codex"));
}
