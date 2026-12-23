//! `larch audit-epic-run panel` (#9237) against fake `codex`, `cursor` and
//! `claude` programs first on `PATH`, no real one reachable, on a GitHub and
//! a GitLab run directory. `gh` and `glab` are stubs there too, and a call of
//! either fails the test that made it. A round's votes (#9239) are at the end.
#![cfg(unix)]

use larch_core::audit_epic_run::RunFacts;
use std::{
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
const CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";
const CLAUDE_SESSION: &str = "4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";
const OTHER: &str = "0199a213-81c0-7800-8aa1-000000000000";
const REVIEWERS: [&str; 4] = ["codex", "cursor", "opus", "fable"];
/// The commonest arguments: Codex's review.
const CODEX: [&str; 6] = ["--reviewer", "codex", "--role", "review", "--round", "1"];

const ONE_FINDING: &str =
    "head: @HEAD@\n## 1. bug: it stalls\nwhere: a.rs:1\nwhy: no wait\nfix: wait\nfindings: 1";
const NO_FINDING: &str = "head: @HEAD@\nresult: none\nfindings: 0";

/// Before each call's own script: the call recorded, and the answer the test
/// wrote, with the staged head in it.
const RECORD: &str = r#"
printf '%s\n' "$@" > "$HOME/argv"
[ "$name" = cursor ] || cat > "$HOME/stdin"
pwd -P > "$HOME/cwd"
answer() { sed "s|@HEAD@|$(cat .git/scratch/${stage:-review-1}/head)|" "$HOME/answer"; }
json() { printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s","usage":{"input_tokens":5,"inputTokens":9,"output_tokens":2,"outputTokens":2},"result":"%s"}\n' "$1" "$(answer | awk '{printf "%s\\n", $0}')"; }
thread() {
  while [ $# -gt 1 ]; do [ "$1" = --output-last-message ] && out="$2"; last="$2"; shift; done
  answer > "$out"
}
"#;

/// A sandbox: fake CLIs in `bin`, a private `home`, a larch checkout that is
/// the installed plugin, and one run directory.
struct World {
    root: TempDir,
    /// The checkout's `HEAD`, the snapshot.
    head: String,
}

impl World {
    /// Every CLI installed, logged in, its pins listed, and answering with
    /// `ONE_FINDING`, on a run of an epic on `forge`.
    fn on(forge: &str) -> Self {
        let root = TempDir::new().expect("sandbox");
        for dir in ["bin", "home", "tmp", "cwd", "run", "larch"] {
            fs::create_dir_all(root.path().join(dir)).expect("sandbox dir");
        }
        let mut world = Self {
            root,
            head: String::new(),
        };
        world.write("larch/crates/larch-core/Cargo.toml", "[package]\n");
        world.write("larch/skills/implement-epic/SKILL.md", "the skill\n");
        world.write("larch/docs/implement-epic.md", "the document\n");
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["add", "-A"]);
        world.git(&["commit", "-qm", "first"]);
        world.head = world.git(&["rev-parse", "HEAD"]);

        let (epic, host, url) = match forge {
            "github" => (
                "acme/widgets#12",
                "github.com",
                "https://github.com/acme/widgets/issues/12",
            ),
            _ => (
                "acme/tools&7",
                "gitlab.example.com",
                "https://gitlab.example.com/groups/acme/tools/-/epics/7",
            ),
        };
        let run = format!(
            "audit\t20261213T101500Z-9f3a\nepic\t{epic}\nforge\t{forge}\nhost\t{host}\nstate\topen\nurl\t{url}\ntitle\tAn epic\nstarted\t2026-12-13T10:15:00Z\nlarch\t58.2.0\ndry-run\tno\ndestination\tnone\ndestination-key\t[larch-epics] epic_repo\n"
        );
        RunFacts::parse(&run).expect("a run.tsv `start` could write");
        world.write("run/run.tsv", &run);
        world.write("run/proposal.md", "the proposal\n");
        world.write("run/decisions.md", "None.\n");
        world.write("run/figures.md", "the figures\n");

        world.fake(
            "codex",
            r#""login status") echo 'Logged in using ChatGPT';;
"debug models") echo '{"models":[{"slug":"gpt-6.3-astra"}]}';;"#,
        );
        world.fake(
            "cursor",
            &format!(
                r#""agent status") echo 'Logged in as fixture';;
"agent models") echo 'composer-2.5 - Composer 2.5';;
"agent create-chat") echo {CHAT};;"#
            ),
        );
        world.fake(
            "claude",
            r#""auth status") echo '{"loggedIn": true, "authMethod": "claude.ai"}';;"#,
        );
        for forge_cli in ["gh", "glab"] {
            let calls = world.path("forge-calls");
            world.program(
                forge_cli,
                &format!(
                    "#!/bin/sh\necho \"{forge_cli} $*\" >> '{}'\nexit 1\n",
                    calls.display()
                ),
            );
        }
        world.call("codex", &codex_answers(THREAD));
        world.call("cursor", &format!("json {CHAT}"));
        world.call("claude", &format!("json {CLAUDE_SESSION}"));
        world.answer(ONE_FINDING);
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("file");
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn has(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.path("larch"))
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        text(&output.stdout).trim().to_owned()
    }

    /// A fake CLI: `probes` are its branches on its first two arguments, and
    /// any other call runs `home/<name>.sh`. Every call is a line of
    /// `home/calls`.
    fn fake(&self, name: &str, probes: &str) {
        let body = format!(
            "#!/bin/sh\nname={name}\necho \"{name} $1 $2\" >> \"$HOME/calls\"\ncase \"$1 $2\" in\n{probes}\n*) . \"$HOME/{name}.sh\";;\nesac\n"
        );
        self.program(name, &body);
    }

    /// An executable of `bin`, which is first on `PATH`.
    fn program(&self, name: &str, body: &str) {
        self.write(&format!("bin/{name}"), body);
        fs::set_permissions(
            self.path("bin").join(name),
            fs::Permissions::from_mode(0o755),
        )
        .expect("fake mode");
    }

    /// What the fake `name` does when it is called for a review.
    fn call(&self, name: &str, script: &str) {
        self.write(&format!("home/{name}.sh"), &format!("{RECORD}{script}\n"));
    }

    /// The answer's body, between the markers and after some prose.
    fn answer(&self, body: &str) {
        self.write(
            "home/answer",
            &format!("I read it.\n<<<AUDIT-EPIC-RUN-ANSWER\n{body}\nAUDIT-EPIC-RUN-ANSWER>>>\n"),
        );
    }

    fn command(&self, args: &[&str], settings: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
        command
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.path("tmp"))
            .env("CLAUDE_PLUGIN_ROOT", self.path("larch"))
            .env("CURSOR_API_KEY", "fixture-cursor-credential")
            .env("LARCH_EXTERNAL_AUTH_RETRIES", "1")
            .env("LARCH_IMPLEMENT_EPIC_GRACE_SECONDS", "0.2")
            .envs(settings.iter().copied())
            .current_dir(self.path("cwd"))
            .args(["audit-epic-run", "panel", "--run"])
            .arg(self.path("run"))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// The exit code, standard output and standard error of one call.
    fn run(&self, args: &[&str], settings: &[(&str, &str)]) -> (i32, String, String) {
        ended(&self.command(args, settings).output().expect("run panel"))
    }

    fn review(&self, reviewer: &str) -> (i32, String, String) {
        self.run(
            &["--reviewer", reviewer, "--role", "review", "--round", "1"],
            &[],
        )
    }

    /// `reviewer`'s review must be written.
    fn wrote(&self, reviewer: &str) {
        let file = self.path("run").join(format!("review-{reviewer}.md"));
        assert_eq!(
            self.review(reviewer),
            (0, format!("wrote {}\n", file.display()), String::new())
        );
    }

    /// `reviewer`'s review must fail for a reason that holds `why`, and leave
    /// that reason as the last of `lines` lines of its `review-1.failed`.
    fn fails(&self, reviewer: &str, why: &str, lines: usize) {
        self.failed(&self.review(reviewer), reviewer, why, lines);
    }

    fn failed(&self, ended: &(i32, String, String), reviewer: &str, why: &str, lines: usize) {
        let (code, stdout, _) = ended;
        assert_eq!(*code, 2, "{why}: {ended:?}");
        let said = stdout
            .strip_prefix("failed ")
            .unwrap_or_else(|| panic!("{why}: {ended:?}"));
        assert!(said.contains(why), "{said:?} lacks {why:?}");
        let failed = self.read(&format!("run/panel/{reviewer}/review-1.failed"));
        assert_eq!(failed.lines().count(), lines, "{failed}");
        assert_eq!(failed.lines().last(), Some(said.trim_end()));
        assert!(!self.has(&format!("run/review-{reviewer}.md")));
    }

    /// The calls every fake got, by their first two arguments.
    fn calls(&self) -> String {
        fs::read_to_string(self.path("home/calls")).unwrap_or_default()
    }

    fn argv(&self) -> Vec<String> {
        self.read("home/argv").lines().map(str::to_owned).collect()
    }

    fn clone_of(&self, reviewer: &str) -> PathBuf {
        self.path("run/panel")
            .join(reviewer)
            .join("clone")
            .canonicalize()
            .expect("clone")
    }

    fn clone_head(&self, reviewer: &str) -> String {
        let clone = self.clone_of(reviewer);
        self.git(&["-C", clone.to_str().expect("path"), "rev-parse", "HEAD"])
    }

    /// The one-line prompt a review of `reviewer` gets.
    fn prompt(&self, reviewer: &str) -> String {
        let clone = self.clone_of(reviewer);
        let clone = clone.display();
        let stage = format!("{clone}/.git/scratch/review-1");
        format!(
            "Read {stage}/brief.md first, and do what it says. What it names is in {stage}/, beside it, and the code is the clone, {clone}: read only those, write no file, run no forge CLI, and give your answer between the markers the brief gives."
        )
    }

    fn whole_finding(&self) -> String {
        format!(
            "head: {}\n## 1. bug: it stalls\nwhere: a.rs:1\nwhy: no wait\nfix: wait\n",
            self.head
        )
    }
}

