//! Fake `codex`, `cursor` and `claude` programs for `audit-epic-run panel`,
//! shared by its own tests and the whole-audit ones, with stubs of `gh` and
//! `glab` that record each call and fail it.

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

/// The session a fake Codex starts by default.
pub const CODEX_THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
/// The chat a fake Cursor creates.
pub const CURSOR_CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";
/// The session a fake Claude starts by default.
pub const CLAUDE_SESSION: &str = "4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b";

/// Before each call's own script: the call recorded, whole as the last one
/// and by its reviewer, task and attempt, and its answer chosen: the one kept
/// for this attempt, else for this task, else `home/answer`, with the staged
/// head in it. Four calls may run at once, so none reads back a file that
/// another may write.
const RECORD: &str = r#"
printf '%s\n' "$@" > "$HOME/argv"
if [ "$name" = cursor ]; then prompt="$*"; else prompt=$(cat); printf '%s\n' "$prompt" > "$HOME/stdin"; fi
pwd -P > "$HOME/cwd"
task=$(printf '%s\n' "$prompt" | sed -n 's|.*/\.git/scratch/\([a-z]*-[0-9]*\)/brief\.md.*|\1|p' | head -n 1)
reviewer=$name
if [ "$name" = claude ]; then
  case " $* " in *" claude-fable"*) reviewer=fable;; *) reviewer=opus;; esac
fi
attempt=1
while [ -e "$HOME/log/$reviewer-$task-$attempt.argv" ]; do attempt=$((attempt + 1)); done
mkdir -p "$HOME/log"
printf '%s\n' "$@" > "$HOME/log/$reviewer-$task-$attempt.argv"
{ pwd -P; git rev-parse HEAD; } > "$HOME/log/$reviewer-$task-$attempt.tree"
answer() {
  from="$HOME/answer"
  for kept in "$reviewer-$task" "$reviewer-$task-$attempt"; do
    [ -e "$HOME/answers/$kept" ] && from="$HOME/answers/$kept"
  done
  sed "s|@HEAD@|$(cat ".git/scratch/$task/head")|" "$from"
}
json() { printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s","usage":{"input_tokens":5,"inputTokens":9,"output_tokens":2,"outputTokens":2},"result":"%s"}\n' "$1" "$(answer | awk '{printf "%s\\n", $0}')"; }
thread() {
  while [ $# -gt 1 ]; do [ "$1" = --output-last-message ] && out="$2"; last="$2"; shift; done
  answer > "$out"
}
"#;

/// The fakes, in `<root>/bin`, with `<root>/home` as their `HOME`.
pub struct AuditPanelClis {
    root: PathBuf,
}

impl AuditPanelClis {
    /// Every CLI installed, logged in, its pins listed, and answering on its
    /// default session with what [`Self::answer`] or [`Self::answer_to`] gave.
    ///
    /// # Panics
    /// When a file can't be written.
    #[must_use]
    pub fn install(root: &Path) -> Self {
        let clis = Self {
            root: root.to_path_buf(),
        };
        clis.fake(
            "codex",
            r#""login status") echo 'Logged in using ChatGPT';;
"debug models") echo '{"models":[{"slug":"gpt-6.3-astra"}]}';;"#,
        );
        clis.fake(
            "cursor",
            &format!(
                r#""agent status") echo 'Logged in as fixture';;
"agent models") echo 'composer-2.5 - Composer 2.5';;
"agent create-chat") echo {CURSOR_CHAT};;"#
            ),
        );
        clis.fake(
            "claude",
            r#""auth status") echo '{"loggedIn": true, "authMethod": "claude.ai"}';;"#,
        );
        for forge_cli in ["gh", "glab"] {
            let calls = clis.root.join("forge-calls");
            clis.program(
                forge_cli,
                &format!(
                    "#!/bin/sh\necho \"{forge_cli} $*\" >> '{}'\nexit 1\n",
                    calls.display()
                ),
            );
        }
        clis.script("codex", &codex_answers(CODEX_THREAD));
        clis.script("cursor", &format!("json {CURSOR_CHAT}"));
        clis.script("claude", &format!("json {CLAUDE_SESSION}"));
        clis
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("file");
    }

    /// A fake CLI: `probes` are its branches on its first two arguments, and
    /// any other call runs `home/<name>.sh`. Every call is a line of
    /// `home/calls`.
    pub fn fake(&self, name: &str, probes: &str) {
        let body = format!(
            "#!/bin/sh\nname={name}\necho \"{name} $1 $2\" >> \"$HOME/calls\"\ncase \"$1 $2\" in\n{probes}\n*) . \"$HOME/{name}.sh\";;\nesac\n"
        );
        self.program(name, &body);
    }

    /// An executable of `bin`, which is first on `PATH`.
    ///
    /// # Panics
    /// When it can't be written.
    pub fn program(&self, name: &str, body: &str) {
        self.write(&format!("bin/{name}"), body);
        fs::set_permissions(
            self.root.join("bin").join(name),
            fs::Permissions::from_mode(0o755),
        )
        .expect("fake mode");
    }

    /// What the fake `name` does when it is called for a review or a vote. It
    /// may read `$reviewer`, `$task` (`review-1`, `vote-<k>`) and `$attempt`.
    pub fn script(&self, name: &str, script: &str) {
        self.write(&format!("home/{name}.sh"), &format!("{RECORD}{script}\n"));
    }

    /// The answer's body for every call, between the markers and after some
    /// prose.
    pub fn answer(&self, body: &str) {
        self.write(
            "home/answer",
            &format!("I read it.\n<<<AUDIT-EPIC-RUN-ANSWER\n{body}\nAUDIT-EPIC-RUN-ANSWER>>>\n"),
        );
    }

    /// The whole answer to `call`: `<reviewer>-<task>`, or one attempt of it,
    /// `<reviewer>-<task>-<attempt>`.
    pub fn answer_to(&self, call: &str, text: &str) {
        self.write(&format!("home/answers/{call}"), text);
    }

    /// `PATH` with the fakes first.
    #[must_use]
    pub fn path(&self) -> String {
        format!("{}:/usr/bin:/bin", self.root.join("bin").display())
    }

    /// Where the fakes record their calls, in `<root>/home`: what `RECORD` and
    /// [`Self::fake`] write.
    #[must_use]
    pub fn records(&self) -> Vec<PathBuf> {
        ["argv", "stdin", "cwd", "calls", "log"]
            .map(|name| self.root.join("home").join(name))
            .to_vec()
    }

    /// The calls every fake got, by their first two arguments.
    #[must_use]
    pub fn calls(&self) -> String {
        fs::read_to_string(self.root.join("home/calls")).unwrap_or_default()
    }

    /// The calls of `gh` and `glab`.
    #[must_use]
    pub fn forge_calls(&self) -> String {
        fs::read_to_string(self.root.join("forge-calls")).unwrap_or_default()
    }
}

/// A Codex that answers on `thread`.
#[must_use]
pub fn codex_answers(thread: &str) -> String {
    format!(
        r#"thread "$@"
echo '{{"type":"thread.started","thread_id":"{thread}"}}'
echo '{{"type":"turn.completed","usage":{{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}}}'"#
    )
}
