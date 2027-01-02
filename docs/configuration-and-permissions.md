# Configuration and Permissions

## Strict-permissions consumers — Skill permission entries

> **Important:** Consumer repos running with strict permissions (no `"defaultMode": "bypassPermissions"`) must grant **both** the bare and fully-qualified form of each larch skill they invoke. Wildcards like `Skill(larch:*)` are **not currently documented** by Claude Code and will not authorize plugin skills. See the [Skill permission syntax](https://code.claude.com/docs/en/permissions) and [Extend Claude with skills](https://code.claude.com/docs/en/skills) docs for the upstream contract.

**Why both forms?** `Skill(name)` is an exact-match rule — it does **not** also authorize `Skill(larch:name)`. Larch's forwarding skills (`/im`, `/f`, `/fm`, `/umbrella`, `/audit-umbrella` and `/complete-umbrella`) invoke their target skill with a bare-name-then-fully-qualified fallback: `/im`, for example, tries `Skill("implement")` first, then falls back to `Skill("larch:implement")`. Under strict permissions, a denied bare-name call may or may not trigger the LLM's fallback attempt, so the reliable convention is to allow both forms explicitly. `Skill(name *)` is argument-prefix matching (for `Skill(name <args>)`), not namespace matching — it does not help cover the `plugin:name` form.

**Shadowing caveat:** A bare name like `Skill(implement)` may resolve to a project-local skill under `.claude/skills/implement/` in the consumer repo before it reaches the plugin. Consumers who need the plugin version specifically should use the qualified `larch:implement` form in their own orchestration, or avoid local skills that duplicate plugin short names.

**Copy-paste settings.allow snippet (Skill entries only).** Add these to your `.claude/settings.json` `permissions.allow` list, maintaining strict ASCII code-point order across the entire list. This snippet covers only the `Skill(...)` authorizations; you will also need `Bash(...)` allowlist patterns for larch's shell helpers — see larch's own [`.claude/settings.json`](../.claude/settings.json) for the full reference.

The documented plugin-cache `Bash(.../scripts/*)` rule also authorizes
`scripts/larch.sh`. Rust-backed skills and hooks must call that shim by
absolute path. They must not ask strict-permission consumers to authorize a
bare `bin/larch` command.

An `/implement-epic` call that takes `--handle` in place of its run and step
needs no added entry: it is the same `scripts/larch.sh` by the same absolute
path, and the handle is only an argument
([Calls by handle](implement-epic.md#calls-by-handle)).

Rust-backed Git operations do not add an arbitrary executable permission.
Larch selects `git` through its closed process enum and exposes only typed
compatibility methods. The child environment forces non-interactive terminal
and editor behavior, keeps only the approved environment allowlist, and may
launch user-configured hooks, filters, signing tools, SSH, credential helpers,
askpass, merge drivers, or editors through installed Git. Treat those programs
as approved operator configuration with untrusted output and failure behavior.
Residual non-Rust Git owners are listed in
[`docs/git-operation-inventory.md`](git-operation-inventory.md).

```json
"Skill(audit-epic)",
"Skill(audit-epic-run)",
"Skill(audit-umbrella)",
"Skill(block-issue)",
"Skill(clean-larch)",
"Skill(complete-umbrella)",
"Skill(debate)",
"Skill(design)",
"Skill(difficulty-calibration)",
"Skill(epic)",
"Skill(f)",
"Skill(fm)",
"Skill(im)",
"Skill(implement)",
"Skill(implement-epic)",
"Skill(issue)",
"Skill(larch:audit-epic)",
"Skill(larch:audit-epic-run)",
"Skill(larch:audit-umbrella)",
"Skill(larch:block-issue)",
"Skill(larch:clean-larch)",
"Skill(larch:complete-umbrella)",
"Skill(larch:debate)",
"Skill(larch:design)",
"Skill(larch:difficulty-calibration)",
"Skill(larch:epic)",
"Skill(larch:f)",
"Skill(larch:fm)",
"Skill(larch:im)",
"Skill(larch:implement)",
"Skill(larch:implement-epic)",
"Skill(larch:issue)",
"Skill(larch:rejected-analysis)",
"Skill(larch:report-tokens)",
"Skill(larch:research)",
"Skill(larch:review)",
"Skill(larch:set-up-fork)",
"Skill(larch:umbrella)",
"Skill(rejected-analysis)",
"Skill(report-tokens)",
"Skill(research)",
"Skill(review)",
"Skill(set-up-fork)",
"Skill(umbrella)"
```

Strict-permissions consumers invoking `/rejected-analysis` also need `Skill(issue)` and `Skill(larch:issue)` for the child filing skill, plus Agent tool authorization and the external reviewer binaries used by `scripts/larch.sh agent launch-review`.

Strict-permissions consumers invoking `/debate` need `Skill(issue)` and `Skill(larch:issue)` for free-form source creation and proposal filing. They must also expose the Agent and `SendMessage` tool surfaces for the persistent Claude seat. Missing `SendMessage` is a pre-title hard failure, not a fresh-agent fallback.

`/audit-epic` has no child Skill invocation. It needs its own paired Skill entries plus `Bash`, `Read`, `Write`, `Grep`, and `Glob` permission surfaces. Its Write hook permits scratch artifacts only below the temporary session root while it is active.

`/audit-epic-run` has no child Skill invocation. It needs its own paired Skill entries plus `Bash`, `Read`, and `Write`. While it is active, its Write hook permits writes only under canonical `/tmp` and larch's sessions root, `${XDG_CACHE_HOME:-$HOME/.cache}/larch/sessions`; it does not confine them to the audit's own session directory. Its `LARCH_AUDIT_EPIC_RUN_<NAME>` settings are listed in [`docs/audit-epic-run.md`](audit-epic-run.md#settings).

`/run-and-debug` is started only by the operator, so it needs no Skill entry of its own. It invokes the skill it was given and `/larch:issue`: allow the paired Skill entries of both, or the bare entry of a project skill such as `Skill(release)`. It also needs `Bash`, `Read`, `Agent`, `SendMessage` and `AskUserQuestion`. Its repairs clone the responsible repository, push a branch, open a PR or MR, and merge it, on GitHub with `gh pr merge --admin` where only an approval is missing. A permission denied there is reported and never worked around. `run-and-debug review` always reviews and checks with Codex `gpt-6.3-astra` at high effort, whatever `LARCH_IMPLEMENT_EPIC_REVIEWERS` names. Its judge uses the `sort` models of `/implement-epic`'s `reviewers.tsv`, and every call its `LARCH_IMPLEMENT_EPIC_CLI_SECONDS` time limit.

The legacy `/umbrella`, `/audit-umbrella`, and `/complete-umbrella` aliases forward to `/epic`, `/audit-epic`, and `/implement-epic` through the Skill tool, so a consumer that keeps using them needs the paired Skill entries for both the alias and its target.

Note the ordering: because `Skill(larch:...)` begins with `l` followed by `a`, all `larch:`-prefixed entries sort **before** `Skill(research)` and `Skill(review)` (whose first letters are `r` and `r`). Sort the whole block with `sort -u` to verify if you extend it. This section reflects currently-documented Claude Code behavior; consult the upstream docs above if matching semantics change in a future release.

## The reviewers of `/implement-epic`

`LARCH_IMPLEMENT_EPIC_REVIEWERS` and `LARCH_IMPLEMENT_EPIC_PRICES` each name a file that replaces a shipped table of protocol 2: which model reviews, and what a call costs. Protocol 3, which is inactive, has two tables of its own, `panel.tsv` and `panel-prices.tsv` in `skills/implement-epic/`. No setting replaces them: a run keeps those of the installation it started with. `LARCH_IMPLEMENT_EPIC_CODEX_PLACES` and `LARCH_IMPLEMENT_EPIC_CLAUDE_PLACES` say how many reviewer calls of protocol 3 may run at once on Codex and on Claude Code over the whole run. Each is a whole number above 0. Without a setting Codex has 10 and Claude Code 4. `LARCH_IMPLEMENT_EPIC_TOTAL` says how many child issues all runs of protocol 3 on this machine work on at once, 10 when it is not set: see [The machine's total](implement-epic.md#pacing-the-machines-total). See [The places of protocol 3's reviewer calls](implement-epic.md#the-places-of-protocol-3s-reviewer-calls), [Reviewers](implement-epic.md#reviewers), [Protocol 3's reviewers](implement-epic.md#protocol-3s-reviewers) and [Prices](implement-epic.md#prices).

## Long checks on a busy machine

`LARCH_LONG_CHECKS` says how many long checks of `checks run --long` may run at once on this machine, over all epics, sessions and accounts that share a home directory. It is a whole number from 1 to 64, and 2 when it is not set. One that has no room waits for its turn. See [What a check counts for](implement-epic.md#what-a-check-counts-for).

A repository decides itself when a check runs and whether CI may take it. Put lines such as these into its `AGENTS.md`, each command and each CI check in a code span of its own:

```markdown
Before each push run `make lint`.
Push first. `make test` may run beside CI.
On a busy machine `make test` may be left to the CI check `tests`.
```

The last line has the command and the CI check on one line. It counts once the default branch has it. A check left to CI lets nothing land until that CI check is green at the head that lands.

## Permission of `checks run`

`/implement-epic` starts its step owners as the agent type `larch:epic-owner` and their fixers as `larch:epic-fixer`, at medium effort. An `Agent(...)` permission rule that names allowed types must allow both and `general-purpose`, and under protocol 3, which no epic can choose yet, `larch:epic-session`, `larch:epic-child-owner` and `larch:epic-driver` too. `CLAUDE_CODE_EFFORT_LEVEL`, when set, outranks the effort the launch asks for. `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH` must stay 3 or more, since a fixer is the third layer below the operator's session.

The step owners and fixers of `/implement-epic` run their local checks through
`scripts/larch.sh checks run`, which needs no entry beyond the one that permits
`scripts/larch.sh`. It starts `cargo`, `pre-commit`, `agent-lint` and `make`
itself, so an entry or a denial for those programs does not apply to a check it
runs. The arguments it takes are a closed list and no setting widens it: it
refuses shell strings, configuration overrides and `make` flags or assignments.
Another program, such as `pytest`, `npm` or `go`, it starts only with
`--demanded`, for a command that the repository's instructions spell out on the
default branch. An entry or a denial for that program doesn't apply to it
either. [What stays possible](security/artifacts-redaction-and-publication.md#checks-of-other-programs)
says how far that goes. A check it refuses needs the permission it always needed.
See [Local checks through larch](implement-epic.md#local-checks-through-larch).

`/implement` starts the checks that the repository's instructions demand before a
push the same way, from its ship driver, so they need no entry of their own. No
setting adds or drops one: the repository's instructions decide. See
[Checks before and beside the push](workflow-lifecycle.md#checks-before-and-beside-the-push).

## `claude -p` permission propagation

Larch's loop drivers spawn `claude -p` subprocesses after selecting an explicit repository working directory. **Direct caller**: `scripts/larch.sh eval research`. This section documents how project-level `.claude/settings.json` propagates to `claude -p` children. Audit issue: [#586](https://github.com/character-ai/larch/issues/586). Tested against Claude Code CLI version `2.1.119`.

### Empirical findings

A single `claude -p` invocation with `--debug-file` against this repo's settings, run with the same shape as `invoke_claude_p` (`cd "$REPO_ROOT" && claude -p --plugin-dir "$CLAUDE_PLUGIN_ROOT" --debug-file <log>` with a stdin prompt), produces an init-phase debug line of the form:

```
[DEBUG] Applying permission update: Adding 182 allow rule(s) to destination 'projectSettings': ["Bash(...)", ..., "Edit", ..., "Write"]
[DEBUG] Applying permission update: Adding N directory with destination 'localSettings': [...]
```

That is, every entry in this repo's `.claude/settings.json` `permissions.allow` list — including the bare `"Edit"` and `"Write"` entries — is parsed and registered in the child's `projectSettings` permission destination, and the `additionalDirectories` entries are added to `localSettings`.

**Answers to the audit's investigation questions** (issue #586):

| Q | Question | Answer |
|---|----------|--------|
| 1 | Does `claude -p` read project-level `.claude/settings.json`? | **Yes.** The init-phase debug log shows the project's `permissions.allow` rules being added to the child's `projectSettings` destination. The `--plugin-dir` flag affects plugin discovery only; settings discovery is independent and is driven by the child's working directory (see Q5). |
| 2 | Is the bare `"Edit"` allow rule honored, or does the harness require path qualifiers? | **Bare entries are honored.** The literal `"Edit"` string appears in the `projectSettings` allow rules. Path-qualified entries (e.g., `Edit($PWD/.claude/skills/**)`) are accepted but not required for the iteration kernel's needs. Larch's existing `Bash($PWD/...)` patterns illustrate the path-qualified form for callers that want least-privilege scoping. |
| 3 | Does `defaultMode: bypassPermissions` apply to non-interactive `-p` runs? | **Yes.** The settings file (containing `"defaultMode": "bypassPermissions"`) is parsed end-to-end, and `claude -p` does not require an interactive workspace-trust dialog (`-p` skips it explicitly per `claude --help`). An equivalent CLI override is also available (`--permission-mode bypassPermissions`) — useful for callers that want to pin the mode independently of the on-disk file. Current Claude Code ignores `bypassPermissions` in project and local settings, so this repo's `.claude/settings.json` no longer sets it; use the CLI override or user settings. |
| 4 | Do user-level settings at `~/.claude/settings.json` or `~/.claude/settings.local.json` override the project file? | **No, in the audited shape.** The debug log shows only `projectSettings` and `localSettings` destinations receiving allow-rule additions; no `userSettings` destination overrode the bare `"Edit"` allow. User-level settings can still affect *user-scoped* destinations, but they do not silently strip a project-scoped allow. (Caveat: contributors with custom user-level settings should run the manual reproducer below in their own shell to verify their environment.) |
| 5 | Does `cd "$REPO_ROOT"` in the iteration kernel take effect for settings discovery in the child? | **Yes.** The debug log explicitly references `<repo-root>/.claude/settings.local.json` (resolved relative to cwd). The child's settings discovery follows the working directory established by the parent's subshell. |

### Settings load destinations

The `--debug-file` log's `Applying permission update` lines reveal a three-bucket structure:

- **`projectSettings`** — populated from `<repo>/.claude/settings.json` (`permissions.allow`, `permissions.deny`, etc.). This is the bucket that grants `"Edit"` / `"Write"` / `Bash(...)` for `claude -p` children spawned from the iteration kernel.
- **`localSettings`** — populated from `<repo>/.claude/settings.local.json` (gitignored) AND from `additionalDirectories` in `.claude/settings.json`. The `additionalDirectories` field's `["/tmp", "/var/folders"]` entries land here.
- **`userSettings`** — populated from `~/.claude/settings.json`, when present. In the audited shape this destination did not receive any allow-rule additions because the audited host's `~/.claude/settings.json` had no `permissions.allow` entries that needed to be merged in.

Project settings cannot be silently downgraded by user-level files for entries that already exist project-side — the destinations are independent allow lists.

This audit therefore does **not** modify `.claude/settings.json`. The settings are correct as-shipped; no path-qualified `Edit($PWD/.claude/skills/**)` entry is needed.

### Manual reproducer recipe

Anyone hitting a future `claude -p` permission-related stall can re-run the audit with the recipe below to verify whether the configured permissions still propagate. The recipe is forward-compatible: it observes the runtime debug log directly rather than relying on the audit hook (which is opt-in via `.claude/settings.local.json` and only fires on actual `Edit`/`Write` events).

```bash
#!/usr/bin/env bash
# audit-claude-p-permissions.sh
# Inspects whether the current .claude/settings.json propagates to a
# claude -p child invoked with the same shape as invoke_claude_p.
set -euo pipefail

# Private log location ($HOME, not /tmp — debug logs may include file paths
# and prompt content; treat as sensitive).
AUDIT_DIR="$HOME/audit-claude-p-permissions"
mkdir -p "$AUDIT_DIR"
chmod 700 "$AUDIT_DIR"
LOG="$AUDIT_DIR/run-$(date +%Y%m%dT%H%M%S).log"

# Mirror production: prefer ${CLAUDE_PLUGIN_ROOT} when set; fall back to
# the git toplevel.
PLUGIN_ROOT="${CLAUDE_PLUGIN_ROOT:-$(git rev-parse --show-toplevel)}"
REPO_ROOT="$(git rev-parse --show-toplevel)"

cd "$REPO_ROOT"

# Minimal prompt that does NOT require any tool use — the goal is to
# observe init-phase settings load, not exercise tools.
echo 'Print exactly the string AUDIT_OK and nothing else.' \
  | claude -p --plugin-dir "$PLUGIN_ROOT" --debug-file "$LOG"

echo "---"
echo "Audit log: $LOG"
echo "Inspect with:"
echo "  grep -E 'Applying permission update|projectSettings|userSettings|localSettings' \"$LOG\""
```

After running, inspect the log for the `Applying permission update` lines. The expected shape on a healthy install is:

- One line `Adding N allow rule(s) to destination 'projectSettings': [...]` with `N` matching the size of this repo's `.claude/settings.json` `permissions.allow` array, and including `"Edit"` / `"Write"` literally.
- Optional lines `Adding M directory with destination 'localSettings': [...]` for each `additionalDirectories` entry.

If the bare `"Edit"` is missing from the loaded list, file an issue with the redacted log (see "Evidence handling" below).

### Evidence handling

The `--debug-file` log can include **the full `permissions.allow` list (which is public — committed in `.claude/settings.json`), MCP server URLs, plugin paths, and the path of every settings file checked**. It is generally less sensitive than the `dev-hook-audit.md` PostToolUse log (which can capture file contents and secrets) — but you should still **never paste the raw debug log verbatim into a public PR or issue**. When attaching evidence to a PR or filed issue:

1. Trim the log to the `Applying permission update` lines and immediately-relevant init lines.
2. Replace any host-specific paths (`/Users/<name>/...`) with anonymized stand-ins (`<HOME>/...`, `<repo>/...`).
3. Replace any MCP-server URLs or proxy hostnames with `<INTERNAL-URL>`.
4. Remove any PII (real names in paths, account IDs).

Refer to [Developer Hook Audit](dev-hook-audit.md#privacy) for
the stricter PostToolUse audit-log policy. Those logs may contain full file
contents and must never be pasted into PRs or issues without manual redaction.
The canonical [operator-diagnostic classification](security/artifacts-redaction-and-publication.md#operator-visible-diagnostics)
applies to both log types.

### Known limitations

- **`git rev-parse --show-toplevel 2>/dev/null || pwd -P` fallback in `invoke_claude_p`.** When invoked outside a git working tree (or in a submodule whose toplevel is not the larch repo root), `pwd -P` may resolve to a directory whose `.claude/settings.json` does not match this repo's settings. The current production drivers all start with cwd inside the larch checkout, so this edge case has not been observed in practice. A defensive `--project-dir "$REPO_ROOT"` flag on every `claude -p` call site would close this gap; tracked separately as a follow-up to this audit (see filed follow-up issue).
- **Empirical answer can drift across Claude Code CLI versions.** This audit was performed against version `2.1.119`. If a future release changes how `--setting-sources` defaults, how `projectSettings` is resolved, or how `defaultMode` interacts with `-p`, the manual reproducer above can be re-run to verify. The reproducer's expected-shape assertion is the forward-compatible regression check.
- **No automated CI guard.** The reproducer requires a working `claude` binary and a live API call, neither of which is appropriate for `make lint` (which is offline-only and fast). The manual reproducer is the regression coverage. ASCII sort order on `.claude/settings.json` is also a manual convention — verify with `LC_ALL=C sort -c <(jq -r '.permissions.allow[]' .claude/settings.json)` when adding entries; no Makefile target enforces it.

## Merge queue and `--admin` behavior

When `/implement --merge` reaches a PR with passing CI and a conflict-free merge state, its fixed GraphQL read checks whether that PR's base requires a merge queue. If so, the typed GitHub adapter submits the fixed `enqueuePullRequest` mutation with the verified head object ID and without a strategy, admin bypass, or branch-deletion request. Bounded GraphQL read-back must then observe the same head in a queue entry or completed merge. The driver persists `MERGE_RESULT=queued` only for the first state, waits for the PR to become observably `MERGED`, and starts post-merge work only after that read-back. A failed queue-policy read stops without attempting any merge.

When no queue is enabled, `/implement` retains the direct-merge behavior: the typed GitHub adapter first requests a squash merge that bypasses branch protection, then falls back to an ordinary squash merge if GitHub definitely rejects the privileged attempt. An account that may not read the base branch's protection gets the ordinary merge alone. The bypass can override **all** branch protection rules, including review requirements. A branch that is merely `BEHIND` main but conflict-free (`mergeStateStatus=BEHIND`) is bypass-eligible; the CI loop (`scripts/larch.sh ci decide` via `scripts/larch.sh ci wait`) also merges while behind when CI passes and `CONFLICTED=false`.

**Safety invariants enforced before a branch-protection bypass is attempted:**

1. Every check at the PR's head must have passed, and so must every check that the base branch requires by protection or a ruleset. A required check without a result and a cancelled check are no pass. A skipped or neutral one is, as for GitHub. What the base branch requires must have been read whole; where GitHub refuses to show a part of it, only the ordinary merge is tried. The token needs read access to Actions, checks and commit statuses
2. The CI of the default branch's newest commit must be good. See [A red default branch](workflow-lifecycle.md#a-red-default-branch)
3. The branch must be conflict-free (`mergeStateStatus` must not be `DIRTY`; `UNKNOWN`/empty are treated as conflicted conservatively in the CI loop)

These checks are verified immediately before any merge attempt. The command does not rely on cached PR state. Green PR checks alone are insufficient when default-branch push CI is red. See `scripts/larch.sh merge pr` and `scripts/larch.sh ci main-health` for the implementation.

**Audit trail when `--admin` fires.** When the `--admin` attempt succeeds, `/implement` Step 12b posts a best-effort comment on the merged PR explaining that branch protection was overridden after CI passed and merge state was re-verified. The comment is informational; if posting it fails (e.g., token cannot comment), the failure is logged to `Tool Failures` and the merge stays merged. The existing stderr `**⚠ Merged with --admin (review overridden).**` warning in the run output is also retained.

**Release flow.** The development-only release workflow submits its version-bump PR through the merge queue when the repository requires one. Otherwise, it requests a protected squash merge with `--no-admin-fallback`; required checks and branch-update requirements still apply. After GitHub reports the PR merged, release staging resolves its recorded merge commit, verifies its version, and tags that commit. The workflow never requests an admin merge, a merge-queue bypass, a merge strategy for a queued PR, or a repository/ruleset configuration change.

**Opt out: `--no-admin-fallback`.** Pass `--no-admin-fallback` to `/implement` (or to `/im`, which forwards it) to require branch-protection policies to actually deny a direct merge. With this flag set and no queue enabled, `scripts/larch.sh merge pr` skips the bypass attempt once the admin-eligible gate is reached, tries only a plain squash merge, returns `MERGE_RESULT=policy_denied` if that plain merge fails, and `/implement` bails to Step 12d with `FINAL_BAIL_REASON="branch protection denied merge; --no-admin-fallback set"`. The flag does not alter queue submission, which never uses an admin bypass. See `crates/larch-cli/src/merge_commands.rs` for the command contract.

## Selecting the Step 2 implementer (`--coder`)

The default Step 2 order depends on the implementation difficulty: **TRIVIAL** uses **Cursor→Codex→Claude**; **MODERATE** uses **Cursor (`cursor-grok-4.6-high`)→Codex (`gpt-5.6-terra`)→Claude**; and **HARD** uses **Codex→Cursor→Claude**. A MODERATE run therefore falls back to Codex `gpt-5.6-terra` when Cursor is unavailable.

`--coder codex` and `--coder cursor` are external-tool overrides: the selected external tool is first, the other external tool remains the next fallback, and Claude remains last. `--coder claude` selects Claude directly and does not retain the external tools as fallbacks.

The legacy `--codex-available true|false` knob is still accepted by the dispatcher for one release with a stderr deprecation warning (`true → coder=codex`, `false → coder=claude`); orchestrator-side, prefer `--coder` directly. Passing both flags together is a parse-time error.

## Accounts

One larch installation can serve several accounts. [`/larch-accounts`](installation-and-setup.md#set-up-accounts) sets them up and writes the file described here, so you need not edit it. The wizard changes only the entries of the accounts and keeps the rest of the file. The optional `[accounts]` table of `~/.config/larch/larch.toml` pairs each Claude configuration directory with the Codex and Cursor logins to use under it:

```toml
[accounts.private]
claude = "~/.claude-private"
codex = { home = "~/.codex-private" }
cursor = { home = "~/.cursor-private" }

[accounts.corporate]
claude = "~/.claude"
codex = { home = "~/.codex" }
cursor = { home = "~/.cursor-corporate" }
```

The names are yours, and there can be any number of accounts. Leave out `codex` or `cursor` where an account has no such login. Paths are absolute or start with `~/`. The file holds no credentials, and it must be a regular file that only you can write. No repository, issue or other setting can supply accounts.

**Private or corporate.** Each account is one of the two, and larch never mixes them: a session of a corporate account uses only corporate logins, a private one only private ones. `private` and `corporate` are what they are called. Any other account says it in a line of its own:

```toml
[accounts.work2]
type = "corporate"
claude = "~/.claude-work2"
```

An account with another name and no `type` signs in to nothing: larch refuses each launch under it, and doesn't guess. Add the line, and start the command again. The other accounts work meanwhile. A larch from before there was a `type` refuses a whole file that has one, and so does an unfinished epic that such a larch began and that goes on with it: let that epic end before you add the line.

**Which account a run uses.** Under Claude, `CLAUDE_CONFIG_DIR` selects it, or `~/.claude` when that is unset. A command that does not run under Claude names the account in `LARCH_ACCOUNT`. When nothing matches, or two settings disagree, larch stops and says why. It never picks another account. It also stops when `HOME` is missing or not an absolute path, and when its own account changes in the file while a run is under way: start the command again then. A change of another account doesn't stop it. A `claude-<label>` launcher names its account in `LARCH_ACCOUNT` too, so a session whose commands lose `CLAUDE_CONFIG_DIR` is refused. It is never taken for the account of `~/.claude`. After you rename an account, start its sessions again. A background job is held to the account it was submitted under.

**What a launch gets.** Each vendor's process signs in by the selected login alone. Exported API keys, tokens and provider settings of every vendor are removed from it. An argument or a setting that would sign in otherwise is refused, and the reason names it.

- **Codex** gets the account's `CODEX_HOME`. Its `config.toml`, a profile in it and a `-c` override may name no other model provider, base URL, sign-in method or credential store than Codex's own login in `auth.json`. `/etc/codex` is held to the same. A `config.toml` that is a link is followed when the file it names is yours.
- **Cursor** gets a private `HOME` and keeps its login in `.cursor/auth.json` there, not in the macOS Keychain. That home can't be your own home, and the login file can't be your ordinary one or a link out of the home. Git and `gh` still use your settings: an exported `GIT_CONFIG_GLOBAL` or `GH_CONFIG_DIR`, else the usual files. larch first proves, without a service or model call, that the installed Cursor version keeps to that file. It proves it again for each new version and names the version it refuses. Under an account, a standalone `cursor-agent` or `agent` is enough.
- **Claude** gets the account's `CLAUDE_CONFIG_DIR`. Plugin commands, such as those of `/upgrade-larch`, call no model: they work on the shared installation in `~/.claude`, with or without accounts. The one exception is an account with [a plugin registry of its own](installation-and-setup.md#every-other-install), which `/upgrade-larch` updates too.

**Who is signed in.** `implement-epic reviewers` asks each login of the account who it is. So does the first launch after a login, its CLI or its home changed. Claude shows no file that tells of a new login, so it is asked before each launch, also before one of Codex or Cursor. They are refused when the account's Claude is signed in as someone else, or doesn't say as whom. So a session that you signed in anew as another user uses none of the account's other logins. Outside a session, a Claude that is signed out or not installed stops nothing. Should Claude Code change the form of that answer, such launches stop until larch follows. No model is called. larch keeps a digest of the first answer in `~/.local/state/larch/accounts.json`, or under `XDG_STATE_HOME`. A login that later belongs to another user or workspace is refused, and so is one login under two accounts of the file. When you rename an account, its earlier entry counts no more. To accept a replacement, run `larch-accounts replace <label> <vendor>`. While a repair signs in, larch keeps a mark in place of the digest if it had none, and refuses the login until you confirm who signed in. larch warns seven days before a login ends, when the vendor says when that is.

**An epic keeps its account.** Its first session records digests of the account's name and of each login's identity in larch's private state directory, before it is given its work. A start refused before that, for lack of a reviewer say, records nothing. The Claude login that pays for a session must say who it is, or the session isn't started. Every later session and call must have the same ones. Of two first calls at once under different accounts, one is refused. Before a call, larch asks the login again if its credential or its CLI changed, or if a call failed to sign in. A login that can't be used stops the call before it starts, with the reason. One that fails during a call stops the step too, and what the call spent stays recorded. Sign in again as the same user, and the epic goes on with the same conversations. A conversation that isn't recorded as this account's, such as one found on the PR, is not resumed: a new one starts. To use another account of the same type on purpose, run `implement-epic reviewers --run <run> --replace-account`. An epic that began under a private account never goes on under a corporate one or under none, nor the other way around, and an audit keeps to the type it began under and to that of its epic. Where nothing tells the type of the earlier account any more, the replacement is refused until that account is in the file again with its logins. These records are this machine's: on another one, the first session there sets the type anew. If the account keeps its name but another user is to sign in, run `larch-accounts replace` first. Each reviewer then starts a new conversation, and what was already spent stays recorded.

**What larch keeps.** Beside `accounts.json` are the state of an account operation (`account-setup.json`, no names or addresses), digests of the launchers larch wrote (`account-launchers.json`), and, while a sign-in runs, its private files. The launchers `claude-<label>` and `larch-accounts` are in `~/.local/bin`. A launcher you changed is never overwritten or deleted. An upgrade changes two things in the `claude-<label>` launchers that are as larch wrote them: it adds the account's name, and the refusal below, in place of the edit marked `larch#10229` if that is there. The launcher of an account with its own directory [doesn't start in your home directory](installation-and-setup.md#an-install-for-your-home-directory).

**Without the table**, larch signs in as before. Codex uses `CODEX_HOME` when it is set, or `~/.codex`, in every launch. An exported or stored Codex API key is billed as metered. An epic still keeps to the homes it began with, also one that isn't there yet, and to signing in by a login or by a key: after a change of either, use `--replace-account` as above. It keeps to the conversations recorded as its own too, so one begun before larch kept this record is replaced by a new one, once. A record that can't be written stops the command.

## Environment Variables

### Run-log object storage

Every run writes logs. Copying them to a bucket is optional, and off by
default. One environment variable turns it on:

```bash
export LARCH_STORAGE_BASE_URI="s3://my-bucket"
```

| At the start of a run | What happens |
|---|---|
| The variable is unset or empty | No backup, reason `environment-unset`. The logs stay on this machine |
| It is set, and the bucket answers | The run's archive is uploaded when the run ends |
| It is set, and the bucket can't be reached | One warning, reason `storage-unreachable`. The run goes on, and its logs stay on this machine |
| It is set to an invalid value | The run stops, naming the value |

No file turns the backup on. Resolution applies this order:

1. Reject a non-empty `LARCH_LOGS_URI` with migration guidance.
2. If the repository has a root `tools-config.toml`, require a regular,
   non-symlinked, readable, valid TOML file. Each tool owns one table named for
   the tool and ignores the others. `[larch]`, when present, must be a table
   with no unknown keys. Its `storage_base_uri`, which turned the backup on in
   earlier versions, is still accepted and checked, but no longer does.
3. A non-empty `LARCH_STORAGE_BASE_URI` turns the backup on. It does not hide
   an invalid file. Nested larch commands receive it and `LARCH_LOGS_URI`, so
   they resolve or refuse storage as the outer command does.

Without a backup, a run's redacted logs are kept at:

```text
${XDG_STATE_HOME:-~/.local/state}/larch/run-logs-local/v1/<client-repo>/<repository-id>/<skill>/<run-id>/
```

The end of the run prints that directory as `KEPT_LOG_DIR`. Larch never deletes
these logs: remove the ones you no longer need. To analyze them, pass
`--log-root` with the directory above `<skill>` to a command that takes it.

Larch always derives and validates the client repository from
`remote.origin.url`. Disabled storage does not relax Git-root or repository
identity requirements.

The base may be a bucket root or include an optional base prefix. Larch derives
the client repository from the final repository component of the local Git
`remote.origin.url`, not from the checkout or worktree directory. It then
derives:

```text
<base>/larch/<client-repo>/run-logs/<skill>/<run-id>.tar.gz
```

Accepted schemes are `gs://`, `s3://`, and `r2://`. The value must not contain
credentials. An invalid value or file fails before run work starts.

The Rust-owned lifecycle, standalone publish/sync, and preflight paths use the
official AWS SDK's non-process credential chain. R2 also requires a 32-character lowercase hexadecimal
`LARCH_R2_ACCOUNT_ID` and the exact matching HTTPS
`LARCH_R2_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com`. GCS uses the
Rust transport and Google ADC described below.

When storage is enabled, the startup check lists at most one result under the exact
`larch/<client-repo>/` prefix. Success depends only on provider status. Larch
ignores stdout, does not inspect returned object names, does not list the bucket
root, and does not write a probe object. Restrict provider credentials to the
approved tool and repository prefixes. Storage credentials remain process or
provider inputs. Larch has no credential file or repository trust registry.

The full URI, provider, archive, cache, sync, and error rules live in
[Run-log storage contracts](run-log-archive.md).

The one-time migration to the current storage layout completed on 2026-07-24 and
needs no operator action. The
[operational record](run-log-layout-migration-2026-07-24.md) is history. Normal
sync has no fallback for manifest-less archives.

### Where epics live

By default a bare epic number given to `/implement-epic` or
`/audit-epic-run` names an issue of the checkout's own GitHub
repository. A repository whose epics live elsewhere names that place in a
`[larch-epics]` table of the same root `tools-config.toml`:

```toml
[larch-epics]
epic_repo = "acme/planning"
epic_group_url = "https://gitlab.example.com/acme/tools"
```

Both keys are optional. The table is separate from `[larch]` because every
released larch refuses unknown `[larch]` keys, while it ignores tables it
does not own. The file must be a
regular, non-symlinked, readable, valid TOML file. A missing file or table
leaves both keys unset.

Validation is strict and runs before any forge call, whatever epic argument
is given. `[larch-epics]` must be a table holding only these two keys, each a
non-empty string:

- `epic_repo` is a GitHub `owner/repo`.
- `epic_group_url` is `https://<host>/<group path>` or
  `https://<host>/groups/<group path>`, with one optional trailing `/`. It
  takes no user name or password, no query, no fragment, and no `/-/`
  segment. Subgroups are allowed. A port is accepted where larch's GitLab
  host parser accepts one.

Anything else refuses the command with exit 1 and names the key.

The bare forms are `<n>`, `#<n>`, and `&<n>`, where `<n>` is a positive
number with no sign and no leading zero. `#` always means GitHub and `&`
always means GitLab:

| Argument | `epic_repo` | `epic_group_url` | Resolves to |
|---|---|---|---|
| `#<n>` | set | any | `<epic_repo>#<n>` |
| `#<n>` | unset | any | `<origin repo>#<n>` |
| `&<n>` | any | set | `<group path>&<n>` |
| `&<n>` | any | unset | refused: needs `epic_group_url` |
| `<n>` | set | unset | `<epic_repo>#<n>` |
| `<n>` | unset | set | `<group path>&<n>` |
| `<n>` | set | set | refused as ambiguous: write `#<n>` or `&<n>` |
| `<n>` | unset | unset | `<origin repo>#<n>` |

A full reference (`owner/repo#<n>`, `group&<iid>`, or a GitHub or GitLab
URL) ignores the table. With either key set, a loose bare number such as
`042` is refused; with neither key set it resolves as before.

larch talks to the GitLab host of the checkout's `origin`. A bare argument
that resolves through `epic_group_url` is refused when the URL's host differs
from that host, and when the checkout has no GitLab origin.

`start-run` prints the resolved reference in its `epic <ref> <forge>` line,
and `loop-start` names the loop directory after it. Add or change the table
between loops, not during one: a running loop's directory is named by the
reference its first start resolved, so a bare argument that resolves
elsewhere mid-loop starts a second loop.

### Google Application Default Credentials

Google-backed Rust adapters use standard ADC. Operators may set
`GOOGLE_APPLICATION_CREDENTIALS` to a trusted credential file before starting
larch. If it is unset, the official authentication library checks the
well-known local ADC file and then the attached-service-account metadata
service. Repository files, issue text, workflow output, and agent output cannot
select credential paths or credential JSON. Nested larch commands receive the
path; `git`, `gh`, and vendor CLIs do not.

Production composition rejects `GCE_METADATA_HOST`, even when it is inherited
from a test or emulator environment. External-account JSON cannot use an
executable subject-token source. Token, impersonation, AWS metadata, and Azure
metadata URLs must match the documented provider endpoints. Custom Google
universe domains are not supported. Larch requests operation-specific scopes,
keeps tokens inside the official authentication layer, and does not persist
them.

See the [Google ADC security contract](security/supply-chain-credentials-and-services.md#google-application-default-credentials)
for the canonical trust boundary.

### List settings by name only

A shell can hold a credential under any name, `LARCH_*` included, and in an
agent's session what a command prints goes to the model's provider. `env`,
`printenv`, `export -p`, and `set` without arguments print every value, also
through `grep`. List names only:

```bash
awk 'BEGIN { for (name in ENVIRON) print name }' | grep '^LARCH' | sort
```

### GitHub CLI authentication

Rust GitHub service calls acquire their credential by invoking the fixed
`gh auth token --hostname github.com` command through the closed process
runner. Install `gh` and run `gh auth login` before starting larch. A missing
CLI or inactive login fails before any network request with install or
authentication guidance.

Larch does not read `LARCH_GH_TOKEN`, `GH_TOKEN`, or `GITHUB_TOKEN`. The
credential returned by `gh` stays in a non-`Debug` secret wrapper, is registered
exactly with the runtime redactor, and is excluded from child process
environments. A background job of larch gets none of the three variables either,
so `gh` in it needs its own login, and `git` a credential helper or SSH. The initial transport supports
only GitHub.com over HTTPS; GitHub Enterprise needs a separate reviewed host
policy.

`/release` requires repository Administration read permission on the active
`gh` credential to verify immutable-release policy. It never changes
repository policy, so it does not require Administration write; a disabled or
unreadable immutable-release setting fails the release before mutation.

The Rust process allowlist permits `gh` only for the fixed
`auth token --hostname github.com` operation. GitHub API operations use the
typed Rust adapter. Larch never uses `gh api` as a service fallback and never
executes the `gcloud` service CLI. The `service-ownership` repository rule
rejects `gcloud` and service-credential child environments in production
surfaces.

See the [GitHub credential and transport security contract](security/supply-chain-credentials-and-services.md#github-credential-and-transport-boundary)
for the canonical trust boundary.

### GitLab host and CLI authentication

The GitLab host is always the host of the repository's `origin` remote (SSH
or HTTPS; an `http` remote is refused). `LARCH_GITLAB_HOST`, written `host` or
`host:port`, marks that host as GitLab and can add its HTTPS port. Larch talks
to that one host over HTTPS only.

The GitLab credential comes only from `glab config get token --host <host>`,
run through the closed process runner. That child keeps `GLAB_CONFIG_DIR`,
`XDG_CONFIG_HOME`, and `HOME` but never `GITLAB_TOKEN`, `GITLAB_ACCESS_TOKEN`,
or `OAUTH_TOKEN`, so a token only reaches a host you logged in to with `glab`.
Run `glab auth login --hostname <host>` first; with no login, the lookup
prints nothing and larch reports a credential error naming that command.

Larch also uses the `origin` remote to pick the forge. `github.com` means
GitHub. A host that matches `LARCH_GITLAB_HOST`, or one `glab` is logged in to,
means GitLab. On a GitLab `origin`, `session setup`, the run-log commands,
`plan-block`, `named-block`, `/issue`, and `/block-issue` work. Dependency
links on GitLab need a group that offers blocking issue links (Premium) and
GitLab 18.3 or later. Every other command that reads or
changes issues, pull requests, or branches stops with an `unsupported forge`
error before it changes anything. A malformed
`LARCH_GITLAB_HOST` stops them too when `origin` is an ssh or https URL on a
host other than github.com. These
commands treat any other `origin` as GitHub, as before, so a self-managed
GitLab needs `LARCH_GITLAB_HOST` or a `glab` login to be recognized.

See the [GitLab credential and transport security contract](security/supply-chain-credentials-and-services.md#gitlab-credential-and-transport-boundary)
for the canonical trust boundary.

### GitLab lifecycle statuses and labels

GitLab issues and epics carry no `[IMPLEMENTING]` or `[DONE]` title prefix.
Larch records that lifecycle in the work item status when the item has the
status widget, and in a label when it does not. Groups can rename their
statuses, so set the names larch uses:

| Variable | Default | Meaning |
|---|---|---|
| `LARCH_GITLAB_STATUS_OPEN` | `To do` | Status for an item no larch run owns |
| `LARCH_GITLAB_STATUS_IMPLEMENTING` | `In progress` | Status while a run implements the item |
| `LARCH_GITLAB_STATUS_DONE` | `Done` | Status when the run finished the item |
| `LARCH_GITLAB_LABEL_IMPLEMENTING` | `larch::implementing` | Label while a run implements an item without the status widget |
| `LARCH_GITLAB_LABEL_DONE` | `larch::done` | Label when the run finished an item without the status widget |

An unset or blank variable keeps its default. Larch refuses a label with a
comma and two states that share a name. Larch never creates a status or a
label, so the configured names must already exist in the group.

### `LARCH_BINARY`

`LARCH_BINARY` selects an explicit local Rust executable for `scripts/larch.sh`.
Use it with `claude --plugin-dir` development, where automatic release downloads
are refused. The value must be an absolute, non-symlinked executable whose
machine-readable version and target match the active plugin and host.

Marketplace users normally leave it unset. Claude Code supplies
`CLAUDE_PLUGIN_ROOT` and `CLAUDE_PLUGIN_DATA`; the bootstrap installs under the
former and keeps its bounded concurrency lock under the latter.

### `LARCH_BOOTSTRAP_NO_INSTALL`

`LARCH_BOOTSTRAP_NO_INSTALL=1` tells `scripts/larch.sh` to use a verified
`LARCH_BINARY` or installed `bin/larch` but never download or install one. If
neither executable validates, the shim exits with status 97 before creating
bootstrap state. The shipped deny, advisory, maintenance, audit, Stop-boundary,
and anti-read-poll hook wrappers set this variable and apply their documented
local fallback when status 97 is returned.

The setting does not alter `--preflight-release` or
`--latest-stable-version`; those explicit bootstrap metadata actions keep their
normal behavior.

### Stall Recovery Reports

Step 18a files public stall reports only for **terminal failures**. It does not file on first detection.

- **Tier A**: used for larch dev clones on non-forked targets. It composes a local issue input, then the Rust-owned Tier A filing command snapshots, exact-signature deduplicates, and creates from the approved descriptor in the current repository. A lookup failure preserves the prior fail-open-create outcome inside that same descriptor-owning helper.
- **Tier B**: used for consumer repos and forked runs. It files or comments in the resolved upstream larch repository, so the report is public upstream rather than in the consumer repository.
- **Operator identity**: GitHub writes use the local `gh` authentication. The author is the operator account available to `gh`, not an identity from the consumer repo.
- **Public boundary**: Tier B passes only bounded public payloads to the cross-repo helper: allowlisted machine fields, bounded attempts, bounded escalation site/trigger summaries, and bounded root-cause prose. It must not pass raw logs, raw root-cause files, full report bodies, repo paths, branches, run IDs, PR URLs, plan text, issue text, or client state values to the Tier B comment path.
- **Sensitive-token checks**: Tier B validates create bodies and dedup comments against `stall-recovery-sensitive-corpus.env` plus derived session evidence. The Rust validator snapshots every Tier A or Tier B approved payload with bounded no-follow reads and identity checks into a fresh helper-owned, unlinked descriptor; marker lookup, title derivation, and GitHub transport use that descriptor through `/dev/fd` rather than reopening a caller path. Missing inputs or a source that changes while it is snapshotted fail closed to fallback printing.
- **Fallback behavior**: If upstream repo resolution, helper execution, dedup-comment validation, or filing fails, Step 18a writes `stall-recovery-chat-print.md` and reports `fallback-print-required` so the operator can inspect and file manually. Dry runs use the same chat artifact and make no GitHub writes.

### External Agent Model Configuration

`scripts/larch.sh agent model-args` emits one argv token per stdout line from the Rust vendor-model owner. In-tree consumers read that stream into Bash arrays and expand the arrays directly; out-of-tree callers must not use command substitution plus shell word-splitting. Explicit blank / whitespace-only model values and values containing POSIX `[[:cntrl:]]` characters are rejected before an external CLI is launched. Human diagnostics and Codex effort warnings are stderr-only.

Model configuration is also available via plugin `userConfig` — environment variables take precedence if both are set.

### `LARCH_CURSOR_MODEL`

The model name to pass to Cursor's `--model` flag (for example, `composer-2.5`).

**When set:**
- Cursor invocations use this model unless a reviewer-panel manifest row pins a per-slot `cursor_model`
- This explicit environment or plugin configuration overrides the role default, including the Step 2 TRIVIAL and MODERATE default of `cursor-grok-4.6-high`
- The model flag is injected by `scripts/larch.sh agent model-args` as line-token argv, then consumed through Bash arrays

**When not set:**
- The global Cursor default is `composer-2.5` — Cursor's `cursor agent` CLI does not honor the model configured in `~/.cursor/cli-config.json`, so an explicit default is required to avoid falling back to a potentially rate-limited model
- Step 2 `/implement` uses a difficulty-specific map instead: TRIVIAL and MODERATE use `cursor-grok-4.6-high`; HARD uses `composer-2.5`
- Cursor review prompts are wrapped with `/max-mode on.` unconditionally by `_review_launch_cursor` regardless of diff classification or `--risk`. Codex review effort is not risk-gated; `--with-effort` is always passed to Codex review launchers regardless of diff classification.
- `composer-2.5` remains the global fallback for roles without the difficulty-specific Step 2 map, including voter, fix/coder, and review-panel uses. Callers may still supply an explicit per-slot `cursor_model` override, and retry replay preserves that override.

### `LARCH_VOTER_MODEL`

The model used by the always-on Claude voter when `scripts/larch.sh agent launch-claude-review --role voter` is called without an explicit `--model`.

**When set:**
- `/design` plan voting and `/review` / `/implement` code voting use this model for Claude Voter 1 unless the caller passes `--model` explicitly.

**When not set:**
- Defaults to `claude-sonnet-4-6`.

### `LARCH_DESIGN_DRAFTER`

The vendor used by `/design` Step 2b's drafter subprocess.

**When set:**
- Accepted values: `codex`, `claude`. Step 2b dispatches to `scripts/larch.sh agent launch-codex-drafter` or `scripts/larch.sh agent launch-claude-drafter` accordingly. Any other value causes the drafter to skip and fall back to inline drafting.

**When not set:**
- Defaults to `claude`. Set `LARCH_DESIGN_DRAFTER=codex` to use the Codex drafter.

### `LARCH_DESIGN_PLAN_MODEL`

The Claude model used by `/design` Step 2b's drafter subprocess on the default Claude path or when `LARCH_DESIGN_DRAFTER=claude`.

**When set:**
- Step 2b uses this model for the subprocess-first plan drafting path via `scripts/larch.sh agent launch-claude-drafter`. The launcher validates it as one non-empty token with no whitespace or control characters before invoking Claude.

**When not set:**
- Defaults to `claude-opus-5-6`. Empty values also use this default. Has no effect when `LARCH_DESIGN_DRAFTER=codex`.

Clean launcher, content, status, or delimiter failures fall back to inline Step 2b drafting. Only confirmed baseline-delta new mutations (`STATUS=dirty MODE=baseline-delta` in the drafter `.dirty-tree` sidecar) block fallback until recovery.

### `OPENAI_API_KEY`

When non-whitespace, the covered Codex paths (`scripts/larch.sh agent launch-review --tool codex`, `scripts/larch.sh agent launch-codex-ci`, `scripts/larch.sh agent launch-codex-implement`, the Codex health probe in `scripts/larch.sh agent check-reviewers`, `scripts/larch.sh review-and-fix apply-findings`, `scripts/larch.sh agent launch-codex-exec`, `/research` Codex research lanes, `/research` validation lane, shared Codex voter/judge fences, `scripts/larch.sh checks lint-fix`, and `scripts/larch.sh agent run-negotiation-round`) authenticate with API-key billing via per-invocation `-c` provider overrides. Only the variable name `OPENAI_API_KEY` appears in argv or non-secret config references; the key value is read live by Codex from the child process environment, which can be visible to same-UID or host-level process inspection while Codex is running.

Bad or expired keys stay on the env-key path and fail loud / waterfall rather than silently reverting to ChatGPT login. When `OPENAI_API_KEY` is unset, empty, or whitespace-only, covered paths fall back to `codex login` / `~/.codex/auth.json`. The legacy top-level `env_key = "OPENAI_API_KEY"` config line is no longer the recommended setup path and is removed from copied larch temp configs; literal `api_key` / `openai_api_key` assignments are also stripped from those temp configs.

### `LARCH_CODEX_MODEL`

The strong/default Codex model for untagged Codex launches. Examples include the Step 2 implementer, brainstorm, negotiations, and generic callers that do not pass `--model-role`.

**When set:**
- Untagged Codex launches use this model.
- Review, vote, and fix launchers ignore this key and use their role-specific keys.

**When not set:**
- The default role uses the plugin `codex_model` option, then a caller-supplied default, then `gpt-6-astra`.

### `LARCH_CODEX_REVIEW_MODEL`, `LARCH_CODEX_VOTE_MODEL`, `LARCH_CODEX_FIX_MODEL`

Role-specific Codex model keys for cheaper review, voting, and fix application.

**Defaults:**
- `LARCH_CODEX_REVIEW_MODEL`: `gpt-5.6-luna` for Codex review-role launch sites and TRIVIAL Cursor-down review panel rows.
- `LARCH_CODEX_VOTE_MODEL`: `gpt-5.6-terra` for Codex voting slots unless tier routing supplies TRIVIAL `gpt-5.6-luna`.
- `LARCH_CODEX_FIX_MODEL`: `gpt-5.6-terra` for Codex CI recovery, plan revision, plan autofix, and review-fix application.

Codex specialist reviewer panel rows use the review role with tier defaults: TRIVIAL Cursor-down rows use `gpt-5.6-luna`, MODERATE uses `gpt-5.6-terra`, and HARD uses `gpt-5.6-terra`. `LARCH_CODEX_REVIEW_MODEL` still wins over those defaults.

These roles ignore `LARCH_CODEX_MODEL`, `codex_model`, and `--default-model`. Blank, whitespace-only, or control-character values fail in the Codex probe or launcher preflight before panel launch.

`scripts/larch.sh agent check-reviewers` probes Codex with the default role used by specialist reviewer panels, so an invalid default-model override fails closed in Step 0.

### External reviewer probe tuning (`agent check-reviewers`)

These knobs apply to the Step 0 runtime probes emitted into session-env via `session-setup.sh --check-reviewers`:

- **`LARCH_PROBE_TTL_SECONDS`** — positive integer seconds for USER-scoped stamp freshness (default `60`). Non-numeric / empty falls back to `60`. `0` disables the stamp cache (always re-probe when the binary exists and the probe is not skipped).
- **`LARCH_PROBE_NEGATIVE_TTL_SECONDS`** — non-negative integer seconds for reusing cached negative reviewer-probe stamps (default `0`). Leave at `0` to avoid transient Cursor or Codex failures excluding a tool for the session. Set a positive integer only when deliberately restoring bounded negative caching.
- **`LARCH_PROBE_TIMEOUT_SECONDS`** — per-attempt wall-clock timeout while waiting on the background probe PID (default `60`). Non-numeric, empty, or `0` falls back to `60`.
- **`LARCH_PROBE_TIMEOUT_RETRIES`** — additional retries after a timeout exit (default `0`). Non-negative integer; invalid, empty, or negative values fall back to `0`. `N` allows up to `N + 1` total timeout attempts, so worst-case repeated-timeout latency is `(N + 1) * LARCH_PROBE_TIMEOUT_SECONDS`. The default keeps health-gate timeout latency unchanged.
- **`LARCH_PROBE_RETRIES`** — additional retries after the first transient non-auth probe failure (default `2`). Non-negative integer; `0` disables transient retry. Non-numeric or empty values fall back to `2`. `N` allows up to `N + 1` total probe calls on repeated `rc == 1` failures. When unset and `LARCH_EXTERNAL_AUTH_RETRIES=1`, transient retries are forced to `0` for health-gate fast-fail compatibility; setting `LARCH_PROBE_RETRIES` explicitly overrides that suppression. Timeout exits use `LARCH_PROBE_TIMEOUT_RETRIES` instead.
- **`LARCH_EXTERNAL_AUTH_RETRIES`** — maximum total probe invocations on repeated auth-classified failures before treating the tool as absent for this session (default `5`; `0` or invalid → `5`). This controls auth-classified failures only; transient `rc == 1` retries use `LARCH_PROBE_RETRIES`, and timeout exits use `LARCH_PROBE_TIMEOUT_RETRIES`.
- **`LARCH_EXTERNAL_HEALTH_CHECK_TIMEOUT`** — timeout for callers that perform external vendor health or model checks. It does not change `scripts/larch.sh agent run-external-agent`; that command enforces the explicit `--timeout` supplied by its caller.

`/design` and `/implement` session writers persist the default value (`60`) for
the callers that use these checks.

Darwin-only external CLI startup locking uses the shared path
`/tmp/larch-external-startup-$USER.lock` for Codex and Cursor because both
startup paths can contend for the same per-user macOS Keychain resource. The
lock is a reliability mechanism, not an authorization boundary. Unset and empty
`USER` both resolve to `larch` in the Rust runtime. The release delay is
**`LARCH_EXTERNAL_STARTUP_LOCK_DELAY`** (default `0.5` seconds) via
`external_startup_lock_release_after`. It may have a fraction. A value that is
negative, not finite, no number, or too large for a duration (about `1.8e19`)
counts as unset. Below that there is no upper limit. A launch ends only after its
delay, even when the vendor has ended before. Another launch starts without the
lock after its tries (300 by default, 0.1 seconds apart), or takes over a lock
that is older than the TTL (30 seconds by default). The first launch then leaves
the lock of the second alone. Still keep the delay below the TTL: past it, both
can be starting at the same time.
Other operator knobs are
**`LARCH_EXTERNAL_STARTUP_LOCK_TTL`**, **`LARCH_EXTERNAL_STARTUP_LOCK_TRIES`**,
and the test-only **`LARCH_EXTERNAL_STARTUP_LOCK_FORCE_UNAME`**. Cursor's
Darwin keychain preflight and preread sections also use this shared lock when
`CURSOR_API_KEY` is not already usable, and they release it immediately after
the keychain read.

### `LARCH_REVIEWER_PRUNE`

Controls per-run conditional reviewer spawning in `/design`, `/implement` Step 5, and `/review --diff`. Exact value `off` disables pruning and keeps the round's unpruned reviewer manifest. Any other value, including unset or empty, leaves pruning enabled: round 1 uses the unpruned manifest, while round 2 skips combos with no round-1 history, zero output, value-weighted net score ≤ 0, or an acceptance rate below 1/2. Net score is accepted findings minus rejected findings. Neutral findings count toward the rate denominator only. Two accepted findings bypass only the rate gate; the net gate still applies. A skipped reviewer has no observation, so it remains eligible for the next round rather than being treated as zero output. Non-empty values other than `off` emit a warning because `off` is the only supported override. In `/design` and `/implement` Step 5, a round that prunes the whole panel to empty (zero reviewers, zero findings) converges the review loop immediately.

### Reviewer straggler cutoff

The adaptive cutoff applies only to reviewer panels: `/design` plan-review and `/implement` plus `/review` code-review. Voters, findings aggregation, and decomposition still wait for every launched slot.

- **`LARCH_REVIEWER_STRAGGLER_MULTIPLE`**: multiplier for the half-mark of collector-validated successes (default `2.5`). Set `0` to disable the cutoff and restore wait-for-all behavior.
- **`LARCH_REVIEWER_STRAGGLER_FLOOR_SECONDS`**: minimum cutoff deadline in seconds (default `300`).
- **`LARCH_REVIEWER_STRAGGLER_MAX_SECONDS`**: absolute cutoff cap in seconds (default `900`). Invalid or non-positive values use the default.

The half-mark counts only collector-validated `OK` or `cap_hit` successes after the same result and first-line gates used by the reviewer collector. The effective deadline is capped by the per-reviewer `--timeout` and `LARCH_REVIEWER_STRAGGLER_MAX_SECONDS`. Timed-out stragglers are dropped without fallback, and straggler drops do not count toward the reviewer failure-threshold gate or the static archetype coverage gate.

### `LARCH_CURSOR_RETRY_EMPTY_RESULT`

When set to `0`, disables the cursor launcher's exit-0 empty-`.result` transient retry inside `scripts/larch.sh agent launch-review` (the branch that re-invokes `cursor agent` when the JSON envelope has an empty, null, or absent `.result` while still exiting 0). Any other value (including unset) leaves retry enabled. Empty-result retries share the exit-code `TRANSIENT_ATTEMPT` counter (bounded by `MAX_TRANSIENT_RETRIES=4`), so per auth pass the worst case is at most five total `cursor agent` backend calls across mixed exit-code transients and empty-`.result` responses.

**Diagnostic capture is independent:** even with retry disabled, a terminal empty `.result` still writes `${OUTPUT}.diag` and promotes `CURSOR_EMPTY_RESPONSE`.

### `LARCH_CURSOR_LAUNCH_JITTER_MS`

Per-process random delay (milliseconds) applied once before the cursor auth/retry loop in `scripts/larch.sh agent launch-review`, in the range `0..N`, to de-synchronize parallel cursor reviewer launches. Default `250`. Non-numeric or empty values fall back to `250`. Set to `0` to disable jitter entirely.

### `LARCH_CODEX_EFFORT`

Codex reasoning effort applies at launch sites that pass `--with-effort` or use launchers that enable effort internally (code review, implementation, CI fixer, voting panel, health probe, review-fix). Unlike model routing (which has per-role keys `LARCH_CODEX_REVIEW_MODEL`, `LARCH_CODEX_VOTE_MODEL`, `LARCH_CODEX_FIX_MODEL`), effort has no per-role variants—all roles share this setting. Accepted values: `minimal`, `low`, `medium`, `high`. Default `high` (matches the plugin's `codex_effort` userConfig default).

**`launch-codex-exec` callers that omit `--with-effort`** (design Codex drafter, `/research` lanes, plan-command autofix, lint-fix) do not emit `model_reasoning_effort` and ignore `LARCH_CODEX_EFFORT` / `codex_effort`.

**When set at effort-enabled launch sites (plan review, code review, conflict-resolution review, voting panel, review-fix, and the Codex reviewer health probe):**
- `scripts/larch.sh agent model-args --with-effort` emits `-c` and `model_reasoning_effort="$LARCH_CODEX_EFFORT"` as separate line-token argv entries, raising Codex reasoning to the configured level.

**When not set (or set to empty string):**
- `--with-effort` falls back to the plugin userConfig value (`codex_effort`, default `high`).
- Setting `LARCH_CODEX_EFFORT=""` explicitly does NOT disable emission; to suppress effort flags entirely, a caller must omit `--with-effort`. The Codex reviewer health probe currently uses `--with-effort`, so it follows the same effort resolution as review launchers.

**Scope**: Claude and Cursor agents run at their defaults. Only Codex is bumped to `high` by default. This is deliberate — Claude's sonnet default is already well-suited to review work, and Cursor has no dedicated reasoning-effort CLI flag today.

All Codex reviewer rows use the `review` role at every tier and for every archetype, including dynamic rows; there is no per-archetype or HARD-tier default-role override. Manifest `resolved_model` is derived from each row's `model_role` and the tier-aware `CODEX_REVIEW_PANEL_MODEL_BY_DIFFICULTY` default, so HARD panels resolve Codex rows the same way MODERATE does.

### `LARCH_FAILED_AGENT_STDERR_TAIL_LINES`

On non-zero codex/cursor/claude subprocess exits in review/collector batches (and foreground `scripts/larch.sh agent run-external-agent` runs), larch surfaces the last **N** redacted stderr lines to chat on FD 2, capped at **5120** bytes after redaction.

- **Default:** `30` (design chose 30 over issue #3202's filed 50).
- **`0`:** disables tail capture and chat surfacing.
- **Non-numeric:** falls back to `30`.
- **Failure-only:** success / exit 0 stays quiet.
- **Collector dedup:** within one `scripts/larch.sh agent collect-results` batch, duplicate same-root-cause failures collapse to one suppression line; the first occurrence prints the full tail.
- **Claude panel fallback:** `scripts/larch.sh agent launch-claude-review` clamps `--timeout` greater than **1800** to **1800** (subprocess cap in `scripts/larch.sh agent launch-claude-subprocess`).

See `crates/larch-core/src/vendor_diagnostics.rs`, `crates/larch-cli/src/launcher_support.rs`, and the canonical
[operator-diagnostic contract](security/artifacts-redaction-and-publication.md#operator-visible-diagnostics).

### `LARCH_TOKEN_RATE_PER_M`

Per-million-token cost rate (USD) used by `/research`'s Step 4 token report (`## Token Spend` section). When set to a positive number, the report renders an additional `$` cost column for each per-phase row and the run total. When unset (default) or set to a non-numeric value, the `$` column is omitted entirely.

**When set:**
- The Step 4 report includes a `$` column. Cost is computed as `(total_tokens × rate) / 1_000_000` via `awk` floating-point.
- Single combined rate v1: the Anthropic Agent-tool API currently exposes only `total_tokens` (no input/output split), so a single rate suffices. If/when input/output split becomes available, this env var may be supplemented (or replaced) by `LARCH_TOKEN_RATE_INPUT_PER_M` / `LARCH_TOKEN_RATE_OUTPUT_PER_M` in a backwards-compatible way.

**When not set:**
- The `$` column is omitted; the report shows only token counts.

**Scope**: Token telemetry covers Claude subagent (Agent-tool) invocations only. Claude inline (orchestrator) and external lanes (Cursor/Codex) are unmeasurable and excluded from both the totals and the cost column. The report labels itself "Claude tokens only; external lanes excluded" so operators see the coverage honestly. Rust token lane commands own the helper contract in `crates/larch-cli/src/token_commands.rs`.

### `LARCH_DESIGN_PLAN_SUMMARY_THRESHOLD`

Default `120` (positive integer). When the `$DESIGN_TMPDIR/plan.txt` line count strictly exceeds this threshold, `/design` switches to the large-plan summary mode at both the Step 3 entry print (`## Plan Candidate for Review`) and the Gate C entry print (`## Final Design Plan`): only the plan title and a `##`/`###` section outline are emitted, plus a bold note offering the full plan on operator request. Empty, `0`, non-numeric values, and values with a leading zero (for example `00` or `0120`) silently fall back to the `120` default; numeric comparisons use base-10 coercion so octal interpretation cannot skew the threshold. The orchestrator does not abort on invalid env values. Affects only chat visibility; the underlying `plan.txt` content sent to reviewers and stored in the design log is unchanged.

**Chat-order note (Step 3 / Gate C):** `skills/design/SKILL.md` prints the visible Step 3 breadcrumb, MANDATORY READs `plan-review-runtime.md`, then runs `design-step3-entry.sh`, whose internal order is timing mark, entry state, scope anchor, and `scripts/larch.sh plan-review step3-entry-preview` (Rust `plan-review preview --variant step3`). Gate C uses one merged fence containing the timing mark plus `design-step3b-tail.sh` → `scripts/larch.sh plan-review preview --variant gatec`. Manual acceptance or log audits should treat the plan preview material as belonging **after** that timing-ledger line, not immediately after the `> **🔶 /design …**` breadcrumb alone.

**Mechanical contract:** large-plan preview behavior lives in `scripts/larch.sh plan-review preview` as invoked from `skills/design/SKILL.md`; greps and harnesses should key off that command path rather than expecting duplicated inline fenced bodies for the same logic.

### `LARCH_DESIGN_DRIFT_MULTIPLE`

Default `2` (positive integer). `/design` Step 2b.5 compares the current plan and diff sizes against the first drift baseline captured for the run. When either ratio is greater than this multiple, `design-postplan-emit.sh --with-plan-size` exits `14`, prints `## Plan Size — Drift`, and the orchestrator asks Continue / Cancel before proceeding. Empty, non-numeric, and non-positive values fall back to `2`.

#### Per-vendor rates (`/implement` final summary and `/report-tokens`)

`larch_core::report::RATE_TABLE` owns the canonical `/implement` final-summary
and `/report-tokens` USD estimates per lane. Rust `token cost` and
`token render-cost-line` consume the same override names:

- **Claude bucket env vars**: `LARCH_CLAUDE_INPUT_RATE_PER_M`, `LARCH_CLAUDE_CACHE_READ_RATE_PER_M`, `LARCH_CLAUDE_CACHE_WRITE_5M_RATE_PER_M`, `LARCH_CLAUDE_CACHE_WRITE_1H_RATE_PER_M`, and `LARCH_CLAUDE_OUTPUT_RATE_PER_M`.
- **Codex bucket env vars** (tokens of every Codex model but the two below): `LARCH_CODEX_INPUT_RATE_PER_M`, `LARCH_CODEX_CACHED_INPUT_RATE_PER_M`, and `LARCH_CODEX_OUTPUT_RATE_PER_M`.
- **Codex mini bucket env vars** (`gpt-5.4-mini` and `gpt-5.6-luna` tokens): `LARCH_CODEX_MINI_INPUT_RATE_PER_M`, `LARCH_CODEX_MINI_CACHED_INPUT_RATE_PER_M`, and `LARCH_CODEX_MINI_OUTPUT_RATE_PER_M`. The cost line shows `Codex-default` and `Codex-mini` separately. An override applies to every model of its bucket. The cache-write rate has no override: it keeps its ratio to the input rate.
- **Cursor bucket env vars**: `LARCH_CURSOR_INPUT_RATE_PER_M`, `LARCH_CURSOR_CACHE_READ_RATE_PER_M`, and `LARCH_CURSOR_OUTPUT_RATE_PER_M`.
- **Blended compatibility env vars**: `LARCH_CLAUDE_RATE_PER_M`, `LARCH_CODEX_RATE_PER_M`, and `LARCH_CURSOR_RATE_PER_M`.

Per-bucket env vars win when bucketed counts are available. Blended env vars are compatibility fallbacks for aggregate-only records. `LARCH_TOKEN_RATE_PER_M` remains a legacy alias for Claude blended pricing when `LARCH_CLAUDE_RATE_PER_M` is unset. Older aliases such as `LARCH_RATE_CODEX_INPUT`, `LARCH_RATE_CODEX_CACHE_READ`, and `LARCH_RATE_CURSOR_AGGREGATE` still work.

#### Default rates

Default model basis:

- **Codex**: each model has its own rates, in dollars per million tokens. They are the standard short-context rates of OpenAI's [pricing page](https://developers.openai.com/api/docs/pricing), read 2026-12-22. A cache write is priced at its own rate in place of the input rate, not on top of it.

  | Model | Used for | Input | Cached input | Cache write (30 minutes) | Output |
  | --- | --- | ---: | ---: | ---: | ---: |
  | `gpt-6-astra` | default role | 10.00 | 1.00 | 12.50 | 50.00 |
  | `gpt-5.6-terra` | vote and fix roles | 2.00 | 0.20 | 2.50 | 12.00 |
  | `gpt-5.6-luna` | review role | 0.20 | 0.02 | 0.25 | 1.20 |
  | `gpt-5.6-sol` | past runs | 5.00 | 0.50 | 6.25 | 30.00 |
  | `gpt-5.5` | past runs | 5.00 | 0.50 | no fee: 5.00 | 30.00 |
  | `gpt-5.4-mini` | past runs | 0.75 | 0.075 | no fee: 0.75 | 4.50 |

- **Past Codex runs**: a run keeps the rates of the day it started. OpenAI cut two prices on 2026-07-30, and a run started before that day is priced at the older ones: `gpt-5.6-luna` at `input=1.00`, `cached input=0.10`, `cache write=1.25`, and `output=6.00`, and `gpt-5.6-terra` at `input=2.50`, `cached input=0.25`, `cache write=3.125`, and `output=15.00`. Usage that names no model, or a GPT-5 model with no row above, takes the `gpt-5.5` rates. Any other unknown model takes the `gpt-6-astra` rates, with a warning. Runs recorded before larch counted Codex cache writes hold them in their input, and price them at the input rate.
- **Cursor**: `composer-2.5`, with `input=0.50`, `cache read=0.20`, and `output=2.50` per million tokens. `cursor-grok-4.6-high` has `input=2.00`, `cache read=0.50`, and `output=6.00` per million tokens; pinned `cursor-grok-4.6-high` usage is exempt from the Cursor Token Rate surcharge.
- **Claude**: Opus 5.6, with `input=4.00`, `cache read=0.20`, `cache write 5m=5.00`, `cache write 1h=8.00`, and `output=20.00` per million tokens. Opus 5.5 has the same rates. Recorded usage of an older Opus keeps the Opus 4.8 rates: `input=5.00`, `cache read=0.50`, `cache write 5m=6.25`, `cache write 1h=10.00`, and `output=25.00`. A past `claude_sub` ledger row that names no model is priced by its role: Sonnet 4.6 for the review, vote, scout, draft, and CI-fix roles, and Opus 4.8 for the rest. `claude_sub` buckets with no per-model split, and no ledger to recover one from, use the Opus 4.8 rates. A `claude_sub` total with no buckets at all uses the blended Claude rate. A main-agent model that larch has no rates for uses the Opus 5.6 rates.
- **Claude GLM-5.2** (Z.ai main-agent lane): `input=1.40`, `cache read=0.26`, `cache write 5m=0.00`, `cache write 1h=0.00`, and `output=4.40` per million tokens. The recorded alias `glm-5.2[1m]` maps to this row for **main-agent** rate lookup and final-summary identity only. Other `[1m]` model names are not stripped or remapped. Subprocess (`claude_sub`) pricing continues to use the recorded model string without this alias mapping.

Codex and Cursor blended defaults derive from the documented fleet mix of 7% input, 92% cache read, and 1% output. The Codex one uses the `gpt-5.5` rates, so that a past run that recorded only a total keeps its price. Claude's blended fallback remains the existing aggregate fallback.

Shared pricing outputs (`CLAUDE_COST`, `TOTAL_COST`, `/report-tokens`) stay API-equivalent **token** estimates. When the resolved main-agent model is GLM-5.2 (including `glm-5.2[1m]`), the final-summary cost line additionally shows `Claude/GLM-5.2 token $T (estimated $E)` with `E = T / 15`, substitutes `E` for the main Claude component in the displayed `TOTAL`, and adds a short cost-note bullet. Codex, Cursor, and `Claude (subprocess)` lanes are unchanged and are never divided by 15.

These estimates are not invoices. Subscription plans can make marginal cost lower than API-equivalent rates. Fable 5 main-agent Claude traffic is not priced separately until per-record model pricing exists.

Malformed env values, zero, and negative values fall through to the next alias or default so a typo cannot silently produce `$0.00` for a lane.

### `LARCH_TIMING_OUTLIER_THRESHOLD_S`

Step duration threshold (in seconds) used by `scripts/larch.sh timing report --full` to identify hung-session rows. Steps whose duration exceeds this value are tagged `[OUTLIER]` in the Per-Step Durations table and listed in a trailing note. Default: `14400` (4 hours). Set to a positive integer; zero, negative, or non-numeric values fall back to the default. `--summary` and `--terse` modes are unaffected.

### `LARCH_VERBOSE_TOKENS`

When set to `true`, `/implement` Step 17 prints the full per-step token/timing table to chat (the same output as before v25). When unset or set to any other value (the default), Step 17 prints a single grand-total summary line (`Total: claude=N tokens ...; vendor=N` / `Total: elapsed=HH:MM:SS ...`) instead. The full breakdown is always written to the published `token-report` and `timing-report` larch-log batches regardless of this setting.

### `LARCH_CLEANUP_RETENTION_DAYS`

Retention window for `/clean-larch` age-based session directory pruning. Default: `7` (positive integer days). `/clean-larch` removes entries under `~/.cache/larch/sessions/` and matching `/tmp` larch patterns when nothing in the entry, at any depth, is newer than the cutoff. Non-numeric or non-positive explicit values warn on stderr and fall back to `7`. The Rust owner refuses symlinked entries, confines deletion to session roots, and preserves active sessions and whatever else may still be needed ([what goes and what stays](security/workflow-trust-and-mutations.md)). On macOS it follows the system's own link from `/tmp` to `/private/tmp`.

### CI-fix model policy

The `/implement` Step 8 ci-fixer is an in-session Claude Code Agent-tool subagent (`agents/ci-fixer.md`) with no model pin; it inherits the operator-chosen session model. The main agent keeps a flat context on this path: it never reads the distilled CI digest, runs `gh run`, or edits repository files. Its evidence is the handoff KVs (`FAILED_RUN_ID`, `CI_ERRORS_FILE` or `CI_ERRORS_DISTILL_CLASS`) and the subagent's three `FIXER_*` result lines. The same subagent also owns rebase conflict-resolution under `MODE=conflict` (see `skills/implement/references/conflict-resolution.md`): the main agent never Reads conflicted hunks; attribution for that path is `MODE=subagent` / `TIER=subagent`.

When CI fails, the ship driver writes every failure of every failed run to `$IMPLEMENT_TMPDIR/ci-errors.md` before route-exit; `FAILED_RUN_ID` names one failed run. A lack of evidence does not block the bail: the handoff then carries `CI_ERRORS_FILE=` plus `CI_ERRORS_DISTILL_CLASS=<class>`. A compose-time architectural-invariant violation (`NEEDS_USER_REASON=architectural-invariants-violation`) does not use the ci-fixer loop: it routes to `invariants-assessment` and re-enters the Step 8 fix ladder (`architectural-assessment materialize`, tier-1 coder fix, fresh-assessor re-judge through `submit`, tier-2 main-agent fix, terminal `invariant-violation-unresolved` hard stop); invariant and guideline fixes are never routed to the ci-fixer subagent. Exhausted rounds route operator-bail `ci-fix-exhausted`; two consecutive no-progress rounds route operator-bail `ci-fix-no-progress`; missing evidence routes operator-bail `ci-evidence-unavailable`. These are operator bails, not stall-recovery auto-resumes.

Conflict resolution (`MODE=conflict`) uses the same `larch:ci-fixer` Agent-tool subagent. The subagent classifies and resolves conflicts, runs Phase 3 self-review for non-trivial `ship_pr_pre_push` resolutions, and continues the rebase locally with `push rebase --continue --no-push --keep-on-conflict`. Operator escalation on `needs-operator` stays with the main agent. The external registry role `implement.rebase_conflict_fixer` remains for any residual external-tier paths; the primary orchestrator path is the in-session ci-fixer conflict mode.

Pre-ship lint-fix uses Claude/Opus 5.6, then Codex default-role `gpt-6-astra`, then Cursor `composer-2.5`. Each attempted tier gets an isolated artifact directory and a full 1800-second reservation. Capture, validation, and evidence-writing overhead does not consume the next tier reservation. Failed and no-op tiers advance; useful validated edits return to checks. `lint-fix-no-selectable-tier` and `lint-fix-budget-exhausted` stall with a bounded redacted `LINT_FIX_TIER_LEDGER_PATH`; `lint-fix-all-tiers-no-useful-delta` emits a `LINT_FIX_LEDGER_*` escalation and routes to the main agent. Structural failures remain fail-closed. This pre-ship contract does not change CI recovery or Step 8 ship-pr policy. Review-fix and plan-autofix Codex fixers use the fix role, default `gpt-5.6-terra`.

### `OOS_ISSUES_PER_RUN_CAP`

Default `1` (positive integer). `/implement` Step 9a.1 applies the Rust cap in
process inside `scripts/larch.sh oos file`; it does not spawn the standalone
batch verb. `scripts/larch.sh oos issue-cap` exposes the same policy to distinct
callers. `crates/larch-cli/src/oos_commands.rs` owns that standalone command,
`crates/larch-cli/src/oos_file_commands.rs` owns the filing driver, and
`crates/larch-core/src/issue/oos_batch.rs` owns the cap and rollup rules. When
the accepted item count
exceeds the cap, the helper keeps the first `cap - 1` items and rolls the
remaining items into one summary issue; `OOS_ISSUES_PER_RUN_CAP=1` (the default)
rolls all items into a single summary issue. The summary issue embeds each
rolled-up item's full body verbatim, so combining items never strips their
detail. Empty, zero, negative, or non-numeric values fail closed with a
non-zero helper exit. The ship pre-driver passes this setting,
`OOS_FILE_CONFLICT_CLUSTER_CAP`, and `OOS_FILE_CONFLICT_GLOBAL_CAP` to the
filing command it starts.

`oos file` counts every published body part as one issue of the cap. It never
cuts text to fit. When the complete text needs more issues than the cap allows,
it files nothing, returns status `issue_cap_failed` with the number needed, and
leaves the observations pending. Raise the cap and run it again.

The cap covers the whole run. A retry subtracts the issues that earlier passes
completed, but it always keeps room for one, so observations accepted after the
cap is used still go out as one summary issue.

On non-zero helper exit, `/implement` skips OOS batch filing and surfaces:
`**⚠ /implement: oos-issue-cap helper failed (exit <N>) — OOS batch NOT filed; review accepted-OOS Descriptions and re-run with corrected env, or have the items filed manually**`.

## /design auto error reporting

`/design` can publish larch bug reports for terminal failures and escalation-success runs. Tier A uses full local context in larch dev clones. Tier B files bounded public reports to the upstream larch repository and excludes design plans, issue bodies, feature descriptions, paths, repo names, URLs, logs, and `source-env.sh` content.

The gate files at most one issue per run. It skips operator-action and `cancelled-*` outcomes, writes a chat-visible operator-action audit, and records the skip in the run log. Dry run writes local artifacts without calling GitHub. Fallback-print-required writes `design-failure-chat-print.md` for manual filing. An authorization fallback keeps the `unauthorized-mutation:reporter-unauthorized` prefix and appends the bounded failing gate leg.

Escalation-success is allowed only for `approved` and `approved-partition`. Step 3 main-agent vote/apply and postplan-operator handoffs are escalation evidence. Step 3 panel degradation is non-terminal evidence. Step 2b.5 decompose-panel retry exhaustion is terminal `failed-judge-panel`.

All generic reporting calls pin `--implement-tmpdir "$DESIGN_TMPDIR"`, and path confinement applies to `$DESIGN_TMPDIR`. Cross-repo filing runs under the operator's GitHub identity.

See the canonical
[cross-repository failure-report contract](security/artifacts-redaction-and-publication.md#cross-repository-failure-reports)
for the confidentiality and fallback rules shared by public reporters.

## Optional macOS bgjob idle-sleep prevention

`LARCH_BGJOB_CAFFEINATE=true` runs each requested bgjob command under the fixed
`/usr/bin/caffeinate -i` wrapper on macOS. The setting is off by default. It is
a no-op on other platforms and when that executable is absent. It also applies
to jobs that a nested larch command starts.

The `-i` assertion prevents idle system sleep only while the requested command
runs. It does not prevent lid-close sleep, clamshell sleep, forced sleep, or
shutdown. The persistent bgjob worker remains the process-group leader and
retains its normal teardown responsibilities.

## Background calls while a larch job is registered

larch's hook denies a Bash call with `run_in_background: true` while the registry of
background jobs has a row for the clone, except for the documented `bgjob wait`. The
denial names the file of a row that it can read.

The row normally goes when its job ends. A row left behind is cleared by
`scripts/larch.sh bgjob reap`, which each session start runs too. It also removes a
row whose session directory is gone, as after a reboot, once every process of the job is
proven gone. For a row that it can't read or prove ended, it prints
`BGJOB_KEPT=<path>: <reason>; <remedy>`. Follow the remedy; remove the file by hand
only when nothing of its job runs any more.

## Optional dedicated-runner background-task clamp

After a workflow has migrated to bgjob waits, operators running dedicated autonomous sessions may set `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1` to make Claude background tasks unavailable at the product layer. This is optional and has tradeoffs: it also disables background subagents and Ctrl+B behavior in that session.