impl Drop for World {
    /// No command of the panel's may call a forge.
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let calls = fs::read_to_string(self.path("forge-calls")).unwrap_or_default();
            assert_eq!(calls, "", "a forge CLI was called");
        }
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn ended(output: &Output) -> (i32, String, String) {
    (
        output.status.code().unwrap_or(-1),
        text(&output.stdout),
        text(&output.stderr),
    )
}

/// A Codex that answers on `thread`.
fn codex_answers(thread: &str) -> String {
    format!(
        r#"thread "$@"
echo '{{"type":"thread.started","thread_id":"{thread}"}}'
echo '{{"type":"turn.completed","usage":{{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}}}'"#
    )
}

/// A Codex that says `message` on standard error and exits 1.
fn codex_dies(message: &str) -> String {
    format!("echo '{message}' >&2\nexit 1")
}

/// Whether the process whose id is in `file` runs, given time to be reaped.
fn lives(file: &Path) -> bool {
    let pid = fs::read_to_string(file).expect("pid");
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        let status = Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .expect("kill -0");
        if !status.success() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[test]
fn a_codex_review_is_staged_called_kept_and_written_once() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.wrote("codex");
        assert_eq!(world.read("run/review-codex.md"), world.whole_finding());
        assert_eq!(
            world.read("run/panel/snapshot"),
            format!("snapshot commit {} checkout\n", world.head)
        );
        assert_eq!(world.clone_head("codex"), world.head);
        assert_eq!(world.read("run/panel/session-codex"), format!("{THREAD}\n"));

        let clone = world.clone_of("codex");
        let argv = world.argv();
        assert_eq!(argv[..3], ["exec", "--sandbox", "read-only"], "{argv:?}");
        for pair in [
            ["-C", clone.to_str().expect("path")],
            ["-m", "gpt-6.3-astra"],
        ] {
            assert!(argv.windows(2).any(|two| two == pair), "{pair:?}: {argv:?}");
        }
        assert!(
            argv.iter()
                .any(|word| word.contains("reasoning_effort") && word.contains("high")),
            "{argv:?}"
        );
        assert_eq!(world.read("home/cwd").trim(), clone.to_str().expect("path"));
        assert_eq!(world.read("home/stdin").trim_end(), world.prompt("codex"));

        let stage = "run/panel/codex/clone/.git/scratch/review-1";
        let staged = |name: &str| world.read(&format!("{stage}/{name}"));
        assert!(staged("brief.md").contains("<<<AUDIT-EPIC-RUN-ANSWER"));
        assert_eq!(staged("head"), format!("{}\n", world.head));
        assert_eq!(staged("proposal.md"), "the proposal\n");
        assert_eq!(staged("figures.md"), "the figures\n");
        assert_eq!(staged("decisions.md"), "None.\n");
        assert_eq!(fs::read_dir(world.path(stage)).expect("stage").count(), 5);

        let usage = world.read("run/panel/codex/usage.tsv");
        let row: Vec<&str> = usage.lines().nth(1).expect("row").split('\t').collect();
        assert_eq!(
            row[..9],
            ["review", "1", "gpt-6.3-astra", "6", "4", "0", "0", "3", "0"]
        );
        assert_eq!(row[12..], ["answered", "subscription"]);

        // The first answer wins, and no CLI is asked again.
        let calls = world.calls();
        let kept = format!("kept {}\n", world.path("run/review-codex.md").display());
        assert_eq!(world.review("codex"), (0, kept, String::new()));
        assert_eq!(world.calls(), calls);
    }
}

#[test]
fn a_cursor_review_with_no_finding_is_the_head_line_alone() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.answer(NO_FINDING);
        world.wrote("cursor");
        assert_eq!(
            world.read("run/review-cursor.md"),
            format!("head: {}\n", world.head)
        );
        assert_eq!(world.read("run/panel/session-cursor"), format!("{CHAT}\n"));
        let argv = world.argv();
        for pair in [
            ["--resume", CHAT],
            ["--mode", "ask"],
            ["--model", "composer-2.5"],
        ] {
            assert!(argv.windows(2).any(|two| two == pair), "{pair:?}: {argv:?}");
        }
        assert!(argv.contains(&world.prompt("cursor")), "{argv:?}");
    }
}

#[test]
fn opus_and_fable_are_claude_with_read_only_tools_and_their_own_pins() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        for (reviewer, model) in [("opus", "claude-opus-5-6"), ("fable", "claude-fable-5-2")] {
            world.wrote(reviewer);
            assert_eq!(
                world.read(&format!("run/review-{reviewer}.md")),
                world.whole_finding()
            );
            assert_eq!(
                world.read(&format!("run/panel/session-{reviewer}")),
                format!("{CLAUDE_SESSION}\n")
            );
            let clone = world.clone_of(reviewer).display().to_string();
            assert_eq!(
                world.argv(),
                [
                    "-p",
                    "--output-format",
                    "json",
                    "--model",
                    model,
                    "--effort",
                    "high",
                    "--restricted",
                    "--strict-mcp-config",
                    "--tools",
                    "Read,Grep,Glob",
                    "--permission-mode",
                    "dontAsk",
                    "--add-dir",
                    &clone,
                ]
            );
            assert_eq!(world.read("home/stdin").trim_end(), world.prompt(reviewer));
        }
    }
}

#[test]
fn four_first_calls_at_once_share_one_snapshot() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        let calls = REVIEWERS.map(|reviewer| {
            world
                .command(
                    &["--reviewer", reviewer, "--role", "review", "--round", "1"],
                    &[],
                )
                .spawn()
                .expect("start a review")
        });
        for (reviewer, call) in REVIEWERS.into_iter().zip(calls) {
            let output = ended(&call.wait_with_output().expect("review"));
            assert_eq!(output.0, 0, "{reviewer}: {output:?}");
        }
        assert_eq!(
            world.read("run/panel/snapshot"),
            format!("snapshot commit {} checkout\n", world.head)
        );
        for reviewer in REVIEWERS {
            assert_eq!(world.clone_head(reviewer), world.head, "{reviewer}");
            assert_eq!(
                world.read(&format!("run/review-{reviewer}.md")),
                world.whole_finding()
            );
        }
    }
}

#[test]
fn with_no_source_commit_the_review_says_the_rust_was_not_read() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        // An installed plugin: its text, no git and no Rust.
        for (name, text) in [
            (
                "installed/.claude-plugin/plugin.json",
                "{\"version\": \"58.2.0\"}\n",
            ),
            ("installed/skills/implement-epic/SKILL.md", "the skill\n"),
            ("installed/docs/implement-epic.md", "the document\n"),
        ] {
            world.write(name, text);
        }
        let root = world.path("installed").display().to_string();
        let (code, stdout, stderr) = world.run(&CODEX, &[("CLAUDE_PLUGIN_ROOT", &root)]);
        assert_eq!(code, 0, "{stdout}{stderr}");
        let snapshot = world.read("run/panel/snapshot");
        assert!(
            snapshot.starts_with("snapshot shipped ") && snapshot.contains("no source commit"),
            "{snapshot}"
        );
        let head = world.read("run/panel/codex/clone/.git/scratch/review-1/head");
        assert!(head.starts_with("shipped:"), "{head}");
        let review = world.read("run/review-codex.md");
        assert_eq!(
            review.lines().take(3).collect::<Vec<_>>(),
            [
                &*format!("head: {}", head.trim_end()),
                "read: the shipped skill text; the Rust was not read",
                "## 1. bug: it stalls",
            ]
        );
    }
}

#[test]
fn every_failure_of_the_call_is_said_and_leaves_no_review() {
    for forge in ["github", "gitlab"] {
        for (script, why) in [
            (codex_dies("Not logged in"), "not logged in (codex)"),
            (codex_dies("429 Too Many Requests"), "rate-limited (codex)"),
            (codex_dies("the model is overloaded"), "capacity (codex)"),
            (codex_dies("no such model"), "exit 1: no such model"),
            // An answer on no thread: nothing to resume.
            (r#"thread "$@""#.to_owned(), "no-session (codex)"),
        ] {
            let world = World::on(forge);
            world.call("codex", &script);
            world.fails("codex", why, 1);
            assert!(!world.has("run/panel/session-codex"), "{why}");
            assert!(world.has("run/panel/codex/call.stderr"), "{why}");
        }
        // A resume that answers from another thread.
        let world = World::on(forge);
        world.write("run/panel/session-codex", &format!("{THREAD}\n"));
        world.call("codex", &codex_answers(OTHER));
        world.fails("codex", "other-session (codex)", 1);
        assert_eq!(world.read("run/panel/session-codex"), format!("{THREAD}\n"));
    }
}

#[test]
fn every_break_of_the_answers_form_is_a_failure() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        let bodies = [
            ("", "an empty answer"),
            ("## 1. bug: x\nfindings: 1", "no head line"),
            (
                "head: 7654321\nresult: none\nfindings: 0",
                "is not the staged one",
            ),
            ("head: @HEAD@\n## 1. bug: x", "no counts line"),
            (
                "head: @HEAD@\n## 1. bug: x\nfindings: 2",
                "says 2 findings, the headings 1",
            ),
            ("head: @HEAD@\n## 2. bug: x\nfindings: 1", "out of turn"),
            (
                "head: @HEAD@\n## 1. bug | cost: x\nfindings: 1",
                "of no one kind",
            ),
            (
                "head: @HEAD@\n## 1. bug: x\nresult: none\nfindings: 1",
                "beside a finding",
            ),
        ];
        for (index, (body, why)) in bodies.into_iter().enumerate() {
            world.answer(body);
            world.fails("codex", why, index + 1);
        }
        world.write("home/answer", "I have no findings.\n");
        world.fails("codex", "no markers", bodies.len() + 1);
    }
}

#[test]
fn a_malformed_answers_retry_resumes_the_session() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.answer("head: @HEAD@\n## 1. bug: it stalls");
        world.fails("codex", "malformed answer: no counts line", 1);
        assert_eq!(world.read("run/panel/session-codex"), format!("{THREAD}\n"));
        let calls = world.calls();
        world.answer(ONE_FINDING);
        world.wrote("codex");
        let argv = world.argv();
        assert!(argv.iter().any(|word| word == "resume"), "{argv:?}");
        assert!(argv.iter().any(|word| word == THREAD), "{argv:?}");
        // One call more, and no second probe.
        assert_eq!(world.calls().lines().count(), calls.lines().count() + 1);
        // What both attempts' calls printed is there to read.
        for (file, says, lacks) in [
            ("attempt-1/answer.md", "it stalls", "findings: 1"),
            ("answer.md", "findings: 1", "no such text"),
        ] {
            let text = world.read(&format!("run/panel/codex/{file}"));
            assert!(text.contains(says) && !text.contains(lacks), "{file}: {text}");
        }
        for file in ["call.stdout", "call.stderr", "last-message.txt"] {
            for attempt in ["", "attempt-1/"] {
                let file = format!("run/panel/codex/{attempt}{file}");
                assert!(world.has(&file), "{file}");
            }
        }
        assert!(!world.has("run/panel/codex/attempt-2"));
    }
}

#[test]
fn a_lost_sessions_retry_starts_a_new_one() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.write("run/panel/session-opus", &format!("{OTHER}\n"));
        world.call(
            "claude",
            "echo \"No conversation found with session ID: x\" >&2\nexit 1",
        );
        world.fails("opus", "session-lost (opus)", 1);
        assert!(!world.has("run/panel/session-opus"));
        world.call("claude", &format!("json {CLAUDE_SESSION}"));
        world.wrote("opus");
        assert!(!world.argv().contains(&"--resume".to_owned()));
        assert_eq!(
            world.read("run/panel/session-opus"),
            format!("{CLAUDE_SESSION}\n")
        );
    }
}

#[test]
fn a_timeout_kills_the_cli_and_its_child_and_names_the_setting() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.call(
            "codex",
            "trap '' TERM\nsh -c 'trap \"\" TERM; sleep 60' &\necho $! > \"$HOME/child\"\necho $$ > \"$HOME/parent\"\nsleep 60",
        );
        let started = Instant::now();
        let ended = world.run(&CODEX, &[("LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS", "3")]);
        assert!(started.elapsed() < Duration::from_secs(40));
        world.failed(
            &ended,
            "codex",
            "timed out after 3s (LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS)",
            1,
        );
        for name in ["home/parent", "home/child"] {
            assert!(!lives(&world.path(name)), "{name} lives");
        }
        assert!(!world.has("run/panel/session-codex"));
    }
}

#[test]
fn a_stopped_call_is_a_failure_and_kills_its_cli() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.call("codex", "echo $$ > \"$HOME/parent\"\nsleep 60");
        let call = world.command(&CODEX, &[]).spawn().expect("start a review");
        let started = Instant::now();
        let parent = world.path("home/parent");
        while fs::read_to_string(&parent).map_or(true, |pid| pid.trim().is_empty()) {
            assert!(started.elapsed() < Duration::from_secs(60), "never called");
            std::thread::sleep(Duration::from_millis(20));
        }
        let status = Command::new("/bin/kill")
            .args(["-TERM", &call.id().to_string()])
            .status()
            .expect("kill");
        assert!(status.success());
        let ended = ended(&call.wait_with_output().expect("review"));
        world.failed(&ended, "codex", "stopped (codex)", 1);
        assert!(!lives(&parent), "the CLI lives");
    }
}

#[test]
fn a_reviewer_the_probe_finds_down_is_out_after_two_calls() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.fake(
            "codex",
            "\"login status\") echo 'Not logged in' >&2; exit 1;;",
        );
        for lines in [1, 2] {
            world.fails(
                "codex",
                "unavailable not logged in (codex login status): Not logged in",
                lines,
            );
        }
        assert_eq!(world.calls(), "codex login status\n".repeat(2));
        assert!(!world.has("run/panel/snapshot"));
    }
}

#[test]
fn the_probe_asks_for_the_reviews_model_alone() {
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        world.write(
            "pins.tsv",
            "role\tcli\tmodel\teffort\nreview\tcodex\tgpt-6.3-astra\thigh\ndiscuss\tcodex\tgpt-0-unlisted\thigh\ncheck\tcodex\tgpt-0-unlisted\thigh\n",
        );
        let pins = world.path("pins.tsv").display().to_string();
        let ended = world.run(&CODEX, &[("LARCH_IMPLEMENT_EPIC_REVIEWERS", &pins)]);
        assert_eq!(ended.0, 0, "{ended:?}");
        assert_eq!(world.read("run/review-codex.md"), world.whole_finding());
    }
}

#[test]
fn a_symlinked_directory_of_the_panel_is_refused_and_not_followed() {
    for forge in ["github", "gitlab"] {
        for link in ["run/panel", "run/panel/codex"] {
            let world = World::on(forge);
            let kept = ["source/kept", "shipped/kept", "clone/kept", "kept"];
            for name in kept {
                world.write(&format!("outside/{name}"), "kept\n");
            }
            let path = world.path(link);
            fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            symlink(world.path("outside"), &path).expect("symlink");
            let (code, stdout, stderr) = world.run(&CODEX, &[]);
            assert_eq!((code, stdout.as_str()), (1, ""), "{link}: {stderr}");
            assert!(
                stderr.starts_with("refused ") && stderr.contains("is a symlink"),
                "{link}: {stderr}"
            );
            for name in kept {
                assert_eq!(world.read(&format!("outside/{name}")), "kept\n", "{link}");
            }
            let outside = fs::read_dir(world.path("outside")).expect("outside");
            assert_eq!(outside.count(), kept.len(), "{link}");
            assert_eq!(world.calls(), "", "{link}");
        }
    }
}

/// Every refusal comes before any CLI is called.
#[test]
fn every_refusal_is_said_with_no_cli_called() {
    let refused = |world: &World, args: &[&str], settings: &[(&str, &str)], why: &str| {
        let (code, stdout, stderr) = world.run(args, settings);
        assert_eq!((code, stdout.as_str()), (1, ""), "{why}: {stderr}");
        assert!(
            stderr.starts_with("refused ") && stderr.contains(why),
            "{stderr:?} lacks {why:?}"
        );
        assert_eq!(world.calls(), "", "{why}");
        assert!(!world.has("run/panel"), "{why}");
    };
    for forge in ["github", "gitlab"] {
        let world = World::on(forge);
        for (args, why) in [
            (["gemini", "review", "1"], "`gemini` is no reviewer"),
            (["codex", "check", "1"], "`check` is no role"),
            (["codex", "review", "2"], "a review's round is always 1"),
            (["codex", "review", "-1"], "`-1`: a review's round is always 1"),
        ] {
            let [reviewer, role, round] = args;
            refused(
                &world,
                &["--reviewer", reviewer, "--role", role, "--round", round],
                &[],
                why,
            );
        }
        refused(&world, &CODEX[..4], &[], "round");
        for seconds in ["0", "soon"] {
            refused(
                &world,
                &CODEX,
                &[("LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS", seconds)],
                "LARCH_AUDIT_EPIC_RUN_REVIEW_SECONDS must be a number of seconds above 0",
            );
        }

        let pins = world.path("pins.tsv").display().to_string();
        let table = [("LARCH_IMPLEMENT_EPIC_REVIEWERS", pins.as_str())];
        let cursor = ["--reviewer", "cursor", "--role", "review", "--round", "1"];
        let header = "role\tcli\tmodel\teffort\n";
        for (rows, args, why) in [
            ("review\tcodex\nreview\n", &CODEX, "; line 3: "),
            ("review\tcodex\tgpt-6.3-astra-fast\thigh\n", &CODEX, "-fast"),
            (
                "review\tcursor\tcomposer-2.5\t-\n",
                &CODEX,
                "pins no model for review codex",
            ),
            (
                "review\tcursor\tcomposer-2.5\thigh\n",
                &cursor,
                "Cursor's models take none",
            ),
        ] {
            world.write("pins.tsv", &format!("{header}{rows}"));
            refused(&world, args, &table, why);
        }

        for name in ["proposal.md", "decisions.md"] {
            let world = World::on(forge);
            world.write(&format!("run/{name}"), "\n");
            refused(&world, &CODEX, &[], name);
            fs::remove_file(world.path("run").join(name)).expect("remove");
            refused(&world, &CODEX, &[], name);
        }
        fs::remove_file(world.path("run/run.tsv")).expect("remove");
        refused(
            &world,
            &CODEX,
            &[],
            "has no run.tsv: run larch audit-epic-run start first",
        );
    }
}

const LIST: &str = "## 1. Cut the poll\nfrom: codex-1\nprior: none\nform a: wait\n\n## 2. Drain\nfrom: opus-1\nprior: none\nform a: drain\nform b (codex, round 1): 180k\n";
const VOTE_THREAD: &str = "# Round 2 of the vote\n\n## 2. Drain\nprior: none\nform a: drain\nform b (codex, round 1): 180k\nballots in round 1:\n- codex: amend: late\n  fix: 180k\n";
const BALLOT: &str = "head: @HEAD@\n## 2. for b: it holds\nfor: 1   against: 0   amend: 0";

impl World {
    /// A run whose vote is in round 2, every CLI answering with `BALLOT`.
    fn voting(forge: &str) -> Self {
        let world = Self::on(forge);
        world.write("run/list.md", LIST);
        world.write("run/thread-2.md", VOTE_THREAD);
        for (name, script) in [
            ("codex", codex_answers(THREAD)),
            ("cursor", format!("json {CHAT}")),
            ("claude", format!("json {CLAUDE_SESSION}")),
        ] {
            world.call(name, &format!("stage=vote-2\n{script}"));
        }
        world.answer(BALLOT);
        world
    }

    fn vote(&self, reviewer: &str, settings: &[(&str, &str)]) -> (i32, String, String) {
        self.run(
            &["--reviewer", reviewer, "--role", "vote", "--round", "2"],
            settings,
        )
    }

    /// `reviewer`'s vote must be written, with the whole head and no counts.
    fn voted(&self, reviewer: &str) {
        let file = self.path("run").join(format!("vote-2-{reviewer}.md"));
        assert_eq!(
            self.vote(reviewer, &[]),
            (0, format!("wrote {}\n", file.display()), String::new())
        );
        assert_eq!(
            self.read(&format!("run/vote-2-{reviewer}.md")),
            format!("head: {}\n## 2. for b: it holds\n", self.head)
        );
    }

    /// `reviewer`'s vote must fail for `why`, the last of `lines` lines of its
    /// `vote-2.failed`.
    fn vote_failed(&self, ended: &(i32, String, String), why: &str, lines: usize) {
        assert_eq!(
            *ended,
            (2, format!("failed {why}\n"), String::new()),
            "{why}"
        );
        let failed = self.read("run/panel/codex/vote-2.failed");
        assert_eq!(failed.lines().count(), lines, "{failed}");
        assert_eq!(failed.lines().last(), Some(why));
        assert!(!self.has("run/vote-2-codex.md"));
    }
}

#[test]
fn a_vote_resumes_the_session_its_review_kept() {
    for forge in ["github", "gitlab"] {
        let world = World::voting(forge);
        for (reviewer, session, resumes) in [
            ("codex", THREAD, ["resume", THREAD]),
            ("cursor", CHAT, ["--resume", CHAT]),
            ("opus", CLAUDE_SESSION, ["--resume", CLAUDE_SESSION]),
            ("fable", CLAUDE_SESSION, ["--resume", CLAUDE_SESSION]),
        ] {
            let kept = format!("run/panel/session-{reviewer}");
            world.write(&kept, &format!("{session}\n"));
            world.voted(reviewer);
            assert_eq!(world.read(&kept), format!("{session}\n"));
            let argv = world.argv();
            for word in resumes {
                assert!(argv.iter().any(|given| given == word), "{word}: {argv:?}");
            }
            if reviewer == "cursor" {
                assert!(
                    argv.windows(2).any(|two| two == ["--mode", "ask"]),
                    "{argv:?}"
                );
            }
            let stage = format!("run/panel/{reviewer}/clone/.git/scratch/vote-2");
            let staged = |name: &str| world.read(&format!("{stage}/{name}"));
            assert!(staged("brief.md").contains("## How you vote"));
            assert_eq!(staged("head"), format!("{}\n", world.head));
            assert_eq!(staged("list.md"), LIST);
            assert_eq!(staged("thread.md"), VOTE_THREAD);
            let usage = world.read(&format!("run/panel/{reviewer}/usage.tsv"));
            let row: Vec<&str> = usage.lines().nth(1).expect("row").split('\t').collect();
            assert_eq!(row[..2], ["vote", "2"]);
        }
        // Each session had been probed at its review, and the first answer wins.
        let calls = world.calls();
        assert_eq!(calls.lines().count(), 4, "{calls}");
        let kept = format!("kept {}\n", world.path("run/vote-2-codex.md").display());
        assert_eq!(world.vote("codex", &[]), (0, kept, String::new()));
        assert_eq!(world.calls(), calls);
    }
}

#[test]
fn a_vote_uses_the_discuss_pins_and_starts_a_session_where_none_was_kept() {
    for forge in ["github", "gitlab"] {
        let world = World::voting(forge);
        // The review's model is one no CLI lists.
        let pins = include_str!("../../../skills/implement-epic/reviewers.tsv")
            .replace("review\tcodex\tgpt-6.3-astra", "review\tcodex\tgpt-0");
        world.write("pins.tsv", &pins);
        let file = world.path("pins.tsv").display().to_string();
        let ended = world.vote("codex", &[("LARCH_IMPLEMENT_EPIC_REVIEWERS", &file)]);
        assert_eq!(ended.0, 0, "{ended:?}");
        let argv = world.argv();
        assert!(argv.iter().any(|word| word == "gpt-6.3-astra"), "{argv:?}");
        assert!(!argv.iter().any(|word| word == "resume"), "{argv:?}");
        assert_eq!(world.read("run/panel/session-codex"), format!("{THREAD}\n"));
    }
}

#[test]
fn a_votes_failures_are_said_and_its_own_setting_named() {
    for forge in ["github", "gitlab"] {
        let world = World::voting(forge);
        world.write("run/panel/session-codex", &format!("{THREAD}\n"));
        world.answer("head: @HEAD@\n## 2. for b: it holds\nfor: 2   against: 0   amend: 0");
        world.vote_failed(
            &world.vote("codex", &[]),
            "malformed answer: the counts say 2 for, 0 against and 0 amend, the ballots 1, 0 and 0",
            1,
        );
        world.answer("head: @HEAD@\n## 1. against: no\nfor: 0   against: 1   amend: 0");
        world.vote_failed(
            &world.vote("codex", &[]),
            "malformed answer: a ballot for item 1, which the thread has not; no ballot for item 2",
            2,
        );
        world.call("codex", "sleep 60");
        world.vote_failed(
            &world.vote("codex", &[("LARCH_AUDIT_EPIC_RUN_VOTE_SECONDS", "2")]),
            "timed out after 2s (LARCH_AUDIT_EPIC_RUN_VOTE_SECONDS)",
            3,
        );
    }
}

#[test]
fn a_vote_is_refused_with_no_thread_or_no_list() {
    for forge in ["github", "gitlab"] {
        let world = World::voting(forge);
        let refused = |round: &str, why: &str| {
            let (code, stdout, stderr) = world.run(
                &["--reviewer", "codex", "--role", "vote", "--round", round],
                &[],
            );
            assert_eq!((code, stdout.as_str()), (1, ""), "{stderr}");
            assert!(stderr.starts_with("refused "), "{stderr}");
            assert!(stderr.contains(why), "{stderr:?} lacks {why:?}");
        };
        refused("0", "--round `0` is no whole number above 0");
        refused("-1", "--round `-1` is no whole number above 0");
        refused("3", "run/thread-3.md, or it is empty");
        fs::remove_file(world.path("run/list.md")).expect("list");
        refused("2", "run/list.md, or it is empty");
        assert_eq!(world.calls(), "");
    }
}
